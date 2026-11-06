use crate::sandbox::{
    SeatbeltRuntime, best_effort_canonicalize, detect_seatbelt_runtime, generate_seatbelt_profile,
    is_env_assignment, scrub_env_vars, shell_like_tokens,
};
use crate::types::{SandboxPolicy, ShellExecResult, UiEvent};
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command as TokioCommand;
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

static NOTIFIED_OUTER_SANDBOX: AtomicBool = AtomicBool::new(false);

const DEFAULT_SHELL_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CAPTURED_STREAM_BYTES: usize = 512 * 1024;

const KORKUT_SLASH_COMMANDS: &[&str] = &[
    "/help",
    "/mode",
    "/agent",
    "/swarm",
    "/model",
    "/provider",
    "/sandbox",
    "/map",
    "/memory",
    "/remember",
    "/worktree",
    "/diff",
    "/fix",
    "/self-build",
    "/reload",
    "/doctor",
    "/clear",
    "/resume",
    "/quit",
];

const INTERACTIVE_TUI_BINARIES: &[&str] = &[
    "vim", "nvim", "vi", "nano", "emacs", "less", "more", "man", "top", "htop", "btop", "ssh",
    "tmux", "screen", "lazygit", "tig", "fzf", "jcode", "claude",
];

const ZERO_ARG_REPL_BINARIES: &[&str] = &["python", "python3", "node", "irb", "sqlite3"];

pub struct StatefulShell {
    cwd: PathBuf,
    prev_cwd: Option<PathBuf>,
    workspace_root: PathBuf,
    env_overrides: BTreeMap<String, String>,
}

impl StatefulShell {
    pub fn new(initial_cwd: PathBuf) -> Self {
        let canon = initial_cwd
            .canonicalize()
            .unwrap_or_else(|_| initial_cwd.clone());
        Self {
            cwd: canon.clone(),
            prev_cwd: None,
            workspace_root: canon,
            env_overrides: BTreeMap::new(),
        }
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn set_cwd(&mut self, path: PathBuf) {
        let resolved = path.canonicalize().unwrap_or(path);
        if resolved != self.cwd {
            self.prev_cwd = Some(self.cwd.clone());
            self.cwd = resolved;
        }
    }

    pub fn env_overrides(&self) -> &BTreeMap<String, String> {
        &self.env_overrides
    }

    pub fn is_interactive_tui_command(cmd: &str) -> bool {
        let trimmed = cmd.trim_start();
        if trimmed.is_empty() {
            return false;
        }
        if trimmed.starts_with("!!") {
            return true;
        }

        // Piped or input-redirected invocations are non-interactive filters unless forced via `!!`.
        let has_pipe = has_unquoted_pipe_or_chain(trimmed);
        let tokens = shell_like_tokens(trimmed);
        if tokens.is_empty() {
            return false;
        }

        let mut idx = 0;
        while idx < tokens.len() && (is_env_assignment(&tokens[idx]) || tokens[idx] == "env") {
            idx += 1;
        }
        if idx >= tokens.len() {
            return false;
        }

        let bin = Path::new(&tokens[idx])
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(tokens[idx].as_str());
        let rest_args = &tokens[idx + 1..];

        if INTERACTIVE_TUI_BINARIES.contains(&bin) {
            return true;
        }

        if !has_pipe && rest_args.is_empty() && ZERO_ARG_REPL_BINARIES.contains(&bin) {
            return true;
        }

        false
    }

    pub fn strip_interactive_prefix(cmd: &str) -> &str {
        let trimmed = cmd.trim_start();
        trimmed.strip_prefix("!!").unwrap_or(trimmed).trim()
    }

    pub async fn execute(
        &mut self,
        command: &str,
        policy: SandboxPolicy,
        event_tx: Option<UnboundedSender<UiEvent>>,
    ) -> Result<ShellExecResult> {
        self.execute_with_timeout(command, policy, DEFAULT_SHELL_TIMEOUT, event_tx)
            .await
    }

    pub async fn execute_with_timeout(
        &mut self,
        command: &str,
        policy: SandboxPolicy,
        timeout: Duration,
        event_tx: Option<UnboundedSender<UiEvent>>,
    ) -> Result<ShellExecResult> {
        let start = Instant::now();
        let trimmed = command.trim();

        if trimmed.is_empty() {
            let res = ShellExecResult {
                command: command.to_string(),
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
                cwd_after: self.cwd.clone(),
                duration_ms: 0,
                sandboxed: policy != SandboxPolicy::TrustedHost,
            };
            emit_finished(&event_tx, &res);
            return Ok(res);
        }

        // Fast-path built-ins (`cd`, `export`, `unset`) when pure (no chaining, pipes, or redirects)
        if !has_shell_metacharacters_for_builtin(trimmed) {
            if let Some(res) = self.try_builtin_cd(command, trimmed, policy, start, &event_tx) {
                emit_finished(&event_tx, &res);
                return Ok(res);
            }
            if let Some(res) =
                self.try_builtin_export_or_unset(command, trimmed, policy, start, &event_tx)
            {
                emit_finished(&event_tx, &res);
                return Ok(res);
            }
        }

        // Ensure current working directory still exists before spawning
        if !self.cwd.is_dir() {
            if self.workspace_root.is_dir() {
                self.cwd = self.workspace_root.clone();
            } else {
                self.cwd = PathBuf::from("/tmp");
            }
        }

        let runtime = if policy == SandboxPolicy::TrustedHost {
            SeatbeltRuntime::Unavailable
        } else {
            detect_seatbelt_runtime()
        };

        if runtime == SeatbeltRuntime::OuterSandboxInherited
            && !NOTIFIED_OUTER_SANDBOX.swap(true, Ordering::Relaxed)
            && let Some(tx) = &event_tx
        {
            let _ = tx.send(UiEvent::SystemNotice(
                "Üst katman macOS Seatbelt kum havuzu zaten aktif; alt süreçler bu çekirdek kısıtlamasını miras alıyor."
                    .to_string(),
            ));
        }

        let use_direct_seatbelt =
            policy != SandboxPolicy::TrustedHost && runtime == SeatbeltRuntime::Direct;

        let outcome = self
            .spawn_zsh_command(
                command,
                policy,
                use_direct_seatbelt,
                timeout,
                start,
                event_tx.clone(),
            )
            .await?;

        // Defensive fallback: if direct `sandbox-exec` failed specifically due to nested outer sandbox
        // (`sandbox_apply: Operation not permitted`, exit 71), re-run once directly under the outer sandbox.
        let final_res = if use_direct_seatbelt
            && outcome.exit_code == 71
            && outcome
                .stderr
                .contains("sandbox_apply: Operation not permitted")
        {
            let mut retry = self
                .spawn_zsh_command(command, policy, false, timeout, start, event_tx.clone())
                .await?;
            retry.sandboxed = true;
            retry
        } else {
            outcome
        };

        emit_finished(&event_tx, &final_res);
        Ok(final_res)
    }

    async fn spawn_zsh_command(
        &mut self,
        command: &str,
        policy: SandboxPolicy,
        wrap_with_sandbox_exec: bool,
        timeout: Duration,
        start: Instant,
        event_tx: Option<UnboundedSender<UiEvent>>,
    ) -> Result<ShellExecResult> {
        let pwd_file = PathBuf::from(format!("/tmp/korkut-pwd-{}", Uuid::new_v4()));
        let wrapped_script = format!(
            "{command}\n__k_ec=$?\npwd -P > '{}' 2>/dev/null || true\nexit $__k_ec",
            pwd_file.display()
        );

        let allow_network = matches!(policy, SandboxPolicy::WorkspaceNetwork);
        let seatbelt_root = if self.cwd.starts_with(&self.workspace_root) {
            &self.workspace_root
        } else {
            &self.cwd
        };

        let mut proc_cmd = if wrap_with_sandbox_exec {
            let profile = generate_seatbelt_profile(seatbelt_root, allow_network);
            let mut c = TokioCommand::new("/usr/bin/sandbox-exec");
            c.arg("-p")
                .arg(profile)
                .arg("/bin/zsh")
                .arg("-c")
                .arg(&wrapped_script);
            c
        } else {
            let mut c = TokioCommand::new("/bin/zsh");
            c.arg("-c").arg(&wrapped_script);
            c
        };

        proc_cmd.current_dir(&self.cwd);
        proc_cmd.env_clear();
        for (k, v) in scrub_env_vars() {
            proc_cmd.env(k, v);
        }
        for (k, v) in &self.env_overrides {
            proc_cmd.env(k, v);
        }
        proc_cmd.env("PWD", &self.cwd);
        if let Some(prev) = &self.prev_cwd {
            proc_cmd.env("OLDPWD", prev);
        }

        proc_cmd.stdin(Stdio::null());
        proc_cmd.stdout(Stdio::piped());
        proc_cmd.stderr(Stdio::piped());
        proc_cmd.kill_on_drop(true);

        let mut child = proc_cmd
            .spawn()
            .with_context(|| format!("Kabuk süreci başlatılamadı: {command}"))?;

        let stdout_pipe = child.stdout.take().context("stdout pipe missing")?;
        let stderr_pipe = child.stderr.take().context("stderr pipe missing")?;

        let tx_out = event_tx.clone();
        let out_handle = tokio::spawn(async move {
            stream_pipe_lines(stdout_pipe, false, tx_out).await
        });

        let tx_err = event_tx;
        let err_handle = tokio::spawn(async move {
            stream_pipe_lines(stderr_pipe, true, tx_err).await
        });

        let mut timed_out = false;
        let status_opt = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(wait_res) => Some(wait_res.context("Alt süreç beklenirken hata oluştu")?),
            Err(_) => {
                timed_out = true;
                let _ = child.kill().await;
                let _ = child.wait().await;
                None
            }
        };

        let stdout_collected = out_handle.await.unwrap_or_default();
        let mut stderr_collected = err_handle.await.unwrap_or_default();

        if timed_out {
            if !stderr_collected.is_empty() && !stderr_collected.ends_with('\n') {
                stderr_collected.push('\n');
            }
            stderr_collected.push_str(&format!(
                "korkut: komut zaman aşımına uğradı ({} sn)\n",
                timeout.as_secs()
            ));
        }

        // Capture updated working directory if the command succeeded or changed dirs before exit
        if let Ok(raw_pwd) = fs::read_to_string(&pwd_file) {
            let trimmed_pwd = raw_pwd.trim();
            if !trimmed_pwd.is_empty() {
                let candidate = PathBuf::from(trimmed_pwd);
                if candidate.is_dir() && candidate != self.cwd {
                    self.prev_cwd = Some(self.cwd.clone());
                    self.cwd = candidate;
                }
            }
        }
        let _ = fs::remove_file(&pwd_file);

        let exit_code = if timed_out {
            124
        } else {
            status_opt.and_then(|s| s.code()).unwrap_or(-1)
        };

        let sandboxed = match policy {
            SandboxPolicy::TrustedHost => false,
            SandboxPolicy::StrictSeatbelt | SandboxPolicy::WorkspaceNetwork => {
                wrap_with_sandbox_exec
                    || detect_seatbelt_runtime() == SeatbeltRuntime::OuterSandboxInherited
            }
        };

        Ok(ShellExecResult {
            command: command.to_string(),
            exit_code,
            stdout: stdout_collected,
            stderr: stderr_collected,
            cwd_after: self.cwd.clone(),
            duration_ms: start.elapsed().as_millis() as u64,
            sandboxed,
        })
    }

    fn try_builtin_cd(
        &mut self,
        raw_command: &str,
        trimmed: &str,
        policy: SandboxPolicy,
        start: Instant,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Option<ShellExecResult> {
        if trimmed != "cd" && !trimmed.starts_with("cd ") && !trimmed.starts_with("cd\t") {
            return None;
        }
        let tokens = shell_like_tokens(trimmed);
        if tokens.first().map(String::as_str) != Some("cd") || tokens.len() > 2 {
            return None;
        }

        let sandboxed = policy != SandboxPolicy::TrustedHost
            && detect_seatbelt_runtime() != SeatbeltRuntime::Unavailable;

        let arg = tokens.get(1).map(String::as_str).unwrap_or("~");
        let mut stdout = String::new();

        let target_path: PathBuf = if arg == "-" {
            match &self.prev_cwd {
                Some(prev) => {
                    stdout = format!("{}\n", prev.display());
                    prev.clone()
                }
                None => {
                    let err_msg = "cd: OLDPWD henüz ayarlanmadı\n".to_string();
                    emit_line(event_tx, true, err_msg.trim_end());
                    return Some(ShellExecResult {
                        command: raw_command.to_string(),
                        exit_code: 1,
                        stdout: String::new(),
                        stderr: err_msg,
                        cwd_after: self.cwd.clone(),
                        duration_ms: start.elapsed().as_millis() as u64,
                        sandboxed,
                    });
                }
            }
        } else {
            self.expand_path_arg(arg)
        };

        match target_path.canonicalize() {
            Ok(canon) if canon.is_dir() => {
                if canon != self.cwd {
                    self.prev_cwd = Some(self.cwd.clone());
                    self.cwd = canon;
                }
                if !stdout.is_empty() {
                    emit_line(event_tx, false, stdout.trim_end());
                }
                Some(ShellExecResult {
                    command: raw_command.to_string(),
                    exit_code: 0,
                    stdout,
                    stderr: String::new(),
                    cwd_after: self.cwd.clone(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    sandboxed,
                })
            }
            Ok(_) => {
                let err_msg = format!("cd: dizin değil: {arg}\n");
                emit_line(event_tx, true, err_msg.trim_end());
                Some(ShellExecResult {
                    command: raw_command.to_string(),
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: err_msg,
                    cwd_after: self.cwd.clone(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    sandboxed,
                })
            }
            Err(_) => {
                let err_msg = format!("cd: böyle bir dosya ya da dizin yok: {arg}\n");
                emit_line(event_tx, true, err_msg.trim_end());
                Some(ShellExecResult {
                    command: raw_command.to_string(),
                    exit_code: 1,
                    stdout: String::new(),
                    stderr: err_msg,
                    cwd_after: self.cwd.clone(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    sandboxed,
                })
            }
        }
    }

    fn try_builtin_export_or_unset(
        &mut self,
        raw_command: &str,
        trimmed: &str,
        policy: SandboxPolicy,
        start: Instant,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Option<ShellExecResult> {
        // Delegate variable expansion (`$VAR`) to zsh so `$PATH:...` expands properly,
        // wait: if someone does `export FOO=bar` without `$`, handle directly!
        if trimmed.contains('$') {
            return None;
        }

        let tokens = shell_like_tokens(trimmed);
        let first = tokens.first()?.as_str();
        let sandboxed = policy != SandboxPolicy::TrustedHost
            && detect_seatbelt_runtime() != SeatbeltRuntime::Unavailable;

        if first == "export" {
            if tokens.len() == 1 {
                let mut merged: BTreeMap<String, String> = scrub_env_vars().into_iter().collect();
                for (k, v) in &self.env_overrides {
                    merged.insert(k.clone(), v.clone());
                }
                let mut stdout = String::new();
                for (k, v) in &merged {
                    let line = format!("{k}={v}");
                    emit_line(event_tx, false, &line);
                    stdout.push_str(&line);
                    stdout.push('\n');
                }
                return Some(ShellExecResult {
                    command: raw_command.to_string(),
                    exit_code: 0,
                    stdout,
                    stderr: String::new(),
                    cwd_after: self.cwd.clone(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    sandboxed,
                });
            }

            if tokens[1..].iter().all(|t| is_env_assignment(t)) {
                for assign in &tokens[1..] {
                    if let Some((k, v)) = assign.split_once('=') {
                        self.env_overrides.insert(k.to_string(), v.to_string());
                    }
                }
                return Some(ShellExecResult {
                    command: raw_command.to_string(),
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                    cwd_after: self.cwd.clone(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    sandboxed,
                });
            }
            return None;
        }

        if first == "unset" && tokens.len() >= 2 {
            if tokens[1..].iter().all(|k| !k.starts_with('-')) {
                for key in &tokens[1..] {
                    self.env_overrides.remove(key);
                }
                return Some(ShellExecResult {
                    command: raw_command.to_string(),
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                    cwd_after: self.cwd.clone(),
                    duration_ms: start.elapsed().as_millis() as u64,
                    sandboxed,
                });
            }
        }

        None
    }

    fn home_dir(&self) -> PathBuf {
        if let Some(h) = self.env_overrides.get("HOME") {
            return PathBuf::from(h);
        }
        std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from("/tmp"))
    }

    fn expand_path_arg(&self, arg: &str) -> PathBuf {
        if arg == "~" {
            self.home_dir()
        } else if let Some(rest) = arg.strip_prefix("~/") {
            self.home_dir().join(rest)
        } else {
            let p = Path::new(arg);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                best_effort_canonicalize(&self.cwd.join(p))
            }
        }
    }

    pub fn complete_input(&self, input: &str) -> Vec<String> {
        if input.starts_with('/') && !input.contains(char::is_whitespace) {
            return KORKUT_SLASH_COMMANDS
                .iter()
                .filter(|cmd| cmd.starts_with(input))
                .map(|s| (*s).to_string())
                .collect();
        }

        // Split input into `(leading_prefix, current_path_token)`
        let split_idx = input
            .rfind(char::is_whitespace)
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let cmd_prefix = &input[..split_idx];
        let token = &input[split_idx..];

        let (dir_to_read, typed_dir_prefix, file_prefix) = if token.is_empty() {
            (self.cwd.clone(), String::new(), String::new())
        } else if token == "~" {
            return vec![format!("{cmd_prefix}~/")];
        } else if let Some(after_tilde) = token.strip_prefix("~/") {
            let home = self.home_dir();
            match after_tilde.rfind('/') {
                Some(slash_pos) => {
                    let sub_dir = &after_tilde[..=slash_pos];
                    let leaf = &after_tilde[slash_pos + 1..];
                    (home.join(sub_dir), format!("~/{sub_dir}"), leaf.to_string())
                }
                None => (home, "~/".to_string(), after_tilde.to_string()),
            }
        } else {
            match token.rfind('/') {
                Some(slash_pos) => {
                    let dir_part = &token[..=slash_pos];
                    let leaf = &token[slash_pos + 1..];
                    let resolved_dir = if Path::new(dir_part).is_absolute() {
                        PathBuf::from(dir_part)
                    } else {
                        self.cwd.join(dir_part)
                    };
                    (resolved_dir, dir_part.to_string(), leaf.to_string())
                }
                None => (self.cwd.clone(), String::new(), token.to_string()),
            }
        };

        let Ok(entries) = fs::read_dir(&dir_to_read) else {
            return Vec::new();
        };

        let show_hidden = file_prefix.starts_with('.');
        let mut matches = Vec::new();

        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if !show_hidden && name_str.starts_with('.') {
                continue;
            }
            if !name_str.starts_with(&file_prefix) {
                continue;
            }
            let is_dir = entry.path().is_dir();
            let suffix = if is_dir { "/" } else { "" };
            matches.push(format!("{cmd_prefix}{typed_dir_prefix}{name_str}{suffix}"));
        }

        matches.sort();
        matches
    }

    pub fn git_status_badge(&self) -> Option<String> {
        let output = std::process::Command::new("git")
            .arg("--no-optional-locks")
            .arg("-C")
            .arg(&self.cwd)
            .args(["status", "--porcelain", "-b"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .ok()?;

        if !output.status.success() {
            return None;
        }

        let text = String::from_utf8_lossy(&output.stdout);
        let mut lines = text.lines();
        let header = lines.next()?;
        let branch = parse_porcelain_branch_header(header);
        let dirty_count = lines.filter(|l| !l.trim().is_empty()).count();

        if dirty_count == 0 {
            Some(format!("{branch} ✓"))
        } else {
            Some(format!("{branch} ●{dirty_count}"))
        }
    }
}

fn parse_porcelain_branch_header(header: &str) -> String {
    let rest = header.strip_prefix("## ").unwrap_or(header).trim();
    for prefix in ["No commits yet on ", "Initial commit on "] {
        if let Some(b) = rest.strip_prefix(prefix) {
            return b.trim().to_string();
        }
    }
    if rest.starts_with("HEAD (") {
        return "HEAD".to_string();
    }
    let before_dots = rest.split("...").next().unwrap_or(rest);
    before_dots
        .split_whitespace()
        .next()
        .unwrap_or("HEAD")
        .to_string()
}

async fn stream_pipe_lines<R>(
    pipe: R,
    is_stderr: bool,
    event_tx: Option<UnboundedSender<UiEvent>>,
) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut reader = BufReader::new(pipe);
    let mut collected = String::new();
    let mut line_buf = Vec::with_capacity(256);

    loop {
        line_buf.clear();
        let bytes_read = match reader.read_until(b'\n', &mut line_buf).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if bytes_read == 0 {
            break;
        }

        let chunk = String::from_utf8_lossy(&line_buf);
        if collected.len() < MAX_CAPTURED_STREAM_BYTES {
            let remaining = MAX_CAPTURED_STREAM_BYTES - collected.len();
            if chunk.len() <= remaining {
                collected.push_str(&chunk);
            } else {
                let mut cut = remaining;
                while cut > 0 && !chunk.is_char_boundary(cut) {
                    cut -= 1;
                }
                collected.push_str(&chunk[..cut]);
                collected.push_str("\n...[çıktı kısaltıldı]...\n");
            }
        }

        if let Some(tx) = &event_tx {
            let clean_line = chunk.trim_end_matches(['\r', '\n']).to_string();
            let _ = tx.send(UiEvent::ShellLine {
                is_stderr,
                line: clean_line,
            });
        }
    }

    collected
}

fn emit_line(event_tx: &Option<UnboundedSender<UiEvent>>, is_stderr: bool, line: &str) {
    if let Some(tx) = event_tx {
        let _ = tx.send(UiEvent::ShellLine {
            is_stderr,
            line: line.to_string(),
        });
    }
}

fn emit_finished(event_tx: &Option<UnboundedSender<UiEvent>>, res: &ShellExecResult) {
    if let Some(tx) = event_tx {
        let _ = tx.send(UiEvent::ShellFinished(res.clone()));
    }
}

fn has_shell_metacharacters_for_builtin(cmd: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' && !in_single {
            let _ = chars.next();
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double {
            if matches!(c, ';' | '|' | '&' | '>' | '<' | '\n' | '`') {
                return true;
            }
        }
    }
    false
}

fn has_unquoted_pipe_or_chain(cmd: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = cmd.chars();

    while let Some(c) = chars.next() {
        if c == '\\' && !in_single {
            let _ = chars.next();
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && matches!(c, '|' | '<') {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = PathBuf::from(format!("/tmp/{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir.canonicalize().unwrap_or(dir)
    }

    #[test]
    fn test_interactive_tui_command_detection() {
        assert!(StatefulShell::is_interactive_tui_command("!!cargo watch"));
        assert!(StatefulShell::is_interactive_tui_command("vim src/main.rs"));
        assert!(StatefulShell::is_interactive_tui_command(
            "TERM=xterm-256color nvim Cargo.toml"
        ));
        assert!(StatefulShell::is_interactive_tui_command("htop"));
        assert!(StatefulShell::is_interactive_tui_command("lazygit"));
        assert!(StatefulShell::is_interactive_tui_command("python3"));
        assert!(StatefulShell::is_interactive_tui_command("node"));

        assert!(!StatefulShell::is_interactive_tui_command("python3 script.py"));
        assert!(!StatefulShell::is_interactive_tui_command("node -e '1+1'"));
        assert!(!StatefulShell::is_interactive_tui_command("echo '1+1' | python3"));
        assert!(!StatefulShell::is_interactive_tui_command("cargo test"));
        assert_eq!(
            StatefulShell::strip_interactive_prefix("  !! htop "),
            "htop"
        );
    }

    #[tokio::test]
    async fn test_stateful_cd_export_and_zsh_pwd_persistence() {
        let root = make_temp_dir("korkut-shell-test");
        let sub_a = root.join("alpha");
        let sub_b = root.join("alpha/beta");
        fs::create_dir_all(&sub_b).unwrap();

        let (tx, mut rx) = unbounded_channel();
        let mut shell = StatefulShell::new(root.clone());

        // 1. Fast-path `cd alpha`
        let r1 = shell
            .execute("cd alpha", SandboxPolicy::StrictSeatbelt, Some(tx.clone()))
            .await
            .unwrap();
        assert_eq!(r1.exit_code, 0);
        assert_eq!(shell.cwd(), sub_a.as_path());

        // 2. Compound command changing directory inside `/bin/zsh` -> captured via `/tmp/korkut-pwd-*`!
        let r2 = shell
            .execute(
                "cd beta && pwd",
                SandboxPolicy::StrictSeatbelt,
                Some(tx.clone()),
            )
            .await
            .unwrap();
        assert_eq!(r2.exit_code, 0);
        assert_eq!(shell.cwd(), sub_b.as_path());
        assert!(r2.stdout.trim().ends_with("alpha/beta"));

        // 3. `cd -` returns to `alpha`
        let r3 = shell
            .execute("cd -", SandboxPolicy::StrictSeatbelt, Some(tx.clone()))
            .await
            .unwrap();
        assert_eq!(r3.exit_code, 0);
        assert_eq!(shell.cwd(), sub_a.as_path());

        // 4. `export` + subsequent command reads override, `unset` clears it
        shell
            .execute(
                "export KORKUT_GREETING='merhaba dunya'",
                SandboxPolicy::StrictSeatbelt,
                None,
            )
            .await
            .unwrap();
        let r4 = shell
            .execute(
                "echo \"$KORKUT_GREETING\"",
                SandboxPolicy::StrictSeatbelt,
                Some(tx),
            )
            .await
            .unwrap();
        assert_eq!(r4.stdout.trim(), "merhaba dunya");

        shell
            .execute("unset KORKUT_GREETING", SandboxPolicy::StrictSeatbelt, None)
            .await
            .unwrap();
        let r5 = shell
            .execute(
                "echo \"val:${KORKUT_GREETING:-empty}\"",
                SandboxPolicy::StrictSeatbelt,
                None,
            )
            .await
            .unwrap();
        assert_eq!(r5.stdout.trim(), "val:empty");

        // Verify UiEvents were streamed
        let mut saw_line = false;
        let mut saw_finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                UiEvent::ShellLine { .. } => saw_line = true,
                UiEvent::ShellFinished(_) => saw_finished = true,
                _ => {}
            }
        }
        assert!(saw_line && saw_finished);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_complete_input_slash_and_paths() {
        let root = make_temp_dir("korkut-complete-test");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\n").unwrap();
        fs::write(root.join("src/sandbox.rs"), "").unwrap();

        let shell = StatefulShell::new(root.clone());

        let slash = shell.complete_input("/wo");
        assert_eq!(slash, vec!["/worktree".to_string()]);

        let all_re = shell.complete_input("/re");
        assert!(all_re.contains(&"/reload".to_string()));
        assert!(all_re.contains(&"/remember".to_string()));
        assert!(all_re.contains(&"/resume".to_string()));

        let dir_comp = shell.complete_input("cd sr");
        assert_eq!(dir_comp, vec!["cd src/".to_string()]);

        let nested_comp = shell.complete_input("cat src/sa");
        assert_eq!(nested_comp, vec!["cat src/sandbox.rs".to_string()]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_git_status_badge() {
        let repo = make_temp_dir("korkut-badge-test");
        std::process::Command::new("git")
            .arg("init")
            .arg("-b")
            .arg("main")
            .current_dir(&repo)
            .output()
            .unwrap();
        fs::write(repo.join("README.md"), "# Test\n").unwrap();
        std::process::Command::new("git")
            .args(["add", "."])
            .current_dir(&repo)
            .output()
            .unwrap();
        std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=tester@korkut.local",
                "commit",
                "-m",
                "init",
            ])
            .current_dir(&repo)
            .output()
            .unwrap();

        let shell = StatefulShell::new(repo.clone());
        assert_eq!(shell.git_status_badge().as_deref(), Some("main ✓"));

        fs::write(repo.join("a.txt"), "1").unwrap();
        fs::write(repo.join("b.txt"), "2").unwrap();
        assert_eq!(shell.git_status_badge().as_deref(), Some("main ●2"));

        let _ = fs::remove_dir_all(&repo);
    }
}
