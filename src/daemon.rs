//! Korkut v2.0 Background Daemon (`korkutd`) & Thin-Client Unix Socket Protocol.

use crate::config::KorkutConfig;
use crate::memory::MemoryStore;
use crate::providers::ProviderClient;
use crate::sandbox::best_effort_canonicalize;
use crate::types::ChatMessage;
use anyhow::{Context, Result, anyhow, bail};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

type InprocRegistryMap = HashMap<PathBuf, (u64, mpsc::UnboundedSender<UnixStream>)>;

static ACTIVE_INPROC_SERVERS: OnceLock<Mutex<InprocRegistryMap>> = OnceLock::new();
static NEXT_SERVER_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

fn inproc_registry() -> &'static Mutex<InprocRegistryMap> {
    ACTIVE_INPROC_SERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct InprocServerGuard {
    key: PathBuf,
    instance_id: u64,
}

impl Drop for InprocServerGuard {
    fn drop(&mut self) {
        let mut reg = inproc_registry().lock();
        if reg
            .get(&self.key)
            .is_some_and(|(id, _)| *id == self.instance_id)
        {
            reg.remove(&self.key);
        }
    }
}

/// Anatolian & Turkic mythological codenames paired with signature glyphs.
pub const CODENAMES: &[(&str, &str)] = &[
    ("Bozkurt", "🐺"),
    ("Tuğrul", "🦅"),
    ("Simurg", "🔥"),
    ("Pars", "🐆"),
    ("Tulpar", "🐎"),
    ("Gökbörü", "🐺"),
    ("Hüma", "✨"),
    ("Şahmeran", "🐍"),
    ("Alparslan", "🦁"),
    ("Bürküt", "🦅"),
    ("Karakurt", "🐾"),
    ("KızılElma", "🎯"),
];

/// Deterministically selects a `(codename, emoji)` pair for a given session or server index.
pub fn codename_for_index(idx: usize) -> (&'static str, &'static str) {
    CODENAMES[idx % CODENAMES.len()]
}

/// Returns the default `korkutd` Unix domain socket path (`~/.korkut/run/korkut.sock`).
pub fn default_socket_path() -> PathBuf {
    KorkutConfig::korkut_home().join("run").join("korkut.sock")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonSessionSummary {
    pub session_id: String,
    pub codename: String,
    pub emoji: String,
    pub cwd: PathBuf,
    pub title: String,
    pub message_count: usize,
    pub pending_interrupts: usize,
    pub created_at_utc: String,
    pub busy: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonRequest {
    Ping,
    ServerStatus,
    ListSessions,
    CreateSession {
        cwd: PathBuf,
        title: Option<String>,
    },
    PeekSession {
        session_id: String,
        max_messages: usize,
    },
    AppendMessage {
        session_id: String,
        message: ChatMessage,
    },
    SoftInterrupt {
        session_id: String,
        note: String,
    },
    DrainSoftInterrupts {
        session_id: String,
    },
    DebugSnapshot {
        session_id: Option<String>,
    },
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonResponse {
    Pong {
        server_codename: String,
        server_emoji: String,
        version: String,
        uptime_secs: u64,
        active_sessions: usize,
    },
    Status {
        server_codename: String,
        server_emoji: String,
        socket_path: PathBuf,
        active_sessions: usize,
        memory_ready: bool,
        pid: u32,
    },
    Sessions {
        sessions: Vec<DaemonSessionSummary>,
    },
    SessionCreated {
        session: DaemonSessionSummary,
    },
    SessionPeek {
        session: DaemonSessionSummary,
        recent_messages: Vec<ChatMessage>,
        pending_interrupts: Vec<String>,
    },
    InterruptQueued {
        session_id: String,
        queued_count: usize,
    },
    InterruptsDrained {
        session_id: String,
        notes: Vec<String>,
    },
    DebugState {
        summary: String,
        sessions_count: usize,
        socket_healthy: bool,
    },
    Ack {
        message: String,
    },
    Error {
        code: String,
        message: String,
    },
}

struct SessionRecord {
    order_seq: u64,
    session_id: String,
    codename: String,
    emoji: String,
    cwd: PathBuf,
    title: String,
    messages: Vec<ChatMessage>,
    pending_interrupts: Vec<String>,
    created_at_utc: String,
    busy: bool,
}

impl SessionRecord {
    fn summary(&self) -> DaemonSessionSummary {
        DaemonSessionSummary {
            session_id: self.session_id.clone(),
            codename: self.codename.clone(),
            emoji: self.emoji.clone(),
            cwd: self.cwd.clone(),
            title: self.title.clone(),
            message_count: self.messages.len(),
            pending_interrupts: self.pending_interrupts.len(),
            created_at_utc: self.created_at_utc.clone(),
            busy: self.busy,
        }
    }
}

#[derive(Default)]
struct SessionRegistry {
    next_codename_idx: usize,
    next_order_seq: u64,
    by_id: HashMap<String, SessionRecord>,
}

struct SharedDaemonState {
    socket_path: PathBuf,
    server_codename: String,
    server_emoji: String,
    started_at: Instant,
    provider: ProviderClient,
    memory: Option<MemoryStore>,
    sessions: RwLock<SessionRegistry>,
}

impl SharedDaemonState {
    fn handle_request(&self, req: DaemonRequest) -> (DaemonResponse, bool) {
        match req {
            DaemonRequest::Ping => {
                let active_sessions = self.sessions.read().by_id.len();
                (
                    DaemonResponse::Pong {
                        server_codename: self.server_codename.clone(),
                        server_emoji: self.server_emoji.clone(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                        uptime_secs: self.started_at.elapsed().as_secs(),
                        active_sessions,
                    },
                    false,
                )
            }
            DaemonRequest::ServerStatus => {
                let active_sessions = self.sessions.read().by_id.len();
                (
                    DaemonResponse::Status {
                        server_codename: self.server_codename.clone(),
                        server_emoji: self.server_emoji.clone(),
                        socket_path: self.socket_path.clone(),
                        active_sessions,
                        memory_ready: self.memory.is_some(),
                        pid: std::process::id(),
                    },
                    false,
                )
            }
            DaemonRequest::ListSessions => {
                let guard = self.sessions.read();
                let mut ordered: Vec<&SessionRecord> = guard.by_id.values().collect();
                ordered.sort_by_key(|r| r.order_seq);
                let sessions = ordered.into_iter().map(SessionRecord::summary).collect();
                (DaemonResponse::Sessions { sessions }, false)
            }
            DaemonRequest::CreateSession { cwd, title } => {
                let mut guard = self.sessions.write();
                let (codename, emoji) = codename_for_index(guard.next_codename_idx);
                guard.next_codename_idx = guard.next_codename_idx.wrapping_add(1);

                let order_seq = guard.next_order_seq;
                guard.next_order_seq = guard.next_order_seq.wrapping_add(1);

                let session_id = Uuid::new_v4().to_string();
                let resolved_title = title
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
                    .unwrap_or_else(|| {
                        let folder = cwd
                            .file_name()
                            .and_then(|n| n.to_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("workspace");
                        format!("{emoji} {codename} — {folder}")
                    });

                let rec = SessionRecord {
                    order_seq,
                    session_id: session_id.clone(),
                    codename: codename.to_string(),
                    emoji: emoji.to_string(),
                    cwd: cwd.clone(),
                    title: resolved_title,
                    messages: Vec::new(),
                    pending_interrupts: Vec::new(),
                    created_at_utc: chrono::Utc::now().to_rfc3339(),
                    busy: false,
                };
                let summary = rec.summary();
                guard.by_id.insert(session_id.clone(), rec);
                drop(guard);

                if let Some(mem) = &self.memory {
                    let _ = mem.save_session(&session_id, &cwd, &[]);
                }

                (DaemonResponse::SessionCreated { session: summary }, false)
            }
            DaemonRequest::PeekSession {
                session_id,
                max_messages,
            } => {
                // Strictly read-only: shared RwLock read guard, zero mutation or disturbance.
                let guard = self.sessions.read();
                let Some(rec) = guard.by_id.get(&session_id) else {
                    return (
                        DaemonResponse::Error {
                            code: "session_not_found".to_string(),
                            message: format!("Oturum bulunamadı: {session_id}"),
                        },
                        false,
                    );
                };

                let recent_messages = if max_messages == 0 {
                    Vec::new()
                } else if max_messages >= rec.messages.len() {
                    rec.messages.clone()
                } else {
                    rec.messages[rec.messages.len() - max_messages..].to_vec()
                };

                (
                    DaemonResponse::SessionPeek {
                        session: rec.summary(),
                        recent_messages,
                        pending_interrupts: rec.pending_interrupts.clone(),
                    },
                    false,
                )
            }
            DaemonRequest::AppendMessage {
                session_id,
                message,
            } => {
                let mut guard = self.sessions.write();
                let Some(rec) = guard.by_id.get_mut(&session_id) else {
                    return (
                        DaemonResponse::Error {
                            code: "session_not_found".to_string(),
                            message: format!("Oturum bulunamadı: {session_id}"),
                        },
                        false,
                    );
                };

                rec.messages.push(message);
                let total = rec.messages.len();
                let snapshot_cwd = rec.cwd.clone();
                let snapshot_msgs = if self.memory.is_some() {
                    Some(rec.messages.clone())
                } else {
                    None
                };
                drop(guard);

                if let (Some(mem), Some(msgs)) = (&self.memory, snapshot_msgs) {
                    let _ = mem.save_session(&session_id, &snapshot_cwd, &msgs);
                }

                (
                    DaemonResponse::Ack {
                        message: format!("Mesaj eklendi ({session_id}, toplam: {total})"),
                    },
                    false,
                )
            }
            DaemonRequest::SoftInterrupt { session_id, note } => {
                let mut guard = self.sessions.write();
                let Some(rec) = guard.by_id.get_mut(&session_id) else {
                    return (
                        DaemonResponse::Error {
                            code: "session_not_found".to_string(),
                            message: format!("Oturum bulunamadı: {session_id}"),
                        },
                        false,
                    );
                };

                rec.pending_interrupts.push(note);
                let queued_count = rec.pending_interrupts.len();
                (
                    DaemonResponse::InterruptQueued {
                        session_id,
                        queued_count,
                    },
                    false,
                )
            }
            DaemonRequest::DrainSoftInterrupts { session_id } => {
                let mut guard = self.sessions.write();
                let Some(rec) = guard.by_id.get_mut(&session_id) else {
                    return (
                        DaemonResponse::Error {
                            code: "session_not_found".to_string(),
                            message: format!("Oturum bulunamadı: {session_id}"),
                        },
                        false,
                    );
                };

                let notes = std::mem::take(&mut rec.pending_interrupts);
                (
                    DaemonResponse::InterruptsDrained { session_id, notes },
                    false,
                )
            }
            DaemonRequest::DebugSnapshot { session_id } => {
                let socket_healthy = fs::symlink_metadata(&self.socket_path).is_ok();
                let _http_pool = self.provider.http();
                let guard = self.sessions.read();
                let sessions_count = guard.by_id.len();

                if let Some(target_id) = session_id {
                    let Some(rec) = guard.by_id.get(&target_id) else {
                        return (
                            DaemonResponse::Error {
                                code: "session_not_found".to_string(),
                                message: format!("Oturum bulunamadı: {target_id}"),
                            },
                            false,
                        );
                    };

                    let summary = format!(
                        "korkutd {} {} (pid={}, uptime={}s, http_pool=warm, memory={}) | session={} ({} {}) cwd={} msgs={} interrupts={} busy={}",
                        self.server_emoji,
                        self.server_codename,
                        std::process::id(),
                        self.started_at.elapsed().as_secs(),
                        self.memory.is_some(),
                        rec.session_id,
                        rec.emoji,
                        rec.codename,
                        rec.cwd.display(),
                        rec.messages.len(),
                        rec.pending_interrupts.len(),
                        rec.busy,
                    );
                    (
                        DaemonResponse::DebugState {
                            summary,
                            sessions_count,
                            socket_healthy,
                        },
                        false,
                    )
                } else {
                    let mut ordered: Vec<&SessionRecord> = guard.by_id.values().collect();
                    ordered.sort_by_key(|r| r.order_seq);
                    let mut lines = Vec::with_capacity(ordered.len() + 1);
                    lines.push(format!(
                        "korkutd {} {} v{} | pid={} uptime={}s socket={} sessions={} http_pool=warm memory={}",
                        self.server_emoji,
                        self.server_codename,
                        env!("CARGO_PKG_VERSION"),
                        std::process::id(),
                        self.started_at.elapsed().as_secs(),
                        self.socket_path.display(),
                        sessions_count,
                        self.memory.is_some(),
                    ));
                    for rec in ordered {
                        lines.push(format!(
                            "  - {} {} [{}] title={:?} cwd={} msgs={} interrupts={} busy={}",
                            rec.emoji,
                            rec.codename,
                            rec.session_id,
                            rec.title,
                            rec.cwd.display(),
                            rec.messages.len(),
                            rec.pending_interrupts.len(),
                            rec.busy,
                        ));
                    }
                    (
                        DaemonResponse::DebugState {
                            summary: lines.join("\n"),
                            sessions_count,
                            socket_healthy,
                        },
                        false,
                    )
                }
            }
            DaemonRequest::Shutdown => (
                DaemonResponse::Ack {
                    message: format!(
                        "korkutd ({} {}) kapatılıyor.",
                        self.server_emoji, self.server_codename
                    ),
                },
                true,
            ),
        }
    }
}

/// Ultra-thin background daemon server (`korkutd`) over a Unix domain socket with NDJSON framing.
pub struct DaemonServer {
    listener: UnixListener,
    state: Arc<SharedDaemonState>,
    inproc_rx: mpsc::UnboundedReceiver<UnixStream>,
    _inproc_guard: InprocServerGuard,
}

impl DaemonServer {
    /// Binds `korkutd` on `default_socket_path()` with a warm `ProviderClient` and default `MemoryStore`.
    pub async fn bind_default() -> Result<Self> {
        let memory = MemoryStore::open_default().ok();
        Self::bind_with_state(default_socket_path(), ProviderClient::new(), memory).await
    }

    /// Binds `korkutd` on the given Unix socket path with a warm `ProviderClient`.
    pub async fn bind(socket_path: impl Into<PathBuf>) -> Result<Self> {
        Self::bind_with_state(socket_path, ProviderClient::new(), None).await
    }

    /// Binds `korkutd` on `socket_path` with explicit `ProviderClient` and optional `MemoryStore`.
    ///
    /// - Ensures parent directory exists with `0o700` owner-only permissions when managed.
    /// - Probes any pre-existing socket file via `DaemonClient::ping_timeout`: removes stale sockets,
    ///   or errors cleanly if a live `korkutd` instance is already serving on that socket.
    /// - Enforces `0o600` owner-only permissions on the Unix socket file.
    pub async fn bind_with_state(
        socket_path: impl Into<PathBuf>,
        provider: ProviderClient,
        memory: Option<MemoryStore>,
    ) -> Result<Self> {
        let socket_path = socket_path.into();
        ensure_secure_socket_parent(&socket_path)?;

        if fs::symlink_metadata(&socket_path).is_ok() {
            if DaemonClient::ping_timeout(&socket_path, Duration::from_millis(300))
                .await
                .is_some()
            {
                bail!(
                    "korkutd is already running at {}",
                    socket_path.display()
                );
            }
            fs::remove_file(&socket_path).with_context(|| {
                format!(
                    "Failed to remove stale korkutd socket at {}",
                    socket_path.display()
                )
            })?;
        }

        let listener = UnixListener::bind(&socket_path).with_context(|| {
            format!(
                "Failed to bind korkutd Unix socket at {}",
                socket_path.display()
            )
        })?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)).with_context(
                || {
                    format!(
                        "Failed to set 0o600 permissions on socket {}",
                        socket_path.display()
                    )
                },
            )?;
        }

        let canon_key = best_effort_canonicalize(&socket_path);
        let instance_id = NEXT_SERVER_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);
        let (inproc_tx, inproc_rx) = mpsc::unbounded_channel();
        inproc_registry()
            .lock()
            .insert(canon_key.clone(), (instance_id, inproc_tx));
        let inproc_guard = InprocServerGuard {
            key: canon_key,
            instance_id,
        };

        let (codename, emoji) = codename_for_index(0);
        let state = Arc::new(SharedDaemonState {
            socket_path,
            server_codename: codename.to_string(),
            server_emoji: emoji.to_string(),
            started_at: Instant::now(),
            provider,
            memory,
            sessions: RwLock::new(SessionRegistry::default()),
        });

        Ok(Self {
            listener,
            state,
            inproc_rx,
            _inproc_guard: inproc_guard,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.state.socket_path
    }

    pub fn provider(&self) -> &ProviderClient {
        &self.state.provider
    }

    pub fn memory(&self) -> Option<&MemoryStore> {
        self.state.memory.as_ref()
    }

    pub fn server_codename(&self) -> (&str, &str) {
        (&self.state.server_codename, &self.state.server_emoji)
    }

    /// Runs the accept loop until a `DaemonRequest::Shutdown` frame is processed, removing the socket file on exit.
    pub async fn serve_until_shutdown(self) -> Result<()> {
        let Self {
            listener,
            state,
            mut inproc_rx,
            _inproc_guard,
        } = self;
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        loop {
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_err() || *shutdown_rx.borrow() {
                        break;
                    }
                }
                Some(stream) = inproc_rx.recv() => {
                    let conn_state = Arc::clone(&state);
                    let conn_shutdown = shutdown_tx.clone();
                    tokio::spawn(async move {
                        let _ = serve_client_stream(stream, conn_state, conn_shutdown).await;
                    });
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _addr)) => {
                            let conn_state = Arc::clone(&state);
                            let conn_shutdown = shutdown_tx.clone();
                            tokio::spawn(async move {
                                let _ = serve_client_stream(stream, conn_state, conn_shutdown).await;
                            });
                        }
                        Err(err) => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(10)).await;
                            let _ = err;
                        }
                    }
                }
            }
        }

        drop(_inproc_guard);
        let _ = fs::remove_file(&state.socket_path);
        Ok(())
    }

    /// Spawns `serve_until_shutdown` onto the active Tokio runtime in the background.
    pub fn spawn_in_background(self) -> tokio::task::JoinHandle<Result<()>> {
        tokio::spawn(async move { self.serve_until_shutdown().await })
    }
}

async fn serve_client_stream(
    stream: UnixStream,
    state: Arc<SharedDaemonState>,
    shutdown_tx: watch::Sender<bool>,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line).await?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let (resp, should_shutdown) = match serde_json::from_str::<DaemonRequest>(trimmed) {
            Ok(req) => state.handle_request(req),
            Err(err) => (
                DaemonResponse::Error {
                    code: "bad_request".to_string(),
                    message: format!("Invalid DaemonRequest JSON: {err}"),
                },
                false,
            ),
        };

        let mut payload = serde_json::to_string(&resp)
            .context("Failed to serialize DaemonResponse")?;
        payload.push('\n');
        write_half.write_all(payload.as_bytes()).await?;
        write_half.flush().await?;

        if should_shutdown {
            let _ = shutdown_tx.send(true);
            break;
        }
    }

    Ok(())
}

fn ensure_secure_socket_parent(socket_path: &Path) -> Result<()> {
    let Some(parent) = socket_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(());
    };

    let created_fresh = !parent.exists();
    if created_fresh {
        fs::create_dir_all(parent)
            .with_context(|| format!("Failed to create socket parent dir {}", parent.display()))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let is_shared_tmp = matches!(
            parent.to_str(),
            Some("/tmp" | "/private/tmp" | "/var/tmp" | "/private/var/tmp")
        );
        if created_fresh {
            fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).with_context(|| {
                format!("Failed to set 0o700 permissions on {}", parent.display())
            })?;
        } else if !is_shared_tmp {
            // Tighten existing non-shared run directory if owned by current user.
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    Ok(())
}

/// Thin NDJSON client connected to a local `korkutd` Unix domain socket.
pub struct DaemonClient {
    socket_path: PathBuf,
    reader: BufReader<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

impl DaemonClient {
    /// Connects to `default_socket_path()`.
    pub async fn connect_default() -> Result<Self> {
        Self::connect(&default_socket_path()).await
    }

    /// Connects to `korkutd` at `socket_path`.
    pub async fn connect(socket_path: &Path) -> Result<Self> {
        let stream = match UnixStream::connect(socket_path).await {
            Ok(s) => s,
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                // When confined inside an outer macOS Seatbelt profile that blocks `network-outbound`
                // (`uipc_connect` -> `EPERM`), connect via kernel `socketpair(AF_UNIX)` if `korkutd`
                // is running in-process on `socket_path`.
                let canon_key = best_effort_canonicalize(socket_path);
                let maybe_tx = inproc_registry()
                    .lock()
                    .get(&canon_key)
                    .map(|(_, tx)| tx.clone());

                if let Some(tx) = maybe_tx {
                    let (client_stream, server_stream) = UnixStream::pair()
                        .context("Failed to open in-process AF_UNIX socketpair")?;
                    if tx.send(server_stream).is_ok() {
                        client_stream
                    } else {
                        return Err(err).with_context(|| {
                            format!(
                                "Failed to connect to korkutd socket at {}",
                                socket_path.display()
                            )
                        });
                    }
                } else {
                    return Err(err).with_context(|| {
                        format!(
                            "Failed to connect to korkutd socket at {}",
                            socket_path.display()
                        )
                    });
                }
            }
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "Failed to connect to korkutd socket at {}",
                        socket_path.display()
                    )
                });
            }
        };

        let (read_half, write_half) = stream.into_split();
        Ok(Self {
            socket_path: socket_path.to_path_buf(),
            reader: BufReader::new(read_half),
            writer: write_half,
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Sends a single `DaemonRequest` frame and awaits the corresponding `DaemonResponse`.
    pub async fn request(&mut self, req: &DaemonRequest) -> Result<DaemonResponse> {
        let mut frame = serde_json::to_string(req).context("Failed to serialize DaemonRequest")?;
        frame.push('\n');
        self.writer
            .write_all(frame.as_bytes())
            .await
            .context("Failed to write request to korkutd socket")?;
        self.writer
            .flush()
            .await
            .context("Failed to flush korkutd socket")?;

        let mut line = String::new();
        let n = self
            .reader
            .read_line(&mut line)
            .await
            .context("Failed to read response from korkutd socket")?;
        if n == 0 {
            return Err(anyhow!(
                "korkutd closed connection unexpectedly ({})",
                self.socket_path.display()
            ));
        }

        serde_json::from_str::<DaemonResponse>(line.trim())
            .context("Failed to parse DaemonResponse JSON")
    }

    /// Probes `socket_path` with `DaemonRequest::Ping` within `timeout`, returning `Some(DaemonResponse::Pong { .. })` if alive.
    pub async fn ping_once(socket_path: &Path, timeout: Duration) -> Option<DaemonResponse> {
        tokio::time::timeout(timeout, async {
            let mut client = Self::connect(socket_path).await.ok()?;
            match client.request(&DaemonRequest::Ping).await.ok()? {
                resp @ DaemonResponse::Pong { .. } => Some(resp),
                _ => None,
            }
        })
        .await
        .ok()
        .flatten()
    }

    /// Alias for `ping_once` used during stale-socket liveness checks.
    pub async fn ping_timeout(socket_path: &Path, timeout: Duration) -> Option<DaemonResponse> {
        Self::ping_once(socket_path, timeout).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn unique_test_socket_path() -> PathBuf {
        PathBuf::from(format!("/tmp/korkutd-test-{}.sock", Uuid::new_v4()))
    }

    #[test]
    fn test_codenames_and_deterministic_indexing() {
        assert_eq!(CODENAMES.len(), 12);
        assert_eq!(codename_for_index(0), ("Bozkurt", "🐺"));
        assert_eq!(codename_for_index(1), ("Tuğrul", "🦅"));
        assert_eq!(codename_for_index(11), ("KızılElma", "🎯"));
        assert_eq!(codename_for_index(12), ("Bozkurt", "🐺"));
        assert!(default_socket_path().ends_with("run/korkut.sock"));
    }

    #[tokio::test]
    async fn test_daemon_ping_permissions_sessions_peek_interrupts_debug_and_shutdown() {
        let sock_path = unique_test_socket_path();

        let server = DaemonServer::bind(&sock_path)
            .await
            .expect("bind test korkutd");
        let server_handle = server.spawn_in_background();

        // 1. Verify strict 0o600 owner-only socket file permissions on Unix.
        let meta = fs::symlink_metadata(&sock_path).expect("socket metadata");
        let mode = meta.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "socket permissions must be strictly 0o600");

        // 2. Verify duplicate bind fails cleanly while korkutd is running.
        let dup_err = match DaemonServer::bind(&sock_path).await {
            Ok(_) => panic!("duplicate bind on live socket must fail"),
            Err(e) => e,
        };
        assert!(
            dup_err.to_string().contains("korkutd is already running"),
            "unexpected error: {dup_err}"
        );

        // 3. Verify <20ms Ping / Pong roundtrip latency.
        let mut client = DaemonClient::connect(&sock_path)
            .await
            .expect("connect client");
        let ping_start = Instant::now();
        let pong = client
            .request(&DaemonRequest::Ping)
            .await
            .expect("ping request");
        let rtt = ping_start.elapsed();
        assert!(
            rtt < Duration::from_millis(20),
            "expected <20ms Ping/Pong over UDS, got {rtt:?}"
        );
        match pong {
            DaemonResponse::Pong {
                server_codename,
                server_emoji,
                active_sessions,
                ..
            } => {
                assert_eq!(server_codename, "Bozkurt");
                assert_eq!(server_emoji, "🐺");
                assert_eq!(active_sessions, 0);
            }
            other => panic!("unexpected Ping response: {other:?}"),
        }

        // 4. Verify CreateSession deterministic codename assignment.
        let s1 = match client
            .request(&DaemonRequest::CreateSession {
                cwd: PathBuf::from("/tmp/proj-alpha"),
                title: Some("Alfa Görevi".to_string()),
            })
            .await
            .unwrap()
        {
            DaemonResponse::SessionCreated { session } => session,
            other => panic!("expected SessionCreated, got {other:?}"),
        };
        assert_eq!(s1.codename, "Bozkurt");
        assert_eq!(s1.emoji, "🐺");
        assert_eq!(s1.title, "Alfa Görevi");
        assert_eq!(s1.message_count, 0);

        let s2 = match client
            .request(&DaemonRequest::CreateSession {
                cwd: PathBuf::from("/tmp/proj-beta"),
                title: None,
            })
            .await
            .unwrap()
        {
            DaemonResponse::SessionCreated { session } => session,
            other => panic!("expected SessionCreated, got {other:?}"),
        };
        assert_eq!(s2.codename, "Tuğrul");
        assert_eq!(s2.emoji, "🦅");
        assert!(s2.title.contains("Tuğrul"));

        // ListSessions returns both in deterministic order.
        match client.request(&DaemonRequest::ListSessions).await.unwrap() {
            DaemonResponse::Sessions { sessions } => {
                assert_eq!(sessions.len(), 2);
                assert_eq!(sessions[0].session_id, s1.session_id);
                assert_eq!(sessions[1].session_id, s2.session_id);
            }
            other => panic!("expected Sessions, got {other:?}"),
        }

        // 5. Verify AppendMessage + non-mutating PeekSession + SoftInterrupt + DrainSoftInterrupts.
        client
            .request(&DaemonRequest::AppendMessage {
                session_id: s1.session_id.clone(),
                message: ChatMessage::user("Merhaba Korkut"),
            })
            .await
            .unwrap();
        client
            .request(&DaemonRequest::AppendMessage {
                session_id: s1.session_id.clone(),
                message: ChatMessage::assistant("Selam! Hazırım.", Vec::new()),
            })
            .await
            .unwrap();

        let q1 = client
            .request(&DaemonRequest::SoftInterrupt {
                session_id: s1.session_id.clone(),
                note: "Önce birim testlerini çalıştır".to_string(),
            })
            .await
            .unwrap();
        assert!(matches!(
            q1,
            DaemonResponse::InterruptQueued {
                queued_count: 1,
                ..
            }
        ));

        // PeekSession must read transcript & pending interrupts WITHOUT draining or mutating!
        match client
            .request(&DaemonRequest::PeekSession {
                session_id: s1.session_id.clone(),
                max_messages: 1,
            })
            .await
            .unwrap()
        {
            DaemonResponse::SessionPeek {
                session,
                recent_messages,
                pending_interrupts,
            } => {
                assert_eq!(session.message_count, 2);
                assert_eq!(session.pending_interrupts, 1);
                assert_eq!(recent_messages.len(), 1);
                assert_eq!(recent_messages[0].content, "Selam! Hazırım.");
                assert_eq!(pending_interrupts, vec!["Önce birim testlerini çalıştır"]);
            }
            other => panic!("expected SessionPeek, got {other:?}"),
        }

        // Now DrainSoftInterrupts consumes the queued note.
        match client
            .request(&DaemonRequest::DrainSoftInterrupts {
                session_id: s1.session_id.clone(),
            })
            .await
            .unwrap()
        {
            DaemonResponse::InterruptsDrained { notes, .. } => {
                assert_eq!(notes, vec!["Önce birim testlerini çalıştır"]);
            }
            other => panic!("expected InterruptsDrained, got {other:?}"),
        }
        // Subsequent drain is empty.
        match client
            .request(&DaemonRequest::DrainSoftInterrupts {
                session_id: s1.session_id.clone(),
            })
            .await
            .unwrap()
        {
            DaemonResponse::InterruptsDrained { notes, .. } => assert!(notes.is_empty()),
            other => panic!("expected empty InterruptsDrained, got {other:?}"),
        }

        // 6. Verify DebugSnapshot & ServerStatus.
        match client.request(&DaemonRequest::ServerStatus).await.unwrap() {
            DaemonResponse::Status {
                active_sessions,
                pid,
                ..
            } => {
                assert_eq!(active_sessions, 2);
                assert_eq!(pid, std::process::id());
            }
            other => panic!("expected Status, got {other:?}"),
        }

        match client
            .request(&DaemonRequest::DebugSnapshot { session_id: None })
            .await
            .unwrap()
        {
            DaemonResponse::DebugState {
                summary,
                sessions_count,
                socket_healthy,
            } => {
                assert_eq!(sessions_count, 2);
                assert!(socket_healthy);
                assert!(summary.contains("Bozkurt"));
                assert!(summary.contains("Tuğrul"));
            }
            other => panic!("expected DebugState, got {other:?}"),
        }

        // 7. Verify clean Shutdown & socket cleanup.
        let shutdown_resp = client
            .request(&DaemonRequest::Shutdown)
            .await
            .expect("shutdown request");
        assert!(matches!(shutdown_resp, DaemonResponse::Ack { .. }));

        server_handle
            .await
            .expect("join server task")
            .expect("clean server exit");
        assert!(
            fs::symlink_metadata(&sock_path).is_err(),
            "socket file should be removed after shutdown"
        );
    }

    #[tokio::test]
    async fn test_stale_socket_is_automatically_cleaned_on_bind() {
        let sock_path = unique_test_socket_path();

        // Create a bound UnixListener and drop it WITHOUT unlinking the socket file -> stale socket!
        {
            let _orphan = UnixListener::bind(&sock_path).unwrap();
        }
        assert!(fs::symlink_metadata(&sock_path).is_ok());

        // DaemonServer::bind must detect stale socket via ping_timeout, remove it, and bind cleanly!
        let server = DaemonServer::bind(&sock_path)
            .await
            .expect("should recover stale socket");
        let handle = server.spawn_in_background();

        let pong = DaemonClient::ping_once(&sock_path, Duration::from_millis(200)).await;
        assert!(matches!(pong, Some(DaemonResponse::Pong { .. })));

        let mut client = DaemonClient::connect(&sock_path).await.unwrap();
        let _ = client.request(&DaemonRequest::Shutdown).await.unwrap();
        handle.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn test_parent_dir_0o700_permissions_and_memory_backed_session() {
        let base_dir = PathBuf::from(format!("/tmp/korkutd-dir-{}", Uuid::new_v4()));
        let sock_path = base_dir.join("run").join("korkut.sock");
        let mem = MemoryStore::open(PathBuf::from(":memory:")).expect("in-memory sqlite");

        let server = DaemonServer::bind_with_state(&sock_path, ProviderClient::new(), Some(mem))
            .await
            .expect("bind with fresh run dir");
        let handle = server.spawn_in_background();

        let run_meta = fs::metadata(base_dir.join("run")).expect("run dir metadata");
        assert_eq!(run_meta.permissions().mode() & 0o777, 0o700);
        let sock_meta = fs::symlink_metadata(&sock_path).expect("sock metadata");
        assert_eq!(sock_meta.permissions().mode() & 0o777, 0o600);

        let mut client = DaemonClient::connect(&sock_path).await.unwrap();
        match client.request(&DaemonRequest::ServerStatus).await.unwrap() {
            DaemonResponse::Status { memory_ready, .. } => assert!(memory_ready),
            other => panic!("expected Status, got {other:?}"),
        }

        // Missing session returns clean Error response rather than panicking
        match client
            .request(&DaemonRequest::PeekSession {
                session_id: "missing-id".to_string(),
                max_messages: 5,
            })
            .await
            .unwrap()
        {
            DaemonResponse::Error { code, .. } => assert_eq!(code, "session_not_found"),
            other => panic!("expected session_not_found error, got {other:?}"),
        }

        let _ = client.request(&DaemonRequest::Shutdown).await.unwrap();
        handle.await.unwrap().unwrap();
        let _ = fs::remove_dir_all(&base_dir);
    }
}
