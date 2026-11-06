//! Korkut v2.0 Event-Driven Background Task Runner (`bg` tool with live progress).

use crate::sandbox::{
    SeatbeltRuntime, classify_command_risk, detect_seatbelt_runtime, generate_seatbelt_profile,
    is_seatbelt_available, scrub_env_vars,
};
use crate::types::{RiskLevel, SandboxPolicy};
use anyhow::{Context, Result, bail};
use parking_lot::RwLock;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command as TokioCommand;
use tokio::sync::{Notify, oneshot};

const RING_BUFFER_MAX_LINES: usize = 500;

/// Lifecycle state of an asynchronous background shell task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BgTaskState {
    Running,
    Completed,
    Failed,
    Killed,
}

impl BgTaskState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Running)
    }

    pub fn label_tr(self) -> &'static str {
        match self {
            Self::Running => "Çalışıyor",
            Self::Completed => "Tamamlandı",
            Self::Failed => "Başarısız",
            Self::Killed => "Sonlandırıldı",
        }
    }
}

/// Point-in-time snapshot of a background task for TUI badges and `bg_task` status queries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BgTaskSnapshot {
    pub id: String,
    pub title: String,
    pub command: String,
    pub state: BgTaskState,
    pub progress_pct: Option<u8>,
    pub latest_line: String,
    pub elapsed_ms: u64,
    pub exit_code: Option<i32>,
}

struct BgTaskRecord {
    seq: u64,
    id: String,
    title: String,
    command: String,
    state: BgTaskState,
    progress_pct: Option<u8>,
    latest_line: String,
    lines: VecDeque<String>,
    started_at: Instant,
    finished_elapsed_ms: Option<u64>,
    exit_code: Option<i32>,
    kill_tx: Option<oneshot::Sender<()>>,
}

impl BgTaskRecord {
    fn snapshot(&self) -> BgTaskSnapshot {
        let elapsed_ms = self
            .finished_elapsed_ms
            .unwrap_or_else(|| self.started_at.elapsed().as_millis() as u64);
        BgTaskSnapshot {
            id: self.id.clone(),
            title: self.title.clone(),
            command: self.command.clone(),
            state: self.state,
            progress_pct: self.progress_pct,
            latest_line: self.latest_line.clone(),
            elapsed_ms,
            exit_code: self.exit_code,
        }
    }
}

struct BgTaskManagerInner {
    next_id: AtomicU64,
    tasks: RwLock<HashMap<String, BgTaskRecord>>,
    notify: Arc<Notify>,
}

/// Event-driven background task supervisor using `tokio::process::Command` + `tokio::sync::Notify`
/// (zero polling, Seatbelt-confined, secret-scrubbed, bounded 500-line ring buffer).
#[derive(Clone)]
pub struct BgTaskManager {
    inner: Arc<BgTaskManagerInner>,
}

impl Default for BgTaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl BgTaskManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(BgTaskManagerInner {
                next_id: AtomicU64::new(1),
                tasks: RwLock::new(HashMap::new()),
                notify: Arc::new(Notify::new()),
            }),
        }
    }

    pub fn notifier(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.notify)
    }

    /// Spawns `command` asynchronously inside `cwd` under Seatbelt confinement (when available and
    /// `policy != TrustedHost`) with scrubbed environment variables.
    pub fn spawn_task(
        &self,
        title: String,
        command: String,
        cwd: &Path,
        policy: SandboxPolicy,
    ) -> Result<String> {
        let trimmed_cmd = command.trim();
        if trimmed_cmd.is_empty() {
            bail!("Arka plan komutu boş olamaz.");
        }

        if let RiskLevel::Blocked { reason } = classify_command_risk(trimmed_cmd, cwd) {
            bail!("ENGELLENDİ: {reason}");
        }

        let seq = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let task_id = format!("bg-{seq}");
        let clean_title = if title.trim().is_empty() {
            trimmed_cmd.chars().take(48).collect()
        } else {
            title.trim().to_string()
        };

        let mut proc_cmd = wrap_command_with_seatbelt(trimmed_cmd, cwd, policy);
        let mut child = proc_cmd
            .spawn()
            .with_context(|| format!("Arka plan görevi başlatılamadı: {trimmed_cmd}"))?;

        let stdout = child.stdout.take().context("stdout pipe missing")?;
        let stderr = child.stderr.take().context("stderr pipe missing")?;
        let (kill_tx, kill_rx) = oneshot::channel::<()>();

        {
            let mut guard = self.inner.tasks.write();
            guard.insert(
                task_id.clone(),
                BgTaskRecord {
                    seq,
                    id: task_id.clone(),
                    title: clean_title,
                    command: trimmed_cmd.to_string(),
                    state: BgTaskState::Running,
                    progress_pct: None,
                    latest_line: String::new(),
                    lines: VecDeque::with_capacity(64),
                    started_at: Instant::now(),
                    finished_elapsed_ms: None,
                    exit_code: None,
                    kill_tx: Some(kill_tx),
                },
            );
        }

        let inner_out = Arc::clone(&self.inner);
        let id_out = task_id.clone();
        let out_handle = tokio::spawn(async move {
            stream_task_pipe(stdout, id_out, inner_out).await;
        });

        let inner_err = Arc::clone(&self.inner);
        let id_err = task_id.clone();
        let err_handle = tokio::spawn(async move {
            stream_task_pipe(stderr, id_err, inner_err).await;
        });

        let inner_sup = Arc::clone(&self.inner);
        let id_sup = task_id.clone();
        tokio::spawn(async move {
            tokio::select! {
                wait_res = child.wait() => {
                    let _ = out_handle.await;
                    let _ = err_handle.await;

                    let exit_code = wait_res.ok().and_then(|s| s.code());
                    {
                        let mut guard = inner_sup.tasks.write();
                        if let Some(rec) = guard.get_mut(&id_sup)
                            && rec.state == BgTaskState::Running
                        {
                            rec.exit_code = exit_code;
                            rec.finished_elapsed_ms = Some(rec.started_at.elapsed().as_millis() as u64);
                            rec.kill_tx = None;
                            if exit_code == Some(0) {
                                rec.state = BgTaskState::Completed;
                            } else {
                                rec.state = BgTaskState::Failed;
                            }
                        }
                    }
                    inner_sup.notify.notify_waiters();
                    inner_sup.notify.notify_one();
                }
                _ = kill_rx => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    out_handle.abort();
                    err_handle.abort();
                    {
                        let mut guard = inner_sup.tasks.write();
                        if let Some(rec) = guard.get_mut(&id_sup) {
                            rec.state = BgTaskState::Killed;
                            if rec.finished_elapsed_ms.is_none() {
                                rec.finished_elapsed_ms = Some(rec.started_at.elapsed().as_millis() as u64);
                            }
                            rec.kill_tx = None;
                        }
                    }
                    inner_sup.notify.notify_waiters();
                    inner_sup.notify.notify_one();
                }
            }
        });

        Ok(task_id)
    }

    pub fn status(&self, id: &str) -> Option<BgTaskSnapshot> {
        let guard = self.inner.tasks.read();
        guard.get(id.trim()).map(BgTaskRecord::snapshot)
    }

    pub fn list(&self) -> Vec<BgTaskSnapshot> {
        let guard = self.inner.tasks.read();
        let mut items: Vec<(u64, BgTaskSnapshot)> = guard
            .values()
            .map(|r| (r.seq, r.snapshot()))
            .collect();
        items.sort_by_key(|(seq, _)| *seq);
        items.into_iter().map(|(_, snap)| snap).collect()
    }

    pub fn active_count(&self) -> usize {
        let guard = self.inner.tasks.read();
        guard
            .values()
            .filter(|r| r.state == BgTaskState::Running)
            .count()
    }

    pub fn output_tail(&self, id: &str, max_lines: usize) -> Option<String> {
        let guard = self.inner.tasks.read();
        let rec = guard.get(id.trim())?;
        if max_lines == 0 || rec.lines.is_empty() {
            return Some(String::new());
        }
        let skip = rec.lines.len().saturating_sub(max_lines);
        let joined = rec
            .lines
            .iter()
            .skip(skip)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        Some(joined)
    }

    /// Awaits the next progress or state-transition notification without polling,
    /// returning `true` if notified within `timeout` or `false` on timeout.
    pub async fn wait_any_change(&self, timeout: Duration) -> bool {
        tokio::time::timeout(timeout, self.inner.notify.notified())
            .await
            .is_ok()
    }

    /// Terminates a running background task immediately. Returns `Ok(true)` if the task was
    /// running and killed, `Ok(false)` if it had already terminated, or `Err` if `id` is unknown.
    pub fn kill(&self, id: &str) -> Result<bool> {
        let tx_opt = {
            let mut guard = self.inner.tasks.write();
            let Some(rec) = guard.get_mut(id.trim()) else {
                bail!("Arka plan görevi bulunamadı: '{id}'");
            };
            if rec.state != BgTaskState::Running {
                return Ok(false);
            }
            rec.state = BgTaskState::Killed;
            rec.finished_elapsed_ms = Some(rec.started_at.elapsed().as_millis() as u64);
            rec.kill_tx.take()
        };

        if let Some(tx) = tx_opt {
            let _ = tx.send(());
        }
        self.inner.notify.notify_waiters();
        self.inner.notify.notify_one();
        Ok(true)
    }
}

/// Builds a Seatbelt-confined (when direct Seatbelt runtime is available and `policy != TrustedHost`)
/// and secret-scrubbed `tokio::process::Command` for `/bin/zsh -c <command>`.
fn wrap_command_with_seatbelt(command: &str, cwd: &Path, policy: SandboxPolicy) -> TokioCommand {
    let valid_cwd: PathBuf = if cwd.is_dir() {
        cwd.to_path_buf()
    } else {
        PathBuf::from("/tmp")
    };

    let use_seatbelt = policy != SandboxPolicy::TrustedHost
        && is_seatbelt_available()
        && detect_seatbelt_runtime() == SeatbeltRuntime::Direct;

    let mut cmd = if use_seatbelt {
        let allow_net = matches!(policy, SandboxPolicy::WorkspaceNetwork);
        let profile = generate_seatbelt_profile(&valid_cwd, allow_net);
        let mut c = TokioCommand::new("/usr/bin/sandbox-exec");
        c.arg("-p")
            .arg(profile)
            .arg("/bin/zsh")
            .arg("-c")
            .arg(command);
        c
    } else {
        let mut c = TokioCommand::new("/bin/zsh");
        c.arg("-c").arg(command);
        c
    };

    cmd.current_dir(&valid_cwd);
    cmd.env_clear();
    for (k, v) in scrub_env_vars() {
        cmd.env(k, v);
    }
    cmd.env("PWD", &valid_cwd);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    cmd
}

async fn stream_task_pipe<R>(pipe: R, task_id: String, inner: Arc<BgTaskManagerInner>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut reader = BufReader::new(pipe);
    let mut raw_buf = Vec::with_capacity(256);

    loop {
        raw_buf.clear();
        let n = match reader.read_until(b'\n', &mut raw_buf).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if n == 0 {
            break;
        }

        let chunk = String::from_utf8_lossy(&raw_buf);
        let mut any_progress_change = false;

        {
            let mut guard = inner.tasks.write();
            let Some(rec) = guard.get_mut(&task_id) else {
                break;
            };
            for segment in chunk.split(['\r', '\n']) {
                let line = segment.trim_end();
                if line.is_empty() {
                    continue;
                }
                if let Some(pct) = extract_progress_pct(line)
                    && rec.progress_pct != Some(pct)
                {
                    rec.progress_pct = Some(pct);
                    any_progress_change = true;
                }
                rec.latest_line = line.to_string();
                while rec.lines.len() >= RING_BUFFER_MAX_LINES {
                    rec.lines.pop_front();
                }
                rec.lines.push_back(line.to_string());
            }
        }

        if any_progress_change {
            inner.notify.notify_waiters();
            inner.notify.notify_one();
        }
    }
}

/// Extracts live progress percentage (`0..=100`) from `(\d{1,3})%` or `\[(\d+)/(\d+)\]`.
pub fn extract_progress_pct(line: &str) -> Option<u8> {
    static PCT_RE: OnceLock<Regex> = OnceLock::new();
    static FRAC_RE: OnceLock<Regex> = OnceLock::new();

    let pct_re = PCT_RE.get_or_init(|| Regex::new(r"(\d{1,3})%").expect("valid pct regex"));
    if let Some(caps) = pct_re.captures(line)
        && let Ok(val) = caps[1].parse::<u16>()
        && val <= 100
    {
        return Some(val as u8);
    }

    let frac_re =
        FRAC_RE.get_or_init(|| Regex::new(r"\[(\d+)/(\d+)\]").expect("valid fraction regex"));
    if let Some(caps) = frac_re.captures(line)
        && let (Ok(cur), Ok(total)) = (caps[1].parse::<u64>(), caps[2].parse::<u64>())
        && total > 0
    {
        let pct = ((cur.min(total) * 100) / total) as u8;
        return Some(pct);
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_percentage_and_bracket_fraction_progress() {
        assert_eq!(extract_progress_pct("Derleniyor... 25% tamamlandı"), Some(25));
        assert_eq!(extract_progress_pct("Tamamlandı 100%"), Some(100));
        assert_eq!(extract_progress_pct("Geçersiz 145% oranı"), None);
        assert_eq!(extract_progress_pct("[3/12] Building crate korkut"), Some(25));
        assert_eq!(extract_progress_pct("[8/8] Finished tests"), Some(100));
        assert_eq!(extract_progress_pct("Sıradan log satırı"), None);
    }

    #[tokio::test]
    async fn spawns_task_tracks_live_progress_ring_buffer_and_notifies_completion() {
        let mgr = BgTaskManager::new();
        let cwd = std::env::temp_dir();

        let id = mgr
            .spawn_task(
                "Hızlı Derleme Simülasyonu".to_string(),
                "printf 'Adım 1: 25%%\\n[2/4] Paketleniyor\\nBitti: 100%%\\n'".to_string(),
                &cwd,
                SandboxPolicy::StrictSeatbelt,
            )
            .unwrap();

        // Wait via event-driven Notify until state transitions to Completed
        for _ in 0..10 {
            if let Some(snap) = mgr.status(&id)
                && snap.state == BgTaskState::Completed
            {
                break;
            }
            assert!(mgr.wait_any_change(Duration::from_secs(3)).await);
        }

        let snap = mgr.status(&id).unwrap();
        assert_eq!(snap.state, BgTaskState::Completed);
        assert_eq!(snap.exit_code, Some(0));
        assert_eq!(snap.progress_pct, Some(100));
        assert_eq!(snap.latest_line, "Bitti: 100%");

        let tail = mgr.output_tail(&id, 2).unwrap();
        assert_eq!(tail, "[2/4] Paketleniyor\nBitti: 100%");

        let all = mgr.list();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, id);
    }

    #[tokio::test]
    async fn kills_long_running_task_cleanly_and_blocks_dangerous_commands() {
        let mgr = BgTaskManager::new();
        let cwd = std::env::temp_dir();

        // Hard-blocked command is rejected before spawn
        assert!(
            mgr.spawn_task(
                "Tehlikeli".to_string(),
                "rm -rf /".to_string(),
                &cwd,
                SandboxPolicy::StrictSeatbelt,
            )
            .is_err()
        );

        // Spawn a slow command and kill it immediately
        let id = mgr
            .spawn_task(
                "Uzun İzleyici".to_string(),
                "echo 'hazır 10%'; sleep 30".to_string(),
                &cwd,
                SandboxPolicy::StrictSeatbelt,
            )
            .unwrap();

        let killed = mgr.kill(&id).unwrap();
        assert!(killed);
        assert!(mgr.wait_any_change(Duration::from_secs(2)).await);

        let snap = mgr.status(&id).unwrap();
        assert_eq!(snap.state, BgTaskState::Killed);

        // Second kill on already-killed task returns Ok(false)
        assert!(!mgr.kill(&id).unwrap());
    }
}
