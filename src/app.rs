use crate::agents::run_agent_turn;
use crate::bg_tasks::BgTaskManager;
use crate::config::KorkutConfig;
use crate::daemon::{DaemonClient, DaemonResponse, codename_for_index, default_socket_path};
use crate::desktop::{
    desktop_status_report, install_desktop_apps, launch_desktop_window, pin_to_macos_dock,
};
use crate::gates::{PromptCacheTracker, SteppedTodoBoard};
use crate::graphics::detect_graphics_protocol;
use crate::indexer::{RepoSymbolMap, build_repo_map};
use crate::memory::{MemoryStore, SessionSummary};
use crate::ollama_setup::{
    HardwareSpec, OllamaBootstrapResult, bootstrap_ollama_ready, model_matches,
    ollama_status_report, recommend_ollama_model,
};
use crate::providers::{LlmResponse, ProviderClient};
use crate::pty_pane::EmbeddedPty;
use crate::router::SmartRouter;
use crate::sandbox::is_seatbelt_available;
use crate::schema_diet::{SchemaDietStats, ToolCategory, select_tools_for_turn};
use crate::selfdev::{
    ReloadSnapshot, exec_reload_with_snapshot, preferred_reload_binary,
    run_self_build_and_install, take_reload_snapshot,
};
use crate::shell::StatefulShell;
use crate::spatial::{ColumnWidth, SpatialCanvas, SpatialPaneKind};
use crate::stream_buffer::StreamBuffer;
use crate::swarm::run_swarm_goal;
use crate::tools::ToolContext;
use crate::types::{
    AgentRole, ApprovalDecision, ApprovalRequest, ChatMessage, MemoryEntry, OperatingMode,
    ProviderKind, SandboxPolicy, ShellExecResult, SwarmTaskOutcome, SwarmWorkerStatus, TokenUsage,
    UiEvent, WorktreeInfo,
};
use crate::worktree::WorktreeManager;
use anyhow::{Context, Result};
use crossterm::cursor;
use crossterm::event::{
    DisableMouseCapture, EnableMouseCapture, Event as CrosstermEvent, EventStream, KeyCode,
    KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    BeginSynchronizedUpdate, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use futures_util::StreamExt;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::AbortHandle;
use uuid::Uuid;

const ACTIVE_TICK_RATE: Duration = Duration::from_millis(8);
const IDLE_TICK_RATE: Duration = Duration::from_millis(120);
const MAX_HISTORY_ENTRIES: usize = 1_000;
const MAX_SHELL_OUTPUT_LINES: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorTab {
    AgentsSwarm,
    CodeMap,
    Memory,
    WorktreesSystem,
}

impl InspectorTab {
    pub fn all() -> &'static [InspectorTab] {
        &[
            Self::AgentsSwarm,
            Self::CodeMap,
            Self::Memory,
            Self::WorktreesSystem,
        ]
    }

    pub fn next(self) -> Self {
        match self {
            Self::AgentsSwarm => Self::CodeMap,
            Self::CodeMap => Self::Memory,
            Self::Memory => Self::WorktreesSystem,
            Self::WorktreesSystem => Self::AgentsSwarm,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::AgentsSwarm => "1:Ajan/Swarm",
            Self::CodeMap => "2:Harita",
            Self::Memory => "3:Hafıza",
            Self::WorktreesSystem => "4:Sistem",
        }
    }

    pub fn title_tr(self) -> &'static str {
        match self {
            Self::AgentsSwarm => "Uzman Ajanlar & Swarm",
            Self::CodeMap => "Kod Haritası (AST)",
            Self::Memory => "Yerel Hafıza (SQLite FTS5)",
            Self::WorktreesSystem => "Git Worktrees & Sistem",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SlashCommandDef {
    pub name: &'static str,
    pub usage: &'static str,
    pub description: &'static str,
    pub takes_args: bool,
}

pub const SLASH_COMMANDS: &[SlashCommandDef] = &[
    SlashCommandDef {
        name: "/help",
        usage: "/help",
        description: "Komut ve klavye kısayol rehberini göster",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/mode",
        usage: "/mode [terminal|agent|swarm]",
        description: "Çalışma modunu değiştir veya döndür (Tab / Ctrl+T)",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/terminal",
        usage: "/terminal",
        description: "Doğrudan TERMİNAL ($) kabuk moduna geç",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/agent",
        usage: "/agent [mimar|kod|guvenlik|arastirmaci|test]",
        description: "AJAN (⚡) moduna geç ve uzman rolünü seç",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/swarm",
        usage: "/swarm [hedef]",
        description: "SÜRÜ / SWARM (🐝) moduna geç veya hedefi paralel başlat",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/role",
        usage: "/role <mimar|kod|guvenlik|arastirmaci|test>",
        description: "Aktif uzman ajan rolünü değiştir (Ctrl+A)",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/provider",
        usage: "/provider <openrouter|anthropic|openai|gemini|ollama>",
        description: "Aktif sıfır-telemetri LLM sağlayıcısını seç",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/ollama",
        usage: "/ollama [status|setup|pull <model>]",
        description: "Yerel Ollama kurulumunu, sunucusunu ve donanıma uygun modeli yönet",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/key",
        usage: "/key <provider> <api_key>",
        description: "API anahtarını maskeleyerek 0600 izinle kaydet",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/model",
        usage: "/model <frontier_model> [fast_model]",
        description: "Aktif model(ler)i görüntüle veya güncelle",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/router",
        usage: "/router [on|off]",
        description: "SmartRouter otomatik model yönlendirmeyi aç/kapat",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/sandbox",
        usage: "/sandbox [strict|network|host]",
        description: "macOS Seatbelt çekirdek güvenlik politikasını değiştir",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/map",
        usage: "/map",
        description: "AST Kod Haritasını yeniden oluştur ve sağ panelde aç",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/memory",
        usage: "/memory [sorgu]",
        description: "SQLite FTS5 yerel hafızada tam metin araması yap",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/remember",
        usage: "/remember <not>",
        description: "Mimari/proje bilgisini kalıcı yerel hafızaya kaydet",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/worktree",
        usage: "/worktree [list|clean]",
        description: "İzole Git worktree alanlarını listele veya temizle",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/diff",
        usage: "/diff",
        description: "Çalışma dizinindeki Git diff çıktısını renklendirerek göster",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/fix",
        usage: "/fix [ek_not]",
        description: "Son hatalı kabuk komutunu AI ile teşhis et ve çöz (Ctrl+F)",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/self-build",
        usage: "/self-build",
        description: "Korkut kaynak kodunu test et, derle ve atomik kur",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/reload",
        usage: "/reload",
        description: "Oturumu koruyarak sıfır-kesintili execvp sıcak geçiş yap",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/doctor",
        usage: "/doctor",
        description: "Seatbelt, Git, Cargo, SQLite, Ollama ve API tanısını çalıştır",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/panel",
        usage: "/panel",
        description: "Sağ denetçi paneli sekmelerini döndür (F2 / Ctrl+B)",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/clear",
        usage: "/clear",
        description: "Zaman tüneli ekranını temizle (Ctrl+L)",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/spawn",
        usage: "/spawn [pty|agent|komut]",
        description: "Mekansal şeritte yeni canlı PTY veya uzman ajan sütunu aç (Alt+; / F5)",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/overview",
        usage: "/overview",
        description: "2B Kuş Bakışı Mekansal Tuval görünümünü aç/kapat (Alt+O / F3)",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/zen",
        usage: "/zen",
        description: "Yüzen Zen bilgi kartlarını (Önbellek, Şema, Todo, Bg) aç/kapat (Alt+I / F4)",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/expand",
        usage: "/expand",
        description: "Daraltılmış diff raylarını genişlet veya daralt (Alt+E)",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/bg",
        usage: "/bg [list|spawn <komut>|kill <id>]",
        description: "Olay güdümlü Seatbelt arka plan görevlerini yönet",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/daemon",
        usage: "/daemon",
        description: "korkutd arka plan sunucusu ve Unix soket durumunu denetle",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/desktop",
        usage: "/desktop [status|install|launch]",
        description: "macOS Masaüstü ve Spotlight uygulamasını (`Korkut Terminal.app`) yönet",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/torus",
        usage: "/torus",
        description: "3B SDF Raymarched Torus bekleme animasyonunu aç/kapat",
        takes_args: false,
    },
    SlashCommandDef {
        name: "/resume",
        usage: "/resume [ara|id]",
        description: "İki sütunlu canlı önizlemeli oturum seçiciyi aç (Alt+R)",
        takes_args: true,
    },
    SlashCommandDef {
        name: "/quit",
        usage: "/quit",
        description: "Oturumu ve geçmişi kaydederek Korkut'tan çık",
        takes_args: false,
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum TimelineEntry {
    WelcomeBanner,
    ShellBlock {
        command: String,
        cwd_display: String,
        lines: Vec<(bool, String)>,
        running: bool,
        exit_code: Option<i32>,
        duration_ms: Option<u64>,
        sandboxed: bool,
    },
    UserPrompt {
        mode: OperatingMode,
        role: AgentRole,
        text: String,
    },
    AssistantTurn {
        role: AgentRole,
        model: String,
        markdown: String,
        usage: Option<TokenUsage>,
    },
    ToolCard {
        agent: AgentRole,
        tool_name: String,
        summary: String,
        running: bool,
        is_error: bool,
        output_preview: String,
        diff_preview: Option<String>,
    },
    SwarmReport {
        summary: String,
        outcomes: Vec<SwarmTaskOutcome>,
    },
    SelfBuildCard {
        lines: Vec<String>,
        ready_binary: Option<PathBuf>,
        failed: bool,
    },
    DiffCard {
        title: String,
        diff: String,
    },
    Notice {
        is_error: bool,
        text: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HistoryJsonLine {
    ts: String,
    mode: String,
    cwd: String,
    entry: String,
}

#[derive(Debug, Clone)]
pub struct ReverseSearchState {
    pub query: String,
    pub match_index: Option<usize>,
    pub draft_before: String,
}

#[derive(Debug, Clone)]
pub struct ResumeModalState {
    pub filter: String,
    pub sessions: Vec<SessionSummary>,
    pub selected: usize,
    pub preview_messages: Vec<ChatMessage>,
}

enum InternalEvent {
    ShellDone {
        shell: StatefulShell,
        result: std::result::Result<ShellExecResult, String>,
    },
    AgentDone {
        role: AgentRole,
        history: Vec<ChatMessage>,
        result: std::result::Result<LlmResponse, String>,
    },
    SwarmDone {
        result: std::result::Result<(String, Vec<SwarmTaskOutcome>), String>,
    },
    SelfBuildDone {
        result: std::result::Result<PathBuf, String>,
    },
    RepoMapReady(RepoSymbolMap),
    OllamaProbed(Vec<String>),
    OllamaBootstrapDone(std::result::Result<OllamaBootstrapResult, String>),
}

pub struct AppState {
    pub session_id: String,
    pub session_codename: String,
    pub session_emoji: String,
    pub config: KorkutConfig,
    pub mode: OperatingMode,
    pub active_role: AgentRole,
    pub cwd: PathBuf,
    pub git_badge: Option<String>,
    pub seatbelt_available: bool,

    pub show_inspector: bool,
    pub inspector_tab: InspectorTab,

    // v2.0 Spatial Tiling, Embedded PTY, Zen Cards, Cache & Schema Diet
    pub spatial: SpatialCanvas,
    pub pty_panes: HashMap<String, EmbeddedPty>,
    pub prompt_cache: PromptCacheTracker,
    pub last_schema_diet: SchemaDietStats,
    pub unlocked_categories: Arc<parking_lot::RwLock<HashSet<ToolCategory>>>,
    pub todo_board: Arc<parking_lot::RwLock<SteppedTodoBoard>>,
    pub bg_tasks: BgTaskManager,
    pub diffs_collapsed: bool,
    pub show_zen_widgets: bool,
    pub show_idle_torus: bool,
    pub started_at: Instant,
    pub turn_counter: usize,
    pub resume_modal: Option<ResumeModalState>,

    pub timeline: Vec<TimelineEntry>,
    pub scroll_from_bottom: u16,
    pub last_timeline_max_scroll: u16,
    pub last_viewport_height: u16,

    // Input composer & history
    pub input: String,
    pub cursor_byte: usize,
    pub slash_selected: usize,
    pub history: Vec<String>,
    pub history_cursor: Option<usize>,
    pub history_draft: String,
    pub reverse_search: Option<ReverseSearchState>,

    // Streaming & active execution states
    pub stream_buffer: StreamBuffer,
    pub live_stream_text: String,
    pub live_reasoning_text: String,
    pub shell_busy: bool,
    pub agent_busy: bool,
    pub swarm_busy: bool,
    pub self_build_busy: bool,
    pub spinner_tick: usize,

    // Domain components & caches
    shell: Option<StatefulShell>,
    client: ProviderClient,
    memory: Option<MemoryStore>,
    approved_prefixes: Arc<Mutex<Vec<String>>>,
    pub chat_history: Vec<ChatMessage>,
    pub total_usage: TokenUsage,
    pub last_model_used: Option<String>,
    pub last_failed_shell: Option<ShellExecResult>,
    pub ready_reload_binary: Option<PathBuf>,

    // Right inspector live data
    pub swarm_workers: Vec<SwarmWorkerStatus>,
    pub repo_map: RepoSymbolMap,
    pub recent_memories: Vec<MemoryEntry>,
    pub worktrees: Vec<WorktreeInfo>,
    pub ollama_models: Vec<String>,

    // Human Security Gate queue
    pub approval_queue: VecDeque<ApprovalRequest>,

    // Lifecycle & reload/passthrough triggers
    pub should_quit: bool,
    pub dirty: bool,
    pending_tty_command: Option<String>,
    pending_reload_binary: Option<PathBuf>,
    last_ctrl_c: Option<Instant>,
    active_abort: Option<AbortHandle>,

    ui_tx: UnboundedSender<UiEvent>,
    ui_rx: UnboundedReceiver<UiEvent>,
    internal_tx: UnboundedSender<InternalEvent>,
    internal_rx: UnboundedReceiver<InternalEvent>,
}

impl AppState {
    pub fn new(initial_cwd: PathBuf, config: KorkutConfig, resume_snapshot: bool) -> Self {
        let resolved_cwd = if initial_cwd.is_dir() {
            initial_cwd
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };

        let (ui_tx, ui_rx) = unbounded_channel();
        let (internal_tx, internal_rx) = unbounded_channel();

        let memory = MemoryStore::open_default().ok();
        let history = load_history_entries(&KorkutConfig::history_path());
        let mode = config.default_mode;
        let shell = StatefulShell::new(resolved_cwd.clone());
        let git_badge = shell.git_status_badge();
        let worktrees = WorktreeManager::new(resolved_cwd.clone()).list_worktrees();
        let recent_memories = memory
            .as_ref()
            .and_then(|m| m.recent(Some(&resolved_cwd), 15).ok())
            .unwrap_or_default();

        let session_id = Uuid::new_v4().to_string();
        let code_seed: usize = session_id.bytes().map(usize::from).sum();
        let (codename, emoji) = codename_for_index(code_seed);
        let initial_diet = select_tools_for_turn("", false, &HashSet::new()).stats;

        let mut app = Self {
            session_id,
            session_codename: codename.to_string(),
            session_emoji: emoji.to_string(),
            config,
            mode,
            active_role: AgentRole::Architect,
            cwd: resolved_cwd,
            git_badge,
            seatbelt_available: is_seatbelt_available(),
            show_inspector: true,
            inspector_tab: InspectorTab::AgentsSwarm,
            spatial: SpatialCanvas::new(),
            pty_panes: HashMap::new(),
            prompt_cache: PromptCacheTracker::new(),
            last_schema_diet: initial_diet,
            unlocked_categories: Arc::new(parking_lot::RwLock::new(HashSet::new())),
            todo_board: Arc::new(parking_lot::RwLock::new(SteppedTodoBoard::new())),
            bg_tasks: BgTaskManager::new(),
            diffs_collapsed: true,
            show_zen_widgets: false,
            show_idle_torus: true,
            started_at: Instant::now(),
            turn_counter: 0,
            resume_modal: None,
            timeline: vec![TimelineEntry::WelcomeBanner],
            scroll_from_bottom: 0,
            last_timeline_max_scroll: 0,
            last_viewport_height: 20,
            input: String::new(),
            cursor_byte: 0,
            slash_selected: 0,
            history,
            history_cursor: None,
            history_draft: String::new(),
            reverse_search: None,
            stream_buffer: StreamBuffer::new(),
            live_stream_text: String::new(),
            live_reasoning_text: String::new(),
            shell_busy: false,
            agent_busy: false,
            swarm_busy: false,
            self_build_busy: false,
            spinner_tick: 0,
            shell: Some(shell),
            client: ProviderClient::new(),
            memory,
            approved_prefixes: Arc::new(Mutex::new(Vec::new())),
            chat_history: Vec::new(),
            total_usage: TokenUsage::default(),
            last_model_used: None,
            last_failed_shell: None,
            ready_reload_binary: None,
            swarm_workers: Vec::new(),
            repo_map: RepoSymbolMap::default(),
            recent_memories,
            worktrees,
            ollama_models: Vec::new(),
            approval_queue: VecDeque::new(),
            should_quit: false,
            dirty: true,
            pending_tty_command: None,
            pending_reload_binary: None,
            last_ctrl_c: None,
            active_abort: None,
            ui_tx,
            ui_rx,
            internal_tx,
            internal_rx,
        };

        if resume_snapshot {
            if let Some(snap) = take_reload_snapshot() {
                app.apply_reload_snapshot(snap);
            } else {
                app.push_notice(
                    false,
                    "♻ `--resume-snapshot` ile başlatıldı (bekleyen anlık görüntü bulunamadı).",
                );
            }
        }

        // Kick off non-blocking background AST map scan & local Ollama auto-bootstrap / discovery.
        app.spawn_repo_map_refresh();
        if app.config.active_provider == ProviderKind::Ollama {
            app.spawn_ollama_startup();
        } else {
            app.spawn_ollama_probe();
        }
        let _ = shell_git_fallback_update(&mut app);

        app
    }

    pub fn is_busy(&self) -> bool {
        self.shell_busy
            || self.agent_busy
            || self.swarm_busy
            || self.self_build_busy
            || !self.stream_buffer.is_empty()
    }

    pub fn active_status_line(&self) -> Option<String> {
        const FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let spin = FRAMES[self.spinner_tick % FRAMES.len()];
        if self.shell_busy {
            Some(format!("{spin} Kabuk komutu yürütülüyor... (Ctrl+C: Durdur)"))
        } else if self.swarm_busy {
            let running = self
                .swarm_workers
                .iter()
                .filter(|w| w.state == crate::types::SwarmWorkerState::Running)
                .count();
            Some(format!(
                "{spin} Swarm paralel ajanları çalışıyor ({running} aktif işçi)..."
            ))
        } else if self.agent_busy || !self.stream_buffer.is_empty() {
            Some(format!(
                "{spin} {} yanıt üretiyor...",
                self.active_role.title_tr()
            ))
        } else if self.self_build_busy {
            Some(format!(
                "{spin} Korkut kendi kendini test ediyor ve derliyor (`/self-build`)..."
            ))
        } else {
            None
        }
    }

    pub fn matching_slash_commands(&self) -> Vec<&'static SlashCommandDef> {
        if self.reverse_search.is_some() || !is_slash_command(&self.input) {
            return Vec::new();
        }
        let token = self
            .input
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        // Hide popup once arguments are actively being typed after a valid exact command + space.
        if self.input.contains(' ')
            && SLASH_COMMANDS
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&token))
        {
            return Vec::new();
        }
        SLASH_COMMANDS
            .iter()
            .filter(|cmd| cmd.name.starts_with(&token))
            .collect()
    }

    pub fn shortened_cwd(&self) -> String {
        shorten_path_for_header(&self.cwd)
    }

    fn apply_reload_snapshot(&mut self, snap: ReloadSnapshot) {
        if snap.cwd.is_dir() {
            self.cwd = snap.cwd.clone();
            if let Some(sh) = self.shell.as_mut() {
                sh.set_cwd(snap.cwd);
            }
        }
        self.mode = snap.mode;
        self.chat_history = snap.messages;

        if !snap.timeline_entries.is_empty() {
            self.timeline.clear();
            for raw in snap.timeline_entries {
                if let Ok(entry) = serde_json::from_str::<TimelineEntry>(&raw) {
                    self.timeline.push(entry);
                } else {
                    self.timeline.push(TimelineEntry::Notice {
                        is_error: false,
                        text: raw,
                    });
                }
            }
        }

        self.refresh_workspace_metadata();
        self.push_notice(
            false,
            "♻ Sıfır-Kesintili Sıcak Geçiş (`execvp`) tamamlandı — dizin, geçmiş ve oturum korundu!",
        );
    }

    fn build_reload_snapshot(&self) -> ReloadSnapshot {
        let serialized_timeline: Vec<String> = self
            .timeline
            .iter()
            .rev()
            .take(120)
            .rev()
            .map(|entry| {
                serde_json::to_string(entry).unwrap_or_else(|_| format!("{entry:?}"))
            })
            .collect();

        ReloadSnapshot {
            cwd: self.cwd.clone(),
            mode: self.mode,
            messages: self.chat_history.clone(),
            timeline_entries: serialized_timeline,
        }
    }

    fn push_notice(&mut self, is_error: bool, text: impl Into<String>) {
        self.timeline.push(TimelineEntry::Notice {
            is_error,
            text: text.into(),
        });
        self.scroll_from_bottom = 0;
        self.dirty = true;
    }

    fn refresh_workspace_metadata(&mut self) {
        if let Some(sh) = self.shell.as_ref() {
            self.git_badge = sh.git_status_badge();
        }
        if self.git_badge.is_none() {
            let _ = shell_git_fallback_update(self);
        }
        self.worktrees = WorktreeManager::new(self.cwd.clone()).list_worktrees();
        if let Some(mem) = self.memory.as_ref() {
            if let Ok(entries) = mem.recent(Some(&self.cwd), 15) {
                self.recent_memories = entries;
            }
        }
    }

    fn spawn_repo_map_refresh(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cwd = self.cwd.clone();
        let tx = self.internal_tx.clone();
        handle.spawn(async move {
            let res = tokio::task::spawn_blocking(move || build_repo_map(&cwd, 200)).await;
            if let Ok(Ok(map)) = res {
                let _ = tx.send(InternalEvent::RepoMapReady(map));
            }
        });
    }

    fn spawn_ollama_probe(&self) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let client = self.client.clone();
        let url = self.config.ollama_base_url.clone();
        let tx = self.internal_tx.clone();
        handle.spawn(async move {
            let models = client.probe_ollama_models(&url).await;
            let _ = tx.send(InternalEvent::OllamaProbed(models));
        });
    }

    fn spawn_ollama_startup(&self) {
        #[cfg(test)]
        {
            self.spawn_ollama_probe();
        }
        #[cfg(not(test))]
        {
            self.spawn_ollama_bootstrap(false, None);
        }
    }

    fn spawn_ollama_bootstrap(&self, force_optimal: bool, explicit_model: Option<String>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let cfg = self.config.clone();
        let ui_tx = self.ui_tx.clone();
        let internal_tx = self.internal_tx.clone();
        handle.spawn(async move {
            let res = bootstrap_ollama_ready(
                &cfg,
                force_optimal,
                explicit_model.as_deref(),
                Some(ui_tx),
            )
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = internal_tx.send(InternalEvent::OllamaBootstrapDone(res));
        });
    }

    fn on_tick(&mut self, dt: Duration) {
        if self.is_busy() {
            self.spinner_tick = self.spinner_tick.wrapping_add(1);
            self.dirty = true;
        } else if self.show_idle_torus && self.timeline.len() <= 1 && !self.spatial.is_multi_column_active() {
            self.dirty = true;
        }

        if let Some(revealed) = self.stream_buffer.tick(dt) {
            self.live_stream_text.push_str(&revealed);
            self.scroll_from_bottom = 0;
            self.dirty = true;
        }

        // Poll all live embedded PTY columns and refresh miniature spatial previews
        if !self.pty_panes.is_empty() {
            let mut updated_ids: Vec<(String, Vec<String>, bool)> = Vec::new();
            for (pane_id, pty) in &mut self.pty_panes {
                let bytes = pty.poll_output();
                if bytes > 0 {
                    self.dirty = true;
                    let tail = pty
                        .screen()
                        .plain_text_tail(6)
                        .lines()
                        .map(ToString::to_string)
                        .collect();
                    let alive = pty.is_alive();
                    updated_ids.push((pane_id.clone(), tail, alive));
                }
            }
            for (pane_id, preview, alive) in updated_ids {
                for ws in &mut self.spatial.workspaces {
                    for col in &mut ws.columns {
                        if let SpatialPaneKind::PtyColumn { pane_id: pid, .. } = &col.kind
                            && pid == &pane_id
                        {
                            col.preview_lines = preview.clone();
                            col.status_line = if alive {
                                "Canlı PTY".to_string()
                            } else {
                                "Tamamlandı".to_string()
                            };
                            col.busy = alive;
                        }
                    }
                }
            }
        }
    }

    fn handle_ui_event(&mut self, ev: UiEvent) {
        self.dirty = true;
        match ev {
            UiEvent::StreamDelta(chunk) => {
                self.stream_buffer.push(&chunk);
            }
            UiEvent::StreamReasoning(delta) => {
                self.live_reasoning_text.push_str(&delta);
                if self.live_reasoning_text.len() > 1_200 {
                    // Keep the most recent reasoning tail at a valid UTF-8 boundary.
                    let target = self.live_reasoning_text.len() - 900;
                    if let Some((idx, _)) = self
                        .live_reasoning_text
                        .char_indices()
                        .find(|(i, _)| *i >= target)
                    {
                        self.live_reasoning_text.drain(..idx);
                    }
                }
            }
            UiEvent::StreamDone {
                full_text,
                usage,
                model_used,
            } => {
                let cost = if usage.estimated_cost_usd > 0.0 {
                    usage.estimated_cost_usd
                } else {
                    SmartRouter::estimate_cost_usd(
                        self.config.active_provider,
                        &model_used,
                        usage.input_tokens,
                        usage.output_tokens,
                    )
                };
                self.total_usage.input_tokens += usage.input_tokens;
                self.total_usage.output_tokens += usage.output_tokens;
                self.total_usage.estimated_cost_usd += cost;
                self.turn_counter += 1;
                self.prompt_cache.record_turn(
                    self.config.active_provider,
                    self.turn_counter,
                    usage.input_tokens,
                );
                if !model_used.is_empty() {
                    self.last_model_used = Some(model_used);
                }
                if self.live_stream_text.is_empty()
                    && self.stream_buffer.is_empty()
                    && !full_text.is_empty()
                {
                    self.stream_buffer.push(&full_text);
                }
            }
            UiEvent::StreamError(err) => {
                let flushed = self.stream_buffer.flush_all();
                self.live_stream_text.push_str(&flushed);
                self.commit_live_assistant_if_any();
                self.live_reasoning_text.clear();
                self.push_notice(true, format!("Akış hatası: {err}"));
            }
            UiEvent::ShellLine { is_stderr, line } => {
                if let Some(TimelineEntry::ShellBlock { lines, .. }) =
                    self.timeline.iter_mut().rev().find(|e| {
                        matches!(e, TimelineEntry::ShellBlock { running: true, .. })
                    })
                {
                    if lines.len() < MAX_SHELL_OUTPUT_LINES {
                        lines.push((is_stderr, line));
                    } else if lines.len() == MAX_SHELL_OUTPUT_LINES {
                        lines.push((
                            false,
                            "… [çıktı kısaltıldı — son durum özeti aşağıdadır]".to_string(),
                        ));
                    }
                    self.scroll_from_bottom = 0;
                }
            }
            UiEvent::ShellFinished(res) => {
                self.finalize_running_shell_card(&res);
            }
            UiEvent::ToolStarted {
                agent,
                tool_name,
                summary,
            } => {
                let rest = self.stream_buffer.flush_all();
                self.live_stream_text.push_str(&rest);
                self.commit_live_assistant_if_any();
                self.live_reasoning_text.clear();

                self.timeline.push(TimelineEntry::ToolCard {
                    agent,
                    tool_name,
                    summary,
                    running: true,
                    is_error: false,
                    output_preview: String::new(),
                    diff_preview: None,
                });
                self.scroll_from_bottom = 0;
            }
            UiEvent::ToolFinished { agent, result } => {
                let preview = summarize_tool_content(&result.content, 6, 320);
                if let Some(TimelineEntry::ToolCard {
                    running,
                    is_error,
                    output_preview,
                    diff_preview,
                    ..
                }) = self.timeline.iter_mut().rev().find(|e| {
                    matches!(
                        e,
                        TimelineEntry::ToolCard {
                            running: true,
                            tool_name,
                            ..
                        } if *tool_name == result.name
                    )
                }) {
                    *running = false;
                    *is_error = result.is_error;
                    *output_preview = preview;
                    *diff_preview = result.diff_preview;
                } else {
                    self.timeline.push(TimelineEntry::ToolCard {
                        agent,
                        tool_name: result.name,
                        summary: format!("id={}", result.tool_call_id),
                        running: false,
                        is_error: result.is_error,
                        output_preview: preview,
                        diff_preview: result.diff_preview,
                    });
                }
                self.refresh_workspace_metadata();
                self.scroll_from_bottom = 0;
            }
            UiEvent::ApprovalNeeded(req) => {
                self.approval_queue.push_back(req);
            }
            UiEvent::SwarmStatusUpdate(workers) => {
                self.swarm_workers = workers;
                self.worktrees = WorktreeManager::new(self.cwd.clone()).list_worktrees();
            }
            UiEvent::SwarmCompleted { summary, outcomes } => {
                // Handled here if swarm emitted directly before SwarmDone task return.
                if self.swarm_busy {
                    self.swarm_busy = false;
                    self.timeline
                        .push(TimelineEntry::SwarmReport { summary, outcomes });
                    self.refresh_workspace_metadata();
                    self.scroll_from_bottom = 0;
                }
            }
            UiEvent::SystemNotice(msg) => {
                self.push_notice(false, msg);
            }
            UiEvent::SchemaDietUpdated(stats) => {
                self.last_schema_diet = stats;
            }
            UiEvent::SelfBuildOutput(line) => {
                if let Some(TimelineEntry::SelfBuildCard { lines, .. }) = self
                    .timeline
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, TimelineEntry::SelfBuildCard { .. }))
                {
                    if lines.len() >= 80 {
                        lines.remove(0);
                    }
                    lines.push(line);
                    self.scroll_from_bottom = 0;
                } else {
                    self.timeline.push(TimelineEntry::SelfBuildCard {
                        lines: vec![line],
                        ready_binary: None,
                        failed: false,
                    });
                }
            }
            UiEvent::SelfBuildReadyToReload { binary_path } => {
                self.ready_reload_binary = Some(binary_path.clone());
                if let Some(TimelineEntry::SelfBuildCard { ready_binary, .. }) = self
                    .timeline
                    .iter_mut()
                    .rev()
                    .find(|e| matches!(e, TimelineEntry::SelfBuildCard { .. }))
                {
                    *ready_binary = Some(binary_path);
                }
            }
        }
    }

    fn handle_internal_event(&mut self, ev: InternalEvent) {
        self.dirty = true;
        match ev {
            InternalEvent::ShellDone { mut shell, result } => {
                self.shell_busy = false;
                self.active_abort = None;
                match result {
                    Ok(exec_res) => {
                        if exec_res.cwd_after.is_dir() && shell.cwd() != exec_res.cwd_after {
                            shell.set_cwd(exec_res.cwd_after.clone());
                        }
                        self.cwd = shell.cwd().to_path_buf();
                        self.finalize_running_shell_card(&exec_res);
                    }
                    Err(err_msg) => {
                        if let Some(TimelineEntry::ShellBlock {
                            running,
                            exit_code,
                            lines,
                            ..
                        }) = self.timeline.iter_mut().rev().find(|e| {
                            matches!(e, TimelineEntry::ShellBlock { running: true, .. })
                        }) {
                            *running = false;
                            *exit_code = Some(-1);
                            lines.push((true, err_msg));
                        } else {
                            self.push_notice(true, format!("Kabuk hatası: {err_msg}"));
                        }
                    }
                }
                self.shell = Some(shell);
                self.refresh_workspace_metadata();
                self.spawn_repo_map_refresh();
            }
            InternalEvent::AgentDone {
                role,
                history,
                result,
            } => {
                self.agent_busy = false;
                self.active_abort = None;
                self.chat_history = history;

                let rest = self.stream_buffer.flush_all();
                self.live_stream_text.push_str(&rest);
                self.live_reasoning_text.clear();

                match result {
                    Ok(resp) => {
                        if self.live_stream_text.trim().is_empty()
                            && !resp.content.trim().is_empty()
                        {
                            self.live_stream_text = resp.content.clone();
                        }
                        if !resp.model.is_empty() {
                            self.last_model_used = Some(resp.model);
                        }
                        self.commit_live_assistant_for_role(role);
                        self.save_current_session_meta(true);
                    }
                    Err(err) => {
                        self.commit_live_assistant_for_role(role);
                        self.push_notice(
                            true,
                            format!(
                                "Ajan hatası ({}): {err}\nİpucu: `/key <provider> <API_KEY>` ile anahtar tanımlayabilir veya `/provider ollama` ile yerel modele geçebilirsiniz.",
                                role.title_tr()
                            ),
                        );
                    }
                }
                self.refresh_workspace_metadata();
            }
            InternalEvent::SwarmDone { result } => {
                let was_busy = self.swarm_busy;
                self.swarm_busy = false;
                self.active_abort = None;
                match result {
                    Ok((summary, outcomes)) => {
                        if was_busy && (!summary.is_empty() || !outcomes.is_empty()) {
                            self.timeline
                                .push(TimelineEntry::SwarmReport { summary, outcomes });
                        }
                    }
                    Err(err) => {
                        self.push_notice(true, format!("Swarm koordinasyon hatası: {err}"));
                    }
                }
                self.refresh_workspace_metadata();
                self.spawn_repo_map_refresh();
            }
            InternalEvent::SelfBuildDone { result } => {
                self.self_build_busy = false;
                self.active_abort = None;
                match result {
                    Ok(bin_path) => {
                        self.ready_reload_binary = Some(bin_path.clone());
                        if let Some(TimelineEntry::SelfBuildCard { ready_binary, .. }) = self
                            .timeline
                            .iter_mut()
                            .rev()
                            .find(|e| matches!(e, TimelineEntry::SelfBuildCard { .. }))
                        {
                            *ready_binary = Some(bin_path);
                        }
                    }
                    Err(err) => {
                        if let Some(TimelineEntry::SelfBuildCard { failed, lines, .. }) = self
                            .timeline
                            .iter_mut()
                            .rev()
                            .find(|e| matches!(e, TimelineEntry::SelfBuildCard { .. }))
                        {
                            *failed = true;
                            lines.push(format!("✗ Derleme hatası: {err}"));
                        } else {
                            self.push_notice(true, format!("Self-build hatası: {err}"));
                        }
                    }
                }
            }
            InternalEvent::RepoMapReady(map) => {
                self.repo_map = map;
            }
            InternalEvent::OllamaProbed(models) => {
                self.ollama_models = models;
            }
            InternalEvent::OllamaBootstrapDone(res) => match res {
                Ok(out) => {
                    self.ollama_models = out.installed_models.clone();
                    let mut config_changed = false;
                    if self.config.active_provider == ProviderKind::Ollama {
                        if out.pulled_model_now.is_some()
                            || !model_matches(&self.ollama_models, &self.config.frontier_model)
                        {
                            self.config.frontier_model = out.active_model.clone();
                            config_changed = true;
                        }
                        if out.pulled_model_now.is_some()
                            || !model_matches(&self.ollama_models, &self.config.fast_model)
                        {
                            self.config.fast_model = out.active_model.clone();
                            config_changed = true;
                        }
                    }
                    if config_changed {
                        let _ = self.config.save();
                    }
                    if out.installed_now || out.daemon_started_now || out.pulled_model_now.is_some()
                    {
                        self.push_notice(
                            false,
                            format!(
                                "🦙 Yerel Yapay Zeka Hazır: `{}` aktif! ({} · {:.0} GB RAM · %0 Telemetri · Ücretsiz)",
                                out.active_model,
                                out.hardware.cpu_brand,
                                out.hardware.total_ram_gib
                            ),
                        );
                    }
                }
                Err(err) => {
                    self.push_notice(
                        true,
                        format!(
                            "Yerel Ollama otomatik hazırlık uyarısı: {err}\nİpucu: Tekrar denemek için `/ollama setup` veya bulut sağlayıcı için `/key` kullanabilirsiniz."
                        ),
                    );
                }
            },
        }
    }

    fn finalize_running_shell_card(&mut self, res: &ShellExecResult) {
        if res.exit_code != 0 {
            self.last_failed_shell = Some(res.clone());
        }
        if res.cwd_after.is_dir() {
            self.cwd = res.cwd_after.clone();
        }
        if let Some(TimelineEntry::ShellBlock {
            running,
            exit_code,
            duration_ms,
            sandboxed,
            lines,
            ..
        }) = self
            .timeline
            .iter_mut()
            .rev()
            .find(|e| matches!(e, TimelineEntry::ShellBlock { running: true, .. }))
        {
            *running = false;
            *exit_code = Some(res.exit_code);
            *duration_ms = Some(res.duration_ms);
            *sandboxed = res.sandboxed;

            // If shell implementation returned buffered stdout/stderr without ShellLine events, populate now.
            if lines.is_empty() {
                for l in res.stdout.lines().take(MAX_SHELL_OUTPUT_LINES) {
                    lines.push((false, l.to_string()));
                }
                for l in res.stderr.lines().take(MAX_SHELL_OUTPUT_LINES) {
                    lines.push((true, l.to_string()));
                }
            }
        }
        self.scroll_from_bottom = 0;
    }

    fn commit_live_assistant_if_any(&mut self) {
        let role = self.active_role;
        self.commit_live_assistant_for_role(role);
    }

    fn commit_live_assistant_for_role(&mut self, role: AgentRole) {
        let text = std::mem::take(&mut self.live_stream_text);
        if text.trim().is_empty() {
            return;
        }
        let model = self
            .last_model_used
            .clone()
            .unwrap_or_else(|| self.config.frontier_model.clone());
        self.timeline.push(TimelineEntry::AssistantTurn {
            role,
            model,
            markdown: text,
            usage: None,
        });
        self.scroll_from_bottom = 0;
    }

    fn handle_key_event(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.dirty = true;

        // 1. Human Security Approval Modal intercepts all keystrokes first!
        if !self.approval_queue.is_empty() {
            let decision = match key.code {
                KeyCode::Char('e')
                | KeyCode::Char('E')
                | KeyCode::Char('y')
                | KeyCode::Char('Y') => Some(ApprovalDecision::ApproveOnce),
                KeyCode::Char('o')
                | KeyCode::Char('O')
                | KeyCode::Char('a')
                | KeyCode::Char('A')
                | KeyCode::Char('d')
                | KeyCode::Char('D') => Some(ApprovalDecision::ApproveSessionPrefix),
                KeyCode::Char('h')
                | KeyCode::Char('H')
                | KeyCode::Char('n')
                | KeyCode::Char('N')
                | KeyCode::Esc => Some(ApprovalDecision::Deny),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    Some(ApprovalDecision::Deny)
                }
                _ => None,
            };
            if let Some(dec) = decision {
                if let Some(req) = self.approval_queue.pop_front() {
                    let label = match dec {
                        ApprovalDecision::ApproveOnce => "✓ Güvenlik onayı verildi (bir kez)",
                        ApprovalDecision::ApproveSessionPrefix => {
                            "✓ Güvenlik onayı verildi (oturum boyunca önek)"
                        }
                        ApprovalDecision::Deny => "✗ İşlem kullanıcı tarafından reddedildi",
                    };
                    let _ = req.respond_to.send(dec);
                    self.push_notice(dec == ApprovalDecision::Deny, format!("{label}: `{}`", req.command_or_action));
                }
            }
            return;
        }

        // 2. Reverse History Search (`Ctrl+R`) mode
        if self.reverse_search.is_some() {
            self.handle_reverse_search_key(key);
            return;
        }

        // 3. Two-Column Interactive `/resume` Session Picker Modal (`Alt+R` / `/resume`)
        if self.resume_modal.is_some() {
            self.handle_resume_modal_key(key);
            return;
        }

        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        // 4. Spatial Tiling, PTY Column & Cinematic TUI global shortcuts (`Alt+*` & `F3..F5`)
        if alt && !ctrl {
            match key.code {
                KeyCode::Char(';') => {
                    self.spawn_pty_column(None);
                    return;
                }
                KeyCode::Char('h') | KeyCode::Char('H') | KeyCode::Left => {
                    self.spatial.focus_left();
                    return;
                }
                KeyCode::Char('l') | KeyCode::Char('L') | KeyCode::Right => {
                    self.spatial.focus_right();
                    return;
                }
                KeyCode::Char('j') | KeyCode::Char('J') => {
                    self.spatial.workspace_down();
                    return;
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    self.spatial.workspace_up();
                    return;
                }
                KeyCode::Char('1') => {
                    self.spatial.set_focused_width(ColumnWidth::Quarter);
                    return;
                }
                KeyCode::Char('2') => {
                    self.spatial.set_focused_width(ColumnWidth::Half);
                    return;
                }
                KeyCode::Char('3') => {
                    self.spatial.set_focused_width(ColumnWidth::ThreeQuarter);
                    return;
                }
                KeyCode::Char('4') => {
                    self.spatial.set_focused_width(ColumnWidth::Full);
                    return;
                }
                KeyCode::Char('w') | KeyCode::Char('W') => {
                    self.close_focused_column();
                    return;
                }
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    self.spatial.toggle_overview();
                    return;
                }
                KeyCode::Char('i') | KeyCode::Char('I') => {
                    self.show_zen_widgets = !self.show_zen_widgets;
                    return;
                }
                KeyCode::Char('e') | KeyCode::Char('E') => {
                    self.diffs_collapsed = !self.diffs_collapsed;
                    return;
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    self.open_resume_modal("");
                    return;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::F(3) => {
                self.spatial.toggle_overview();
                return;
            }
            KeyCode::F(4) => {
                self.show_zen_widgets = !self.show_zen_widgets;
                return;
            }
            KeyCode::F(5) => {
                self.spawn_pty_column(None);
                return;
            }
            _ => {}
        }

        // 5. 2D Bird's-Eye Spatial Overview navigation (`Alt+O` / `F3`)
        if self.spatial.is_overview() {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    self.spatial.overview_mode = false;
                    return;
                }
                KeyCode::Left | KeyCode::Char('h') => {
                    self.spatial.focus_left();
                    return;
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    self.spatial.focus_right();
                    return;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.spatial.workspace_up();
                    return;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.spatial.workspace_down();
                    return;
                }
                _ => {}
            }
        }

        // 6. Direct VT100/xterm keystroke forwarding when a live Embedded PTY column is focused
        if self.input.is_empty()
            && let Some(SpatialPaneKind::PtyColumn { pane_id, .. }) =
                self.spatial.focused_column().map(|c| c.kind.clone())
        {
            if ctrl && matches!(key.code, KeyCode::Char('f') | KeyCode::Char('F')) {
                self.trigger_error_doctor(None);
                return;
            }
            if matches!(key.code, KeyCode::F(2)) {
                if !self.show_inspector {
                    self.show_inspector = true;
                } else {
                    self.inspector_tab = self.inspector_tab.next();
                }
                return;
            }
            if let Some(pty) = self.pty_panes.get_mut(&pane_id)
                && pty.is_alive()
            {
                let _ = pty.send_key_event(key);
                let _ = pty.poll_output();
                return;
            }
        }

        if ctrl {
            match key.code {
                KeyCode::Char('t') | KeyCode::Char('T') => {
                    self.mode = self.mode.next();
                    return;
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    self.show_inspector = !self.show_inspector;
                    return;
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.cycle_agent_role();
                    return;
                }
                KeyCode::Char('f') | KeyCode::Char('F') => {
                    self.trigger_error_doctor(None);
                    return;
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    self.start_reverse_search();
                    return;
                }
                KeyCode::Char('l') | KeyCode::Char('L') => {
                    self.timeline.clear();
                    self.scroll_from_bottom = 0;
                    return;
                }
                KeyCode::Char('u') | KeyCode::Char('U') => {
                    self.input.drain(..self.cursor_byte);
                    self.cursor_byte = 0;
                    self.slash_selected = 0;
                    return;
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    self.input.truncate(self.cursor_byte);
                    return;
                }
                KeyCode::Char('w') | KeyCode::Char('W') => {
                    self.delete_prev_word();
                    return;
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    self.handle_ctrl_c();
                    return;
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    if self.input.is_empty() && !self.is_busy() {
                        self.should_quit = true;
                    } else {
                        self.delete_char_forward();
                    }
                    return;
                }
                _ => {}
            }
        }

        match key.code {
            KeyCode::F(2) => {
                if !self.show_inspector {
                    self.show_inspector = true;
                } else {
                    self.inspector_tab = self.inspector_tab.next();
                }
            }
            KeyCode::Tab => {
                let slash_matches = self.matching_slash_commands();
                if !slash_matches.is_empty() {
                    let idx = self.slash_selected.min(slash_matches.len() - 1);
                    let chosen = slash_matches[idx];
                    self.input = if chosen.takes_args {
                        format!("{} ", chosen.name)
                    } else {
                        chosen.name.to_string()
                    };
                    self.cursor_byte = self.input.len();
                    self.slash_selected = 0;
                } else if self.input.trim().is_empty() {
                    self.mode = self.mode.next();
                } else if self.mode == OperatingMode::Terminal || self.input.starts_with('!') {
                    self.try_shell_tab_complete();
                } else {
                    self.mode = self.mode.next();
                }
            }
            KeyCode::BackTab => {
                // Cycle mode backwards: Swarm -> Agent -> Terminal -> Swarm
                self.mode = self.mode.next().next();
            }
            KeyCode::Enter => {
                self.submit_input();
            }
            KeyCode::Esc => {
                if !self.input.is_empty() {
                    self.input.clear();
                    self.cursor_byte = 0;
                    self.history_cursor = None;
                    self.slash_selected = 0;
                } else {
                    self.scroll_from_bottom = 0;
                }
            }
            KeyCode::PageUp => {
                let step = self.last_viewport_height.saturating_sub(3).max(4);
                self.scroll_up(step);
            }
            KeyCode::PageDown => {
                let step = self.last_viewport_height.saturating_sub(3).max(4);
                self.scroll_down(step);
            }
            KeyCode::Up if alt => {
                self.scroll_up(3);
            }
            KeyCode::Down if alt => {
                self.scroll_down(3);
            }
            KeyCode::Up => {
                let slash_len = self.matching_slash_commands().len();
                if slash_len > 0 {
                    if self.slash_selected == 0 {
                        self.slash_selected = slash_len - 1;
                    } else {
                        self.slash_selected -= 1;
                    }
                } else if self.input.is_empty()
                    && (self.scroll_from_bottom > 0 || self.history.is_empty())
                {
                    self.scroll_up(2);
                } else {
                    self.navigate_history_up();
                }
            }
            KeyCode::Down => {
                let slash_len = self.matching_slash_commands().len();
                if slash_len > 0 {
                    self.slash_selected = (self.slash_selected + 1) % slash_len;
                } else if self.input.is_empty() && self.scroll_from_bottom > 0 {
                    self.scroll_down(2);
                } else {
                    self.navigate_history_down();
                }
            }
            KeyCode::Home => {
                self.cursor_byte = 0;
            }
            KeyCode::End => {
                if self.cursor_byte == self.input.len() {
                    self.scroll_from_bottom = 0;
                } else {
                    self.cursor_byte = self.input.len();
                }
            }
            KeyCode::Left => {
                self.move_cursor_left();
            }
            KeyCode::Right => {
                self.move_cursor_right();
            }
            KeyCode::Backspace => {
                self.delete_char_backward();
                self.slash_selected = 0;
            }
            KeyCode::Delete => {
                self.delete_char_forward();
                self.slash_selected = 0;
            }
            KeyCode::Char(ch) => {
                self.insert_char(ch);
                self.slash_selected = 0;
            }
            _ => {}
        }
    }

    fn handle_mouse_event(&mut self, mouse: MouseEvent) {
        match mouse.kind {
            MouseEventKind::ScrollUp => {
                self.scroll_up(3);
                self.dirty = true;
            }
            MouseEventKind::ScrollDown => {
                self.scroll_down(3);
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn scroll_up(&mut self, lines: u16) {
        let max_s = self.last_timeline_max_scroll.max(lines);
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_add(lines).min(max_s);
    }

    fn scroll_down(&mut self, lines: u16) {
        self.scroll_from_bottom = self.scroll_from_bottom.saturating_sub(lines);
    }

    fn handle_ctrl_c(&mut self) {
        if !self.input.is_empty() {
            self.input.clear();
            self.cursor_byte = 0;
            self.history_cursor = None;
            return;
        }

        if let Some(abort) = self.active_abort.take() {
            abort.abort();
            self.agent_busy = false;
            self.swarm_busy = false;
            self.self_build_busy = false;
            let _ = self.stream_buffer.flush_all();
            self.commit_live_assistant_if_any();
            self.push_notice(true, "⚠ Aktif görev iptal edildi (`Ctrl+C`).");
            return;
        }

        let now = Instant::now();
        if let Some(prev) = self.last_ctrl_c {
            if now.duration_since(prev) <= Duration::from_millis(1500) {
                self.should_quit = true;
                return;
            }
        }
        self.last_ctrl_c = Some(now);
        self.push_notice(
            false,
            "Çıkmak için tekrar `Ctrl+C`, `Ctrl+D` veya `/quit` kullanın.",
        );
    }

    fn cycle_agent_role(&mut self) {
        let roles = AgentRole::all();
        let pos = roles
            .iter()
            .position(|r| *r == self.active_role)
            .unwrap_or(0);
        self.active_role = roles[(pos + 1) % roles.len()];
    }

    fn insert_char(&mut self, ch: char) {
        self.input.insert(self.cursor_byte, ch);
        self.cursor_byte += ch.len_utf8();
    }

    fn move_cursor_left(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        if let Some((idx, _)) = self.input[..self.cursor_byte].char_indices().next_back() {
            self.cursor_byte = idx;
        }
    }

    fn move_cursor_right(&mut self) {
        if self.cursor_byte >= self.input.len() {
            return;
        }
        if let Some(ch) = self.input[self.cursor_byte..].chars().next() {
            self.cursor_byte += ch.len_utf8();
        }
    }

    fn delete_char_backward(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        if let Some((idx, _)) = self.input[..self.cursor_byte].char_indices().next_back() {
            self.input.replace_range(idx..self.cursor_byte, "");
            self.cursor_byte = idx;
        }
    }

    fn delete_char_forward(&mut self) {
        if self.cursor_byte >= self.input.len() {
            return;
        }
        if let Some(ch) = self.input[self.cursor_byte..].chars().next() {
            let end = self.cursor_byte + ch.len_utf8();
            self.input.replace_range(self.cursor_byte..end, "");
        }
    }

    fn delete_prev_word(&mut self) {
        if self.cursor_byte == 0 {
            return;
        }
        let before = &self.input[..self.cursor_byte];
        let trimmed_len = before.trim_end().len();
        let word_start = before[..trimmed_len]
            .rfind(char::is_whitespace)
            .map(|i| i + 1)
            .unwrap_or(0);
        self.input.replace_range(word_start..self.cursor_byte, "");
        self.cursor_byte = word_start;
    }

    fn navigate_history_up(&mut self) {
        if self.history.is_empty() {
            return;
        }
        let next_idx = match self.history_cursor {
            None => {
                self.history_draft = self.input.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.history_cursor = Some(next_idx);
        self.input = self.history[next_idx].clone();
        self.cursor_byte = self.input.len();
    }

    fn navigate_history_down(&mut self) {
        let Some(idx) = self.history_cursor else {
            return;
        };
        if idx + 1 < self.history.len() {
            self.history_cursor = Some(idx + 1);
            self.input = self.history[idx + 1].clone();
        } else {
            self.history_cursor = None;
            self.input = std::mem::take(&mut self.history_draft);
        }
        self.cursor_byte = self.input.len();
    }

    fn start_reverse_search(&mut self) {
        let draft = self.input.clone();
        let initial_match = find_history_match(&self.history, "", None);
        self.reverse_search = Some(ReverseSearchState {
            query: String::new(),
            match_index: initial_match,
            draft_before: draft,
        });
    }

    fn handle_reverse_search_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(mut state) = self.reverse_search.take() else {
            return;
        };

        match key.code {
            KeyCode::Esc => {
                self.input = state.draft_before;
                self.cursor_byte = self.input.len();
            }
            KeyCode::Char('c') if ctrl => {
                self.input = state.draft_before;
                self.cursor_byte = self.input.len();
            }
            KeyCode::Char('r') | KeyCode::Char('R') if ctrl => {
                if let Some(cur) = state.match_index {
                    if cur > 0 {
                        state.match_index =
                            find_history_match(&self.history, &state.query, Some(cur - 1))
                                .or(Some(cur));
                    }
                }
                self.reverse_search = Some(state);
            }
            KeyCode::Up => {
                if let Some(cur) = state.match_index {
                    if cur > 0 {
                        state.match_index =
                            find_history_match(&self.history, &state.query, Some(cur - 1))
                                .or(Some(cur));
                    }
                }
                self.reverse_search = Some(state);
            }
            KeyCode::Tab | KeyCode::Right => {
                if let Some(idx) = state.match_index {
                    self.input = self.history[idx].clone();
                } else {
                    self.input = state.query;
                }
                self.cursor_byte = self.input.len();
            }
            KeyCode::Enter => {
                if let Some(idx) = state.match_index {
                    self.input = self.history[idx].clone();
                } else {
                    self.input = state.query;
                }
                self.cursor_byte = self.input.len();
                if !self.input.trim().is_empty() {
                    self.submit_input();
                }
            }
            KeyCode::Backspace => {
                state.query.pop();
                state.match_index = find_history_match(&self.history, &state.query, None);
                self.reverse_search = Some(state);
            }
            KeyCode::Char(ch) if !ctrl => {
                state.query.push(ch);
                state.match_index = find_history_match(&self.history, &state.query, None);
                self.reverse_search = Some(state);
            }
            _ => {
                self.reverse_search = Some(state);
            }
        }
    }

    pub fn current_reverse_search_match(&self) -> Option<&str> {
        let state = self.reverse_search.as_ref()?;
        let idx = state.match_index?;
        self.history.get(idx).map(|s| s.as_str())
    }

    fn record_history(&mut self, raw_entry: &str) {
        let masked = mask_sensitive_command(raw_entry.trim());
        if masked.is_empty() {
            return;
        }
        if self.history.last().is_some_and(|last| last == &masked) {
            return;
        }
        self.history.push(masked.clone());
        if self.history.len() > MAX_HISTORY_ENTRIES {
            let drain = self.history.len() - MAX_HISTORY_ENTRIES;
            self.history.drain(..drain);
        }
        let _ = append_history_entry(&KorkutConfig::history_path(), self.mode, &self.cwd, &masked);
    }

    fn try_shell_tab_complete(&mut self) {
        let is_bang = self.input.starts_with('!') && !self.input.starts_with("!!");
        let target_str = if is_bang {
            &self.input[1..]
        } else {
            &self.input[..]
        };

        let mut candidates = self
            .shell
            .as_ref()
            .map(|s| s.complete_input(target_str))
            .unwrap_or_default();

        if candidates.is_empty() {
            candidates = complete_filesystem_token(&self.cwd, target_str);
        }

        if let Some(first) = candidates.first() {
            self.input = if is_bang {
                format!("!{first}")
            } else {
                first.clone()
            };
            self.cursor_byte = self.input.len();
        }
    }

    fn submit_input(&mut self) {
        let raw = self.input.trim().to_string();
        self.input.clear();
        self.cursor_byte = 0;
        self.history_cursor = None;
        self.slash_selected = 0;
        self.scroll_from_bottom = 0;

        if raw.is_empty() {
            return;
        }

        self.record_history(&raw);

        if is_slash_command(&raw) {
            self.execute_slash_command(&raw);
            return;
        }

        // `!komut` or `!!komut` in ANY mode runs directly in the shell!
        if raw.starts_with("!!") {
            self.dispatch_shell_command(&raw);
            return;
        }
        if raw.starts_with('!') && self.mode != OperatingMode::Terminal {
            let cmd = raw.trim_start_matches('!').trim().to_string();
            if !cmd.is_empty() {
                self.dispatch_shell_command(&cmd);
            }
            return;
        }

        match self.mode {
            OperatingMode::Terminal => self.dispatch_shell_command(&raw),
            OperatingMode::Agent => self.dispatch_agent_prompt(&raw, self.active_role),
            OperatingMode::Swarm => self.dispatch_swarm_goal(&raw),
        }
    }

    fn dispatch_shell_command(&mut self, raw_cmd: &str) {
        if self.shell_busy {
            self.push_notice(
                true,
                "Şu anda çalışan bir kabuk komutu var; tamamlanmasını bekleyin.",
            );
            return;
        }

        let force_tty = raw_cmd.trim_start().starts_with("!!");
        let cleaned = StatefulShell::strip_interactive_prefix(raw_cmd).to_string();
        if cleaned.is_empty() {
            return;
        }

        if force_tty
            || StatefulShell::is_interactive_tui_command(&cleaned)
            || is_builtin_interactive_tui(&cleaned)
        {
            self.pending_tty_command = Some(cleaned);
            return;
        }

        let Some(mut shell) = self.shell.take() else {
            self.push_notice(true, "Kabuk oturumu şu anda meşgul.");
            return;
        };

        let cwd_display = shorten_path_for_header(&self.cwd);
        let policy = self.config.sandbox_policy;
        let sandboxed_hint = policy != SandboxPolicy::TrustedHost && self.seatbelt_available;

        self.timeline.push(TimelineEntry::ShellBlock {
            command: cleaned.clone(),
            cwd_display,
            lines: Vec::new(),
            running: true,
            exit_code: None,
            duration_ms: None,
            sandboxed: sandboxed_hint,
        });

        self.shell_busy = true;
        let ui_tx = self.ui_tx.clone();
        let internal_tx = self.internal_tx.clone();
        let cmd_owned = cleaned;

        tokio::spawn(async move {
            let res = shell
                .execute(&cmd_owned, policy, Some(ui_tx))
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = internal_tx.send(InternalEvent::ShellDone { shell, result: res });
        });
    }

    fn dispatch_agent_prompt(&mut self, prompt: &str, role: AgentRole) {
        if self.agent_busy || self.swarm_busy {
            self.push_notice(
                true,
                "Aktif bir AI görevi devam ediyor (`Ctrl+C` ile iptal edebilirsiniz).",
            );
            return;
        }

        self.timeline.push(TimelineEntry::UserPrompt {
            mode: OperatingMode::Agent,
            role,
            text: prompt.to_string(),
        });

        self.agent_busy = true;
        self.live_stream_text.clear();
        self.live_reasoning_text.clear();
        let _ = self.stream_buffer.flush_all();

        let cfg = self.config.clone();
        let client = self.client.clone();
        let mut history = std::mem::take(&mut self.chat_history);
        let prompt_owned = prompt.to_string();
        let memory = self.memory.clone();
        let mut tool_ctx =
            ToolContext::new(self.cwd.clone(), self.config.sandbox_policy, Some(self.ui_tx.clone()));
        tool_ctx.approved_prefixes = Arc::clone(&self.approved_prefixes);
        tool_ctx.unlocked_categories = Arc::clone(&self.unlocked_categories);
        tool_ctx.todo_board = Arc::clone(&self.todo_board);
        tool_ctx.bg_tasks = self.bg_tasks.clone();
        tool_ctx.memory = self.memory.clone();
        tool_ctx.agent_codename = self.session_codename.clone();
        tool_ctx.agent_emoji = self.session_emoji.clone();
        let internal_tx = self.internal_tx.clone();

        let join = tokio::spawn(async move {
            let res = run_agent_turn(
                role,
                &cfg,
                &client,
                &mut history,
                &prompt_owned,
                &tool_ctx,
                memory.as_ref(),
            )
            .await
            .map_err(|e| format!("{e:#}"));
            let _ = internal_tx.send(InternalEvent::AgentDone {
                role,
                history,
                result: res,
            });
        });
        self.active_abort = Some(join.abort_handle());
    }

    fn dispatch_swarm_goal(&mut self, goal: &str) {
        if self.swarm_busy || self.agent_busy {
            self.push_notice(
                true,
                "Aktif bir AI görevi devam ediyor (`Ctrl+C` ile iptal edebilirsiniz).",
            );
            return;
        }

        self.show_inspector = true;
        self.inspector_tab = InspectorTab::AgentsSwarm;
        self.swarm_workers.clear();

        self.timeline.push(TimelineEntry::UserPrompt {
            mode: OperatingMode::Swarm,
            role: AgentRole::Architect,
            text: goal.to_string(),
        });

        self.swarm_busy = true;
        let goal_owned = goal.to_string();
        let cfg = self.config.clone();
        let client = self.client.clone();
        let memory = self.memory.clone();
        let mut tool_ctx =
            ToolContext::new(self.cwd.clone(), self.config.sandbox_policy, Some(self.ui_tx.clone()));
        tool_ctx.approved_prefixes = Arc::clone(&self.approved_prefixes);
        tool_ctx.unlocked_categories = Arc::clone(&self.unlocked_categories);
        tool_ctx.todo_board = Arc::clone(&self.todo_board);
        tool_ctx.bg_tasks = self.bg_tasks.clone();
        tool_ctx.memory = self.memory.clone();
        tool_ctx.agent_codename = self.session_codename.clone();
        tool_ctx.agent_emoji = self.session_emoji.clone();
        let internal_tx = self.internal_tx.clone();

        let join = tokio::spawn(async move {
            let res = run_swarm_goal(&goal_owned, &cfg, &client, &tool_ctx, memory.as_ref())
                .await
                .map_err(|e| format!("{e:#}"));
            let _ = internal_tx.send(InternalEvent::SwarmDone { result: res });
        });
        self.active_abort = Some(join.abort_handle());
    }

    fn trigger_error_doctor(&mut self, extra_note: Option<&str>) {
        // 1. Check if a live Embedded PTY column is focused (or if no shell failed yet and a PTY has output)
        let focused_pty_tail = match self.spatial.focused_column().map(|c| c.kind.clone()) {
            Some(SpatialPaneKind::PtyColumn {
                pane_id,
                title,
                cwd,
            }) => self.pty_panes.get(&pane_id).and_then(|pty| {
                let tail = pty.screen().plain_text_tail(35);
                if tail.trim().is_empty() {
                    None
                } else {
                    Some((title, cwd, tail))
                }
            }),
            _ if self.last_failed_shell.is_none() => self
                .spatial
                .workspaces
                .iter()
                .flat_map(|w| &w.columns)
                .find_map(|col| match &col.kind {
                    SpatialPaneKind::PtyColumn {
                        pane_id,
                        title,
                        cwd,
                    } => self.pty_panes.get(pane_id).and_then(|pty| {
                        let tail = pty.screen().plain_text_tail(35);
                        if tail.trim().is_empty() {
                            None
                        } else {
                            Some((title.clone(), cwd.clone(), tail))
                        }
                    }),
                    _ => None,
                }),
            _ => None,
        };

        let diagnostic_prompt = if let Some((pty_title, pty_cwd, tail)) = focused_pty_tail {
            // Focus PrimarySession so the user immediately sees the live AI diagnosis!
            self.spatial.switch_to(0, 0);
            let mut p = format!(
                "Canlı gömülü PTY sütunundaki (`{pty_title}`) son terminal çıktısında hata/sorun incelenmesini istiyorum. Lütfen kök nedeni teşhis et ve çözümü uygula veya net komutu öner:\n\n\
                 - PTY Çalışma Dizini: `{}`\n\
                 - Son Terminal Çıktısı:\n```\n{}\n```\n",
                pty_cwd.display(),
                truncate_chars(&tail, 2_500)
            );
            if let Some(note) = extra_note.filter(|s| !s.trim().is_empty()) {
                p.push_str(&format!("\nKullanıcı Notu: {note}\n"));
            }
            p
        } else {
            let Some(failed) = self.last_failed_shell.clone() else {
                self.push_notice(
                    false,
                    "🩺 Henüz sıfır dışı kodla biten bir kabuk komutu veya aktif PTY çıktısı yok (`Ctrl+F` son hatayı AI ile çözer).",
                );
                return;
            };

            let mut p = format!(
                "Son çalıştırdığım kabuk komutu hata verdi. Lütfen kök nedeni teşhis et ve çözümü uygula veya net komutu öner:\n\n\
                 - Çalışma Dizini: `{}`\n\
                 - Komut: `{}`\n\
                 - Çıkış Kodu: `{}`\n",
                failed.cwd_after.display(),
                failed.command,
                failed.exit_code
            );
            if !failed.stderr.trim().is_empty() {
                p.push_str(&format!(
                    "- Stderr:\n```\n{}\n```\n",
                    truncate_chars(&failed.stderr, 2_000)
                ));
            }
            if !failed.stdout.trim().is_empty() {
                p.push_str(&format!(
                    "- Stdout:\n```\n{}\n```\n",
                    truncate_chars(&failed.stdout, 1_200)
                ));
            }
            if let Some(note) = extra_note.filter(|s| !s.trim().is_empty()) {
                p.push_str(&format!("\nKullanıcı Notu: {note}\n"));
            }
            p
        };

        let doctor_role = if self.active_role == AgentRole::Architect {
            AgentRole::Coder
        } else {
            self.active_role
        };
        self.dispatch_agent_prompt(&diagnostic_prompt, doctor_role);
    }

    pub fn save_current_session_meta(&self, clean_exit: bool) {
        if self.chat_history.is_empty() {
            return;
        }
        if let Some(mem) = self.memory.as_ref() {
            let total_toks = self.total_usage.input_tokens + self.total_usage.output_tokens;
            let _ = mem.save_session_with_meta(
                &self.session_id,
                &self.session_codename,
                &self.session_emoji,
                &self.cwd,
                &self.chat_history,
                total_toks,
                clean_exit,
            );
        }
    }

    pub fn spawn_pty_column(&mut self, command: Option<&str>) {
        let pane_id = format!("pty-{}", self.pty_panes.len() + 1);
        let title = match command {
            Some(c) if !c.trim().is_empty() => truncate_chars(c.trim(), 28),
            _ => format!("zsh ({})", shorten_path_for_header(&self.cwd)),
        };
        match EmbeddedPty::spawn(&self.cwd, 80, 24, command) {
            Ok(mut pty) => {
                let _ = pty.poll_output();
                self.pty_panes.insert(pane_id.clone(), pty);
                let kind = SpatialPaneKind::PtyColumn {
                    pane_id,
                    title: title.clone(),
                    cwd: self.cwd.clone(),
                };
                self.spatial.spawn_beside(kind, ColumnWidth::Half);
                self.dirty = true;
            }
            Err(err) => {
                self.push_notice(true, format!("Gömülü PTY sütunu açılamadı: {err}"));
            }
        }
    }

    pub fn spawn_agent_column(&mut self, role: AgentRole) {
        let idx = self.spatial.total_columns();
        let (codename, emoji) = codename_for_index(idx);
        let kind = SpatialPaneKind::AgentColumn {
            session_id: Uuid::new_v4().to_string(),
            codename: codename.to_string(),
            emoji: emoji.to_string(),
            role,
        };
        self.spatial.spawn_beside(kind, ColumnWidth::Half);
        self.dirty = true;
    }

    pub fn close_focused_column(&mut self) {
        if let Some(removed) = self.spatial.close_focused() {
            if let SpatialPaneKind::PtyColumn { pane_id, .. } = removed.kind {
                self.pty_panes.remove(&pane_id);
            }
            self.dirty = true;
        } else {
            self.push_notice(
                false,
                "Ana oturum sütunu kapatılamaz; Korkut'tan çıkmak için `/quit` kullanın.",
            );
        }
    }

    pub fn open_resume_modal(&mut self, initial_filter: &str) {
        let filter = initial_filter.trim().to_string();
        let sessions = self
            .memory
            .as_ref()
            .and_then(|m| {
                if filter.is_empty() {
                    m.list_sessions(None, 30).ok()
                } else {
                    m.search_sessions(&filter, 30).ok()
                }
            })
            .unwrap_or_default();

        let preview_messages = sessions
            .first()
            .and_then(|first| {
                self.memory
                    .as_ref()?
                    .load_session_by_id(&first.session_id)
                    .ok()
                    .flatten()
                    .map(|(_, msgs)| msgs)
            })
            .unwrap_or_default();

        self.resume_modal = Some(ResumeModalState {
            filter,
            sessions,
            selected: 0,
            preview_messages,
        });
        self.dirty = true;
    }

    fn sync_resume_modal_preview(&mut self) {
        let Some(selected_id) = self
            .resume_modal
            .as_ref()
            .and_then(|m| m.sessions.get(m.selected))
            .map(|s| s.session_id.clone())
        else {
            if let Some(m) = self.resume_modal.as_mut() {
                m.preview_messages.clear();
            }
            return;
        };

        let msgs = self
            .memory
            .as_ref()
            .and_then(|mem| mem.load_session_by_id(&selected_id).ok().flatten())
            .map(|(_, msgs)| msgs)
            .unwrap_or_default();

        if let Some(m) = self.resume_modal.as_mut() {
            m.preview_messages = msgs;
        }
    }

    fn refresh_resume_modal_query(&mut self) {
        let Some(filter) = self.resume_modal.as_ref().map(|m| m.filter.clone()) else {
            return;
        };
        let sessions = self
            .memory
            .as_ref()
            .and_then(|mem| {
                if filter.trim().is_empty() {
                    mem.list_sessions(None, 30).ok()
                } else {
                    mem.search_sessions(&filter, 30).ok()
                }
            })
            .unwrap_or_default();

        if let Some(m) = self.resume_modal.as_mut() {
            m.sessions = sessions;
            m.selected = 0;
        }
        self.sync_resume_modal_preview();
    }

    fn handle_resume_modal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                self.resume_modal = None;
            }
            KeyCode::Char('c') | KeyCode::Char('C') if ctrl => {
                self.resume_modal = None;
            }
            KeyCode::Up => {
                if let Some(m) = self.resume_modal.as_mut()
                    && !m.sessions.is_empty()
                {
                    if m.selected == 0 {
                        m.selected = m.sessions.len() - 1;
                    } else {
                        m.selected -= 1;
                    }
                }
                self.sync_resume_modal_preview();
            }
            KeyCode::Down => {
                if let Some(m) = self.resume_modal.as_mut()
                    && !m.sessions.is_empty()
                {
                    m.selected = (m.selected + 1) % m.sessions.len();
                }
                self.sync_resume_modal_preview();
            }
            KeyCode::Enter => {
                let chosen = self
                    .resume_modal
                    .as_ref()
                    .and_then(|m| m.sessions.get(m.selected).cloned());
                self.resume_modal = None;
                if let Some(summary) = chosen {
                    self.restore_session_by_id(&summary.session_id);
                }
            }
            KeyCode::Backspace => {
                if let Some(m) = self.resume_modal.as_mut() {
                    m.filter.pop();
                }
                self.refresh_resume_modal_query();
            }
            KeyCode::Char(ch) if !ctrl => {
                if let Some(m) = self.resume_modal.as_mut() {
                    m.filter.push(ch);
                }
                self.refresh_resume_modal_query();
            }
            _ => {}
        }
    }

    fn restore_session_by_id(&mut self, session_id: &str) {
        let Some(mem) = self.memory.as_ref() else {
            self.push_notice(true, "Hafıza veritabanı kullanılamıyor.");
            return;
        };
        match mem.load_session_by_id(session_id) {
            Ok(Some((summary, msgs))) => {
                let count = msgs.len();
                self.session_id = summary.session_id.clone();
                if !summary.codename.is_empty() {
                    self.session_codename = summary.codename.clone();
                }
                if !summary.emoji.is_empty() {
                    self.session_emoji = summary.emoji.clone();
                }
                for m in &msgs {
                    match m.role {
                        crate::types::MessageRole::User => {
                            self.timeline.push(TimelineEntry::UserPrompt {
                                mode: OperatingMode::Agent,
                                role: self.active_role,
                                text: m.content.clone(),
                            });
                        }
                        crate::types::MessageRole::Assistant if !m.content.trim().is_empty() => {
                            self.timeline.push(TimelineEntry::AssistantTurn {
                                role: self.active_role,
                                model: self.config.frontier_model.clone(),
                                markdown: m.content.clone(),
                                usage: None,
                            });
                        }
                        _ => {}
                    }
                }
                self.chat_history = msgs;
                self.scroll_from_bottom = 0;
                self.push_notice(
                    false,
                    format!(
                        "♻ {} {} (`{}`) oturumu geri yüklendi ({count} mesaj).",
                        self.session_emoji, self.session_codename, self.session_id
                    ),
                );
            }
            Ok(None) => {
                self.push_notice(true, format!("`{session_id}` kimlikli oturum bulunamadı."))
            }
            Err(e) => self.push_notice(true, format!("Oturum yükleme hatası: {e}")),
        }
    }

    fn execute_slash_command(&mut self, raw: &str) {
        let mut parts = raw.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest = parts.next().unwrap_or("").trim();

        match cmd.as_str() {
            "/help" | "/yardim" => {
                let mut text = String::from(
                    "🐺 KORKUT TERMİNAL v2.0 — Komutlar ve 120 FPS Mekansal Kısayollar\n\
                     ──────────────────────────────────────────────────────────────────\n\
                     • Tab / Ctrl+T   : Mod değiştir (TERMİNAL $ -> AJAN ⚡ -> SWARM 🐝)\n\
                     • !komut         : AJAN/SWARM modundayken anında kabuk komutu çalıştır\n\
                     • !!komut        : Tam ekran etkileşimli TTY geçişi (vim, ssh, htop, less)\n\
                     • Alt+; / F5     : Mekansal şeritte canlı gömülü PTY terminali aç\n\
                     • Alt+H / Alt+L  : Yatay kayan sütunlar arasında odak değiştir (◀ / ▶)\n\
                     • Alt+J / Alt+K  : Çalışma alanları (1:Ana Üs / 2:Arka Plan) arası geç\n\
                     • Alt+1..4       : Odaklı sütun genişliğini %25 / %50 / %75 / %100 yap\n\
                     • Alt+W          : Odaklı yan PTY veya uzman ajan sütununu kapat\n\
                     • Alt+O / F3     : 2B Kuş Bakışı Mekansal Tuval (Overview) görünümü\n\
                     • Alt+I / F4     : Yüzen Zen bilgi kartları (Önbellek, Şema, Todo, Bg)\n\
                     • Alt+E          : Yuvarlatılmış diff raylarını genişlet / daralt\n\
                     • Alt+R          : İki sütunlu canlı önizlemeli `/resume` oturum seçici\n\
                     • Ctrl+F         : Son hatalı komutu veya odaklı PTY çıktısını AI ile çöz\n\
                     • Ctrl+A         : Aktif uzman ajan rolünü değiştir\n\
                     • Ctrl+B / F2    : Sağ Denetçi Panelini aç-kapat / sekmeler arası geç\n\
                     • Ctrl+R         : Kalıcı geçmişte (`~/.korkut/history.jsonl`) canlı arama\n\n\
                     Slash Komutları:\n",
                );
                for def in SLASH_COMMANDS {
                    text.push_str(&format!("  {:<36} — {}\n", def.usage, def.description));
                }
                self.push_notice(false, text.trim_end().to_string());
            }
            "/mode" => {
                if rest.is_empty() {
                    self.mode = self.mode.next();
                } else {
                    match rest.to_ascii_lowercase().as_str() {
                        "terminal" | "term" | "shell" | "$" => self.mode = OperatingMode::Terminal,
                        "agent" | "ajan" | "ai" => self.mode = OperatingMode::Agent,
                        "swarm" | "suru" | "sürü" => self.mode = OperatingMode::Swarm,
                        _ => {
                            self.push_notice(
                                true,
                                "Kullanım: `/mode terminal`, `/mode agent` veya `/mode swarm`",
                            );
                            return;
                        }
                    }
                }
                self.push_notice(false, format!("Aktif mod: {}", self.mode.label_tr()));
            }
            "/terminal" => {
                self.mode = OperatingMode::Terminal;
                self.push_notice(false, "Doğrudan TERMİNAL ($) kabuk moduna geçildi.");
            }
            "/agent" => {
                self.mode = OperatingMode::Agent;
                if !rest.is_empty() {
                    if let Some(role) = AgentRole::from_slug(rest) {
                        self.active_role = role;
                    } else {
                        self.push_notice(
                            true,
                            "Bilinmeyen rol. Seçenekler: `mimar`, `kod`, `guvenlik`, `arastirmaci`, `test`",
                        );
                        return;
                    }
                }
                self.push_notice(
                    false,
                    format!(
                        "AJAN (⚡) modu aktif — Uzman: {} (`{}`)",
                        self.active_role.title_tr(),
                        self.active_role.slug()
                    ),
                );
            }
            "/swarm" => {
                self.mode = OperatingMode::Swarm;
                if rest.is_empty() {
                    self.push_notice(
                        false,
                        "SÜRÜ / SWARM (🐝) modu aktif — Paralel hedefi yazıp Enter'a basın.",
                    );
                } else {
                    self.dispatch_swarm_goal(rest);
                }
            }
            "/role" => {
                if rest.is_empty() {
                    self.cycle_agent_role();
                } else if let Some(role) = AgentRole::from_slug(rest) {
                    self.active_role = role;
                } else {
                    self.push_notice(
                        true,
                        "Kullanım: `/role <architect|coder|sentinel|scout|verifier>` (veya `mimar|kod|guvenlik|arastirmaci|test`)",
                    );
                    return;
                }
                self.push_notice(
                    false,
                    format!(
                        "Aktif uzman ajan rolü: {} (`{}`)",
                        self.active_role.title_tr(),
                        self.active_role.slug()
                    ),
                );
            }
            "/provider" => {
                if rest.is_empty() {
                    self.push_notice(
                        false,
                        format!(
                            "Aktif sağlayıcı: `{}` | Frontier: `{}` | Fast: `{}`",
                            self.config.active_provider.as_str(),
                            self.config.frontier_model,
                            self.config.fast_model
                        ),
                    );
                    return;
                }
                let Some(provider) = ProviderKind::from_str_loose(rest) else {
                    self.push_notice(
                        true,
                        "Bilinmeyen sağlayıcı. Seçenekler: `openrouter`, `anthropic`, `openai`, `gemini`, `ollama`",
                    );
                    return;
                };
                self.config.active_provider = provider;
                let (def_frontier, def_fast) = default_models_for_provider(provider);
                self.config.frontier_model = def_frontier.to_string();
                self.config.fast_model = def_fast.to_string();
                let save_note = match self.config.save() {
                    Ok(()) => "config.toml kaydedildi",
                    Err(e) => {
                        self.push_notice(true, format!("Yapılandırma kaydedilemedi: {e}"));
                        return;
                    }
                };
                if provider == ProviderKind::Ollama {
                    self.spawn_ollama_startup();
                }
                self.push_notice(
                    false,
                    format!(
                        "Sağlayıcı `{}` olarak ayarlandı (Model: `{}` | {save_note}).",
                        provider.as_str(),
                        self.config.frontier_model
                    ),
                );
            }
            "/ollama" => {
                let mut oparts = rest.splitn(2, char::is_whitespace);
                let sub = oparts.next().unwrap_or("").trim().to_ascii_lowercase();
                let arg = oparts.next().unwrap_or("").trim().to_string();
                match sub.as_str() {
                    "" | "status" | "durum" => {
                        let cfg = self.config.clone();
                        let ui_tx = self.ui_tx.clone();
                        tokio::spawn(async move {
                            let rep = ollama_status_report(&cfg).await;
                            let _ = ui_tx.send(UiEvent::SystemNotice(rep));
                        });
                    }
                    "setup" | "kur" | "auto" => {
                        self.config.active_provider = ProviderKind::Ollama;
                        self.push_notice(
                            false,
                            "🦙 Yerel Ollama kurulumu, arka plan sunucusu ve donanıma en uygun model kontrolü başlatıldı...",
                        );
                        self.spawn_ollama_bootstrap(true, None);
                    }
                    "pull" | "indir" => {
                        if arg.is_empty() {
                            self.push_notice(true, "Kullanım: `/ollama pull <model_adı>`");
                        } else {
                            self.config.active_provider = ProviderKind::Ollama;
                            self.spawn_ollama_bootstrap(false, Some(arg));
                        }
                    }
                    _ => {
                        self.push_notice(
                            true,
                            "Kullanım: `/ollama [status|setup|pull <model>]`",
                        );
                    }
                }
            }
            "/key" => {
                let mut kparts = rest.splitn(2, char::is_whitespace);
                let prov_str = kparts.next().unwrap_or("").trim();
                let api_key = kparts.next().unwrap_or("").trim();
                if prov_str.is_empty() || api_key.is_empty() {
                    self.push_notice(
                        true,
                        "Kullanım: `/key <openrouter|anthropic|openai|gemini> <API_KEY>` (Anahtar maskelenerek 0600 izinle kaydedilir).",
                    );
                    return;
                }
                let Some(provider) = ProviderKind::from_str_loose(prov_str) else {
                    self.push_notice(
                        true,
                        "Geçersiz sağlayıcı. Seçenekler: `openrouter`, `anthropic`, `openai`, `gemini`",
                    );
                    return;
                };
                if provider == ProviderKind::Ollama {
                    self.push_notice(false, "Ollama yerel çalışır ve API anahtarı gerektirmez.");
                    return;
                }
                let masked_preview = mask_secret_value(api_key);
                self.config.set_api_key(provider, api_key.to_string());
                self.config.active_provider = provider;
                let (def_frontier, def_fast) = default_models_for_provider(provider);
                self.config.frontier_model = def_frontier.to_string();
                self.config.fast_model = def_fast.to_string();

                match self.config.save() {
                    Ok(()) => self.push_notice(
                        false,
                        format!(
                            "🔐 `{}` API anahtarı güvenli şekilde kaydedildi (`{masked_preview}`, `0600` izinli `{}`). Aktif sağlayıcı `{}` oldu!",
                            provider.as_str(),
                            KorkutConfig::config_path().display(),
                            provider.as_str()
                        ),
                    ),
                    Err(e) => self.push_notice(true, format!("API anahtarı kaydedilemedi: {e}")),
                }
            }
            "/model" => {
                if rest.is_empty() {
                    self.push_notice(
                        false,
                        format!(
                            "Modeller — Frontier: `{}` | Fast: `{}` | SmartRouter: `{}`",
                            self.config.frontier_model,
                            self.config.fast_model,
                            if self.config.smart_routing {
                                "açık"
                            } else {
                                "kapalı"
                            }
                        ),
                    );
                    return;
                }
                let mut mparts = rest.split_whitespace();
                if let Some(frontier) = mparts.next() {
                    self.config.frontier_model = frontier.to_string();
                }
                if let Some(fast) = mparts.next() {
                    self.config.fast_model = fast.to_string();
                }
                let _ = self.config.save();
                self.push_notice(
                    false,
                    format!(
                        "Model güncellendi — Frontier: `{}` | Fast: `{}`",
                        self.config.frontier_model, self.config.fast_model
                    ),
                );
            }
            "/router" => {
                match rest.to_ascii_lowercase().as_str() {
                    "" => self.config.smart_routing = !self.config.smart_routing,
                    "on" | "ac" | "aç" | "true" | "1" => self.config.smart_routing = true,
                    "off" | "kapat" | "false" | "0" => self.config.smart_routing = false,
                    _ => {
                        self.push_notice(true, "Kullanım: `/router [on|off]`");
                        return;
                    }
                }
                let _ = self.config.save();
                self.push_notice(
                    false,
                    format!(
                        "SmartRouter otomatik model seçimi: {}",
                        if self.config.smart_routing {
                            "AÇIK ⚡"
                        } else {
                            "KAPALI (yalnızca Frontier model)"
                        }
                    ),
                );
            }
            "/sandbox" => {
                if rest.is_empty() {
                    self.config.sandbox_policy = self.config.sandbox_policy.next();
                } else {
                    match rest.to_ascii_lowercase().as_str() {
                        "strict" | "kati" | "katı" => {
                            self.config.sandbox_policy = SandboxPolicy::StrictSeatbelt
                        }
                        "network" | "net" | "ag" | "ağ" => {
                            self.config.sandbox_policy = SandboxPolicy::WorkspaceNetwork
                        }
                        "host" | "open" | "acik" | "açık" | "trusted" => {
                            self.config.sandbox_policy = SandboxPolicy::TrustedHost
                        }
                        _ => {
                            self.push_notice(
                                true,
                                "Kullanım: `/sandbox [strict|network|host]`",
                            );
                            return;
                        }
                    }
                }
                let _ = self.config.save();
                self.push_notice(
                    false,
                    format!(
                        "Güvenlik politikası: {}",
                        self.config.sandbox_policy.badge_tr()
                    ),
                );
            }
            "/map" => {
                self.show_inspector = true;
                self.inspector_tab = InspectorTab::CodeMap;
                self.spawn_repo_map_refresh();
                self.push_notice(
                    false,
                    format!(
                        "🗺 `{}` için AST Kod Haritası yeniden taranıyor (Sağ Panel -> Kod Haritası).",
                        self.cwd.display()
                    ),
                );
            }
            "/memory" => {
                self.show_inspector = true;
                self.inspector_tab = InspectorTab::Memory;
                let Some(mem) = self.memory.as_ref() else {
                    self.push_notice(true, "Yerel hafıza veritabanı kullanılamıyor.");
                    return;
                };
                let results = if rest.is_empty() {
                    mem.recent(Some(&self.cwd), 12)
                } else {
                    mem.search(Some(&self.cwd), rest, 12)
                };
                match results {
                    Ok(entries) => {
                        if rest.is_empty() {
                            self.recent_memories = entries.clone();
                        }
                        if entries.is_empty() {
                            self.push_notice(
                                false,
                                "Eşleşen hafıza kaydı bulunamadı (`/remember <not>` ile yeni bilgi ekleyebilirsiniz).",
                            );
                        } else {
                            let mut out = format!("🧠 Yerel Hafıza ({} kayıt):\n", entries.len());
                            for e in entries.iter().take(8) {
                                out.push_str(&format!(
                                    "  • [{}] {}: {}\n",
                                    e.category, e.title, e.content
                                ));
                            }
                            self.push_notice(false, out.trim_end().to_string());
                        }
                    }
                    Err(e) => self.push_notice(true, format!("Hafıza sorgu hatası: {e}")),
                }
            }
            "/remember" => {
                if rest.is_empty() {
                    self.push_notice(true, "Kullanım: `/remember <kaydedilecek mimari/proje notu>`");
                    return;
                }
                let Some(mem) = self.memory.as_ref() else {
                    self.push_notice(true, "Yerel hafıza veritabanı açılamadı.");
                    return;
                };
                let title = truncate_chars(rest, 48);
                match mem.remember(&self.cwd, "not", &title, rest) {
                    Ok(_) => {
                        self.show_inspector = true;
                        self.inspector_tab = InspectorTab::Memory;
                        self.refresh_workspace_metadata();
                        self.push_notice(false, format!("🧠 Hafızaya kaydedildi: {title}"));
                    }
                    Err(e) => self.push_notice(true, format!("Hafıza kayıt hatası: {e}")),
                }
            }
            "/worktree" => {
                self.show_inspector = true;
                self.inspector_tab = InspectorTab::WorktreesSystem;
                let mgr = WorktreeManager::new(self.cwd.clone());
                if rest.eq_ignore_ascii_case("clean") {
                    let list = mgr.list_worktrees();
                    let mut removed = 0usize;
                    for wt in &list {
                        if mgr.remove_worktree(wt).is_ok() {
                            removed += 1;
                        }
                    }
                    self.worktrees = mgr.list_worktrees();
                    self.push_notice(
                        false,
                        format!("🧹 {removed} adet `.korkut-worktrees` çalışma alanı temizlendi."),
                    );
                } else {
                    let list = mgr.list_worktrees();
                    self.worktrees = list.clone();
                    if list.is_empty() {
                        self.push_notice(
                            false,
                            "Aktif izole Git worktree bulunmuyor (`/swarm <hedef>` paralel worktree oluşturur).",
                        );
                    } else {
                        let mut text = format!("🌿 Aktif Git Worktrees ({}):\n", list.len());
                        for wt in &list {
                            text.push_str(&format!(
                                "  • {} [{}] -> {} ({})\n",
                                wt.id,
                                wt.branch,
                                wt.path.display(),
                                wt.task_title
                            ));
                        }
                        self.push_notice(false, text.trim_end().to_string());
                    }
                }
            }
            "/diff" => {
                match capture_git_diff(&self.cwd) {
                    Ok(diff) if diff.trim().is_empty() => {
                        self.push_notice(false, "✓ Çalışma ağacında gösterilecek Git değişikliği yok.");
                    }
                    Ok(diff) => {
                        self.timeline.push(TimelineEntry::DiffCard {
                            title: format!("git diff ({})", shorten_path_for_header(&self.cwd)),
                            diff,
                        });
                    }
                    Err(e) => self.push_notice(true, format!("Git diff alınamadı: {e}")),
                }
            }
            "/fix" => {
                let extra = if rest.is_empty() { None } else { Some(rest) };
                self.trigger_error_doctor(extra);
            }
            "/self-build" | "/selfbuild" => {
                if self.self_build_busy {
                    self.push_notice(true, "Self-build zaten çalışıyor.");
                    return;
                }
                self.self_build_busy = true;
                self.timeline.push(TimelineEntry::SelfBuildCard {
                    lines: vec!["🐺 Korkut kendi kaynak kodunu derlemeye başlıyor...".to_string()],
                    ready_binary: None,
                    failed: false,
                });
                let ui_tx = self.ui_tx.clone();
                let internal_tx = self.internal_tx.clone();
                let join = tokio::spawn(async move {
                    let res = run_self_build_and_install(Some(ui_tx))
                        .await
                        .map_err(|e| format!("{e:#}"));
                    let _ = internal_tx.send(InternalEvent::SelfBuildDone { result: res });
                });
                self.active_abort = Some(join.abort_handle());
            }
            "/reload" => {
                if self.is_busy() {
                    self.push_notice(
                        true,
                        "Aktif bir görev çalışırken `/reload` yapılamaz; tamamlanmasını bekleyin.",
                    );
                    return;
                }
                let target = self
                    .ready_reload_binary
                    .clone()
                    .unwrap_or_else(preferred_reload_binary);
                self.pending_reload_binary = Some(target);
            }
            "/doctor" => {
                let report = self.build_doctor_report();
                self.spawn_ollama_probe();
                self.push_notice(false, report);
            }
            "/panel" => {
                if !self.show_inspector {
                    self.show_inspector = true;
                } else {
                    self.inspector_tab = self.inspector_tab.next();
                }
            }
            "/clear" => {
                self.timeline.clear();
                self.scroll_from_bottom = 0;
            }
            "/spawn" => {
                if rest.is_empty() || rest.eq_ignore_ascii_case("pty") {
                    self.spawn_pty_column(None);
                } else if let Some(role_part) = rest
                    .strip_prefix("agent")
                    .or_else(|| rest.strip_prefix("ajan"))
                {
                    let role = AgentRole::from_slug(role_part.trim()).unwrap_or(self.active_role);
                    self.spawn_agent_column(role);
                } else {
                    self.spawn_pty_column(Some(rest));
                }
            }
            "/overview" => {
                self.spatial.toggle_overview();
            }
            "/zen" => {
                self.show_zen_widgets = !self.show_zen_widgets;
            }
            "/expand" => {
                self.diffs_collapsed = !self.diffs_collapsed;
                self.push_notice(
                    false,
                    format!(
                        "Diff rayları: {}",
                        if self.diffs_collapsed {
                            "DARALTILMIŞ (`Alt+E` veya `/expand` ile genişlet)"
                        } else {
                            "GENİŞLETİLMİŞ (`Alt+E` veya `/expand` ile daralt)"
                        }
                    ),
                );
            }
            "/torus" => {
                self.show_idle_torus = !self.show_idle_torus;
                self.push_notice(
                    false,
                    format!(
                        "3B SDF Raymarched Torus bekleme animasyonu: {}",
                        if self.show_idle_torus {
                            "AÇIK"
                        } else {
                            "KAPALI"
                        }
                    ),
                );
            }
            "/bg" => {
                let mut bg_parts = rest.splitn(2, char::is_whitespace);
                let sub = bg_parts.next().unwrap_or("").trim().to_ascii_lowercase();
                let arg = bg_parts.next().unwrap_or("").trim();
                match sub.as_str() {
                    "" | "list" => {
                        let list = self.bg_tasks.list();
                        if list.is_empty() {
                            self.push_notice(
                                false,
                                "Aktif veya tamamlanmış arka plan görevi yok (`/bg spawn <komut>` ile başlatın).",
                            );
                        } else {
                            let mut out = format!("⚙ Arka Plan Görevleri ({}):\n", list.len());
                            for t in list {
                                let pct = t
                                    .progress_pct
                                    .map(|p| format!(" %{p}"))
                                    .unwrap_or_default();
                                out.push_str(&format!(
                                    "  • [{}] {:?}{} ({:.1}s) — {}\n",
                                    t.id,
                                    t.state,
                                    pct,
                                    t.elapsed_ms as f64 / 1000.0,
                                    t.title
                                ));
                            }
                            self.push_notice(false, out.trim_end().to_string());
                        }
                    }
                    "spawn" => {
                        if arg.is_empty() {
                            self.push_notice(true, "Kullanım: `/bg spawn <komut>`");
                        } else {
                            match self.bg_tasks.spawn_task(
                                truncate_chars(arg, 42),
                                arg.to_string(),
                                &self.cwd,
                                self.config.sandbox_policy,
                            ) {
                                Ok(id) => self.push_notice(
                                    false,
                                    format!("⚙ Arka plan görevi başlatıldı: `{id}` (`{arg}`)"),
                                ),
                                Err(e) => {
                                    self.push_notice(true, format!("Arka plan hatası: {e}"))
                                }
                            }
                        }
                    }
                    "kill" => match self.bg_tasks.kill(arg) {
                        Ok(true) => self.push_notice(
                            false,
                            format!("🛑 `{arg}` arka plan görevi sonlandırıldı."),
                        ),
                        Ok(false) => {
                            self.push_notice(false, format!("`{arg}` görevi zaten sonlanmış."))
                        }
                        Err(e) => self.push_notice(true, format!("{e}")),
                    },
                    "tail" => match self.bg_tasks.output_tail(arg, 20) {
                        Some(tail) if tail.is_empty() => {
                            self.push_notice(false, format!("`{arg}` için henüz çıktı yok."))
                        }
                        Some(tail) => {
                            self.push_notice(false, format!("📜 `{arg}` son çıktısı:\n{tail}"))
                        }
                        None => {
                            self.push_notice(true, format!("`{arg}` kimlikli görev bulunamadı."))
                        }
                    },
                    _ => {
                        self.push_notice(
                            true,
                            "Kullanım: `/bg [list|spawn <komut>|tail <id>|kill <id>]`",
                        );
                    }
                }
            }
            "/daemon" => {
                let sock = default_socket_path();
                let ui_tx = self.ui_tx.clone();
                tokio::spawn(async move {
                    let msg = match DaemonClient::ping_timeout(&sock, Duration::from_millis(250))
                        .await
                    {
                        Some(DaemonResponse::Pong {
                            server_codename,
                            server_emoji,
                            version,
                            uptime_secs,
                            active_sessions,
                        }) => format!(
                            "🟢 `korkutd` v{version} ÇALIŞIYOR — {server_emoji} {server_codename} | Soket: `{}` (0600) | Oturum: {active_sessions} | Süre: {uptime_secs}sn",
                            sock.display()
                        ),
                        _ => format!(
                            "⚪ `korkutd` arka plan sunucusu şu an kapalı (`{}`). Başlatmak için yeni pencerede `korkut serve` çalıştırabilirsiniz.",
                            sock.display()
                        ),
                    };
                    let _ = ui_tx.send(UiEvent::SystemNotice(msg));
                });
            }
            "/desktop" => match rest.to_ascii_lowercase().as_str() {
                "" | "status" | "durum" => {
                    self.push_notice(false, desktop_status_report());
                }
                "install" | "kur" => match install_desktop_apps(true) {
                    Ok(paths) => {
                        let joined = paths
                            .iter()
                            .map(|p| format!("  ✓ `{}`", p.display()))
                            .collect::<Vec<_>>()
                            .join("\n");
                        self.push_notice(
                            false,
                            format!("🖥 `Korkut Terminal.app` macOS paketleri kuruldu:\n{joined}"),
                        );
                    }
                    Err(e) => self.push_notice(true, format!("Masaüstü kurulum hatası: {e}")),
                },
                "launch" | "ac" => match launch_desktop_window(Some(&self.cwd)) {
                    Ok(()) => self.push_notice(
                        false,
                        "✓ Yeni macOS Korkut Terminal penceresi açıldı.",
                    ),
                    Err(e) => self.push_notice(true, format!("Pencere açılamadı: {e}")),
                },
                "dock" | "pin" | "sabitle" => match pin_to_macos_dock() {
                    Ok(true) => self.push_notice(
                        false,
                        "📌 `Korkut Terminal.app` Spotlight'a kaydedildi ve macOS Dock'a kalıcı olarak sabitlendi (\"Dock'ta Tut\").",
                    ),
                    Ok(false) => self.push_notice(
                        false,
                        "✓ `Korkut Terminal.app` zaten macOS Dock'ta sabitlenmiş durumda (Dock yenilendi).",
                    ),
                    Err(e) => self.push_notice(true, format!("Dock sabitleme hatası: {e}")),
                },
                _ => self.push_notice(true, "Kullanım: `/desktop [status|install|dock|launch]`"),
            },
            "/resume" => {
                if rest.eq_ignore_ascii_case("latest") || rest.eq_ignore_ascii_case("son") {
                    let Some(mem) = self.memory.as_ref() else {
                        self.push_notice(true, "Hafıza veritabanı kullanılamıyor.");
                        return;
                    };
                    match mem.load_latest_session(&self.cwd) {
                        Ok(Some((sess_id, _))) => self.restore_session_by_id(&sess_id),
                        Ok(None) => self.push_notice(
                            false,
                            "Bu proje dizini için kayıtlı geçmiş oturum bulunamadı.",
                        ),
                        Err(e) => self.push_notice(true, format!("Oturum yükleme hatası: {e}")),
                    }
                } else {
                    self.open_resume_modal(rest);
                }
            }
            "/quit" | "/exit" | "/q" => {
                self.save_current_session_meta(true);
                self.should_quit = true;
            }
            _ => {
                self.push_notice(
                    true,
                    format!(
                        "Bilinmeyen komut: `{cmd}`. Kullanılabilir komutlar için `/help` yazın."
                    ),
                );
            }
        }
    }

    fn build_doctor_report(&self) -> String {
        let cargo = crate::selfdev::locate_cargo_binary();
        let git_ok = WorktreeManager::new(self.cwd.clone()).is_git_repo();
        let source_repo = KorkutConfig::source_repo_path();

        let key_badge = |p: ProviderKind| -> &'static str {
            if self.config.api_key_for(p).is_some() {
                "✓ Tanımlı"
            } else {
                "— Yok"
            }
        };

        let ollama_summary = if self.ollama_models.is_empty() {
            format!("Taranıyor / erişilemedi ({})", self.config.ollama_base_url)
        } else {
            self.ollama_models.join(", ")
        };

        let gfx = detect_graphics_protocol();
        let sock = default_socket_path();

        format!(
            "🩺 KORKUT v2.0 SİSTEM, MEKANSAL MOTOR VE GÜVENLİK TANISI (`/doctor`)\n\
             ────────────────────────────────────────────────────────────────────\n\
             • Oturum Kimliği    : {} {} (`{}`)\n\
             • Çalışma Dizini    : {} {}\n\
             • Korkut Kaynak Repo: {} ({})\n\
             • macOS Seatbelt    : {} | Politika: {}\n\
             • APFS CoW Önbellek : ✓ clonefile(2) kopyasız Rust target/ ısındırma hazır\n\
             • Grafik Protokolü  : {:?} + Çift-Katmanlı LaTeX + Yerel Mermaid + 120 FPS Tuval\n\
             • Dinamik Şema Diyeti: {}/{} araç aktif (~{} tok / tam ~{} tok -> -%{:.0} tasarruf)\n\
             • korkutd Soketi    : {} (`korkut serve` / `/daemon`)\n\
             • Cargo Derleyici   : {}\n\
             • Git Deposu        : {}\n\
             • SQLite FTS5 Hafıza: {}\n\
             • Aktif Sağlayıcı   : {} (Frontier: `{}` | Fast: `{}`)\n\
             • API Anahtarları   : OpenRouter [{}] | Anthropic [{}] | OpenAI [{}] | Gemini [{}]\n\
             • Yerel Ollama      : {}",
            self.session_emoji,
            self.session_codename,
            self.session_id,
            self.cwd.display(),
            self.git_badge.as_deref().unwrap_or(""),
            source_repo.display(),
            if source_repo.join("Cargo.toml").is_file() {
                "✓ Hazır"
            } else {
                "✗ Bulunamadı"
            },
            if self.seatbelt_available {
                "✓ /usr/bin/sandbox-exec aktif"
            } else {
                "⚠ Bulunamadı"
            },
            self.config.sandbox_policy.badge_tr(),
            gfx,
            self.last_schema_diet.active_tool_count,
            self.last_schema_diet.full_catalog_count,
            self.last_schema_diet.active_schema_tokens,
            self.last_schema_diet.baseline_bloat_tokens,
            self.last_schema_diet.savings_pct,
            sock.display(),
            cargo.display(),
            if git_ok { "✓ Aktif" } else { "— Git deposu değil" },
            KorkutConfig::memory_db_path().display(),
            self.config.active_provider.as_str(),
            self.config.frontier_model,
            self.config.fast_model,
            key_badge(ProviderKind::OpenRouter),
            key_badge(ProviderKind::Anthropic),
            key_badge(ProviderKind::OpenAI),
            key_badge(ProviderKind::Gemini),
            ollama_summary
        )
    }
}

struct TerminalCleanupGuard;

impl Drop for TerminalCleanupGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let mut stdout = io::stdout();
        let _ = execute!(
            stdout,
            EndSynchronizedUpdate,
            LeaveAlternateScreen,
            DisableMouseCapture,
            cursor::Show
        );
    }
}

/// Launches Korkut Terminal's hybrid daily-shell + AI agent + multi-agent swarm TUI.
pub async fn run_interactive_tui(
    initial_cwd: PathBuf,
    config: KorkutConfig,
    resume_snapshot: bool,
) -> Result<()> {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(
            out,
            EndSynchronizedUpdate,
            LeaveAlternateScreen,
            DisableMouseCapture,
            cursor::Show
        );
        default_hook(info);
    }));

    enable_raw_mode().context("Terminal raw modu etkinleştirilemedi")?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture)
        .context("Alternatif ekran moduna geçilemedi")?;
    let _guard = TerminalCleanupGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).context("Ratatui terminali başlatılamadı")?;
    terminal.clear()?;

    let mut app = AppState::new(initial_cwd, config, resume_snapshot);
    let mut event_stream = EventStream::new();
    let mut last_tick = Instant::now();

    loop {
        if app.dirty {
            execute!(terminal.backend_mut(), BeginSynchronizedUpdate)?;
            let draw_res = terminal
                .draw(|frame| crate::tui::draw(frame, &mut app))
                .map(|_| ());
            let _ = execute!(terminal.backend_mut(), EndSynchronizedUpdate);
            draw_res?;
            app.dirty = false;
        }

        // Check if an interactive fullscreen TTY passthrough (`vim`, `ssh`, `htop`, `!!cmd`) was requested.
        if let Some(tty_cmd) = app.pending_tty_command.take() {
            run_fullscreen_tty_passthrough(&mut terminal, &mut app, &tty_cmd)?;
            event_stream = EventStream::new();
            last_tick = Instant::now();
            app.dirty = true;
            continue;
        }

        // Check if zero-drop `execvp` hot-reload (`/reload`) was requested.
        if let Some(reload_bin) = app.pending_reload_binary.take() {
            let snapshot = app.build_reload_snapshot();
            app.save_current_session_meta(true);

            // Cleanly restore normal terminal mode BEFORE `execvp` replaces the process image!
            let _ = disable_raw_mode();
            let _ = execute!(
                terminal.backend_mut(),
                EndSynchronizedUpdate,
                LeaveAlternateScreen,
                DisableMouseCapture,
                cursor::Show
            );
            let _ = terminal.show_cursor();

            if let Err(err) = exec_reload_with_snapshot(&reload_bin, &snapshot) {
                // If `execvp` failed (e.g. missing binary), seamlessly re-enter the TUI and report!
                let _ = execute!(
                    terminal.backend_mut(),
                    EnterAlternateScreen,
                    EnableMouseCapture
                );
                let _ = enable_raw_mode();
                let _ = terminal.clear();
                event_stream = EventStream::new();
                app.push_notice(true, format!("Sıcak yeniden yükleme başarısız: {err}"));
                continue;
            }
        }

        if app.should_quit {
            break;
        }

        let tick_rate = if app.is_busy() {
            ACTIVE_TICK_RATE
        } else {
            IDLE_TICK_RATE
        };
        let elapsed = last_tick.elapsed();
        let sleep_dur = tick_rate.saturating_sub(elapsed);

        tokio::select! {
            biased;

            Some(ui_ev) = app.ui_rx.recv() => {
                app.handle_ui_event(ui_ev);
                while let Ok(more) = app.ui_rx.try_recv() {
                    app.handle_ui_event(more);
                }
            }

            Some(int_ev) = app.internal_rx.recv() => {
                app.handle_internal_event(int_ev);
                while let Ok(more) = app.internal_rx.try_recv() {
                    app.handle_internal_event(more);
                }
            }

            maybe_ev = event_stream.next() => {
                if let Some(Ok(ev)) = maybe_ev {
                    match ev {
                        CrosstermEvent::Key(k) => app.handle_key_event(k),
                        CrosstermEvent::Mouse(m) => app.handle_mouse_event(m),
                        CrosstermEvent::Resize(_, _) => {
                            app.dirty = true;
                        }
                        _ => {}
                    }
                }
            }

            _ = tokio::time::sleep(sleep_dur) => {
                let dt = last_tick.elapsed();
                last_tick = Instant::now();
                app.on_tick(dt);
            }
        }

        if last_tick.elapsed() >= tick_rate {
            let dt = last_tick.elapsed();
            last_tick = Instant::now();
            app.on_tick(dt);
        }
    }

    Ok(())
}

fn run_fullscreen_tty_passthrough(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut AppState,
    cmd: &str,
) -> Result<()> {
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        EndSynchronizedUpdate,
        LeaveAlternateScreen,
        DisableMouseCapture,
        cursor::Show
    )?;

    let started = Instant::now();
    let mut child_cmd = std::process::Command::new("/bin/zsh");
    child_cmd
        .arg("-c")
        .arg(cmd)
        .current_dir(&app.cwd)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    if let Some(sh) = app.shell.as_ref() {
        child_cmd.envs(sh.env_overrides());
    }

    let status_res = child_cmd.status();
    let duration_ms = started.elapsed().as_millis() as u64;

    execute!(
        terminal.backend_mut(),
        EnterAlternateScreen,
        EnableMouseCapture
    )?;
    enable_raw_mode()?;
    terminal.clear()?;

    let exit_code = match status_res {
        Ok(st) => st.code().unwrap_or(-1),
        Err(e) => {
            app.push_notice(true, format!("Etkileşimli TTY başlatılamadı: {e}"));
            return Ok(());
        }
    };

    let summary_line = format!("[Etkileşimli tam ekran TTY oturumu tamamlandı — {duration_ms}ms]");
    app.timeline.push(TimelineEntry::ShellBlock {
        command: cmd.to_string(),
        cwd_display: shorten_path_for_header(&app.cwd),
        lines: vec![(false, summary_line)],
        running: false,
        exit_code: Some(exit_code),
        duration_ms: Some(duration_ms),
        sandboxed: false,
    });

    if exit_code != 0 {
        app.last_failed_shell = Some(ShellExecResult {
            command: cmd.to_string(),
            exit_code,
            stdout: String::new(),
            stderr: "Etkileşimli TTY komutu sıfır dışı kodla sonlandı.".to_string(),
            cwd_after: app.cwd.clone(),
            duration_ms,
            sandboxed: false,
        });
    }

    app.refresh_workspace_metadata();
    app.scroll_from_bottom = 0;
    Ok(())
}

/// Returns `true` when `input` is a Korkut `/slash` command rather than an absolute Unix path
/// like `/bin/ls` or `/opt/homebrew/bin/cargo`.
pub fn is_slash_command(input: &str) -> bool {
    let trimmed = input.trim_start();
    if !trimmed.starts_with('/') {
        return false;
    }
    let token = trimmed.split_whitespace().next().unwrap_or("");
    token.len() > 1 && !token[1..].contains('/')
}

/// Masks secret values inside `/key <provider> <secret>` so API keys never leak to the timeline or `~/.korkut/history.jsonl`.
pub fn mask_sensitive_command(input: &str) -> String {
    let trimmed = input.trim();
    let mut parts = trimmed.splitn(3, char::is_whitespace);
    let Some(first) = parts.next() else {
        return String::new();
    };
    if !first.eq_ignore_ascii_case("/key") {
        return trimmed.to_string();
    }
    let Some(provider) = parts.next() else {
        return first.to_string();
    };
    let Some(secret) = parts.next() else {
        return format!("{first} {provider}");
    };
    format!("{first} {provider} {}", mask_secret_value(secret.trim()))
}

pub fn mask_secret_value(secret: &str) -> String {
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        "********".to_string()
    } else {
        let prefix: String = chars[..4].iter().collect();
        let suffix: String = chars[chars.len() - 4..].iter().collect();
        format!("{prefix}***{suffix}")
    }
}

pub fn is_builtin_interactive_tui(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() || trimmed.contains('|') {
        return false;
    }
    let mut tokens = trimmed.split_whitespace();
    let Some(mut first) = tokens.next() else {
        return false;
    };
    if first == "sudo" || first == "env" {
        first = tokens.next().unwrap_or("");
    }
    let prog = Path::new(first)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(first);

    if matches!(
        prog,
        "vim" | "nvim" | "vi" | "nano" | "less" | "more" | "htop" | "btop" | "top" | "man"
            | "ssh" | "tmux" | "jcode" | "lazygit" | "tig"
    ) {
        return true;
    }

    if prog == "git" {
        if let Some(sub) = tokens.next() {
            if sub == "commit" {
                let rest: Vec<&str> = tokens.collect();
                let has_msg = rest
                    .iter()
                    .any(|t| *t == "-m" || t.starts_with("-m") || t.starts_with("--message"));
                return !has_msg;
            }
        }
    }

    false
}

fn default_models_for_provider(provider: ProviderKind) -> (&'static str, &'static str) {
    match provider {
        ProviderKind::OpenRouter => ("anthropic/claude-sonnet-4", "google/gemini-2.5-flash"),
        ProviderKind::Anthropic => ("claude-sonnet-4-20250514", "claude-3-5-haiku-latest"),
        ProviderKind::OpenAI => ("gpt-4.1", "gpt-4.1-mini"),
        ProviderKind::Gemini => ("gemini-2.5-pro", "gemini-2.5-flash"),
        ProviderKind::Ollama => {
            let opt = recommend_ollama_model(&HardwareSpec::detect()).model;
            (opt, opt)
        }
    }
}

fn shorten_path_for_header(path: &Path) -> String {
    let raw = path.display().to_string();
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() && raw.starts_with(&home) {
            let suffix = &raw[home.len()..];
            return if suffix.is_empty() {
                "~".to_string()
            } else {
                format!("~{suffix}")
            };
        }
    }
    let parts: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() > 3 {
        format!("…/{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        raw
    }
}

fn shell_git_fallback_update(app: &mut AppState) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["status", "--porcelain", "--branch"])
        .current_dir(&app.cwd)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let head_line = lines.next().unwrap_or("");
    let branch_part = head_line
        .strip_prefix("## ")
        .unwrap_or(head_line)
        .split("...")
        .next()
        .unwrap_or("HEAD")
        .trim();
    let dirty = lines.next().is_some();
    let badge = format!("⎇ {}{}", branch_part, if dirty { "*" } else { "" });
    app.git_badge = Some(badge.clone());
    Some(badge)
}

fn capture_git_diff(cwd: &Path) -> Result<String> {
    let out = std::process::Command::new("git")
        .args(["diff", "HEAD"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .or_else(|_| {
            std::process::Command::new("git")
                .arg("diff")
                .current_dir(cwd)
                .stdin(Stdio::null())
                .output()
        })
        .context("`git diff` çalıştırılamadı")?;
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

fn load_history_entries(path: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut entries: Vec<String> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val = if let Ok(parsed) = serde_json::from_str::<HistoryJsonLine>(trimmed) {
            parsed.entry
        } else {
            trimmed.to_string()
        };
        if !val.is_empty() && entries.last() != Some(&val) {
            entries.push(val);
        }
    }
    if entries.len() > MAX_HISTORY_ENTRIES {
        let drop_n = entries.len() - MAX_HISTORY_ENTRIES;
        entries.drain(..drop_n);
    }
    entries
}

fn append_history_entry(
    path: &Path,
    mode: OperatingMode,
    cwd: &Path,
    masked_entry: &str,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let rec = HistoryJsonLine {
        ts: chrono::Utc::now().to_rfc3339(),
        mode: format!("{mode:?}"),
        cwd: cwd.display().to_string(),
        entry: masked_entry.to_string(),
    };
    let mut line = serde_json::to_string(&rec)?;
    line.push('\n');

    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn find_history_match(
    history: &[String],
    query: &str,
    max_index_inclusive: Option<usize>,
) -> Option<usize> {
    if history.is_empty() {
        return None;
    }
    let start = max_index_inclusive
        .map(|i| i.min(history.len() - 1))
        .unwrap_or(history.len() - 1);
    let q_lower = query.to_ascii_lowercase();
    for idx in (0..=start).rev() {
        if q_lower.is_empty() || history[idx].to_ascii_lowercase().contains(&q_lower) {
            return Some(idx);
        }
    }
    None
}

fn complete_filesystem_token(cwd: &Path, input: &str) -> Vec<String> {
    let (prefix_cmd, token) = match input.rfind(char::is_whitespace) {
        Some(idx) => (&input[..=idx], &input[idx + 1..]),
        None => ("", input),
    };
    if token.is_empty() {
        return Vec::new();
    }

    let (dir_part, file_prefix) = match token.rfind('/') {
        Some(slash) => (&token[..=slash], &token[slash + 1..]),
        None => ("", token),
    };

    let search_dir = if dir_part.is_empty() {
        cwd.to_path_buf()
    } else if let Some(stripped) = dir_part.strip_prefix("~/") {
        std::env::var("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| cwd.to_path_buf())
            .join(stripped)
    } else {
        cwd.join(dir_part)
    };

    let Ok(entries) = fs::read_dir(search_dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(file_prefix) {
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let completed = format!(
                "{prefix_cmd}{dir_part}{name}{}",
                if is_dir { "/" } else { "" }
            );
            out.push(completed);
        }
    }
    out.sort();
    out
}

fn summarize_tool_content(content: &str, max_lines: usize, max_chars: usize) -> String {
    let mut lines: Vec<&str> = content.lines().take(max_lines).collect();
    let total_lines = content.lines().count();
    let mut joined = lines.drain(..).collect::<Vec<_>>().join("\n");
    if joined.chars().count() > max_chars {
        joined = truncate_chars(&joined, max_chars);
    } else if total_lines > max_lines {
        joined.push_str(&format!("\n… (+{} satır)", total_lines - max_lines));
    }
    joined
}

fn truncate_chars(s: &str, limit: usize) -> String {
    if s.chars().count() <= limit {
        return s.to_string();
    }
    let taken: String = s.chars().take(limit).collect();
    format!("{taken}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_slash_commands_from_unix_paths() {
        assert!(is_slash_command("/help"));
        assert!(is_slash_command("  /self-build"));
        assert!(is_slash_command("/key openrouter sk-123"));
        assert!(!is_slash_command("/bin/ls -la"));
        assert!(!is_slash_command("/opt/homebrew/bin/cargo test"));
        assert!(!is_slash_command("cargo build"));
    }

    #[test]
    fn masks_api_keys_in_key_command() {
        let masked = mask_sensitive_command("/key openrouter sk-or-v1-abcdef1234567890");
        assert_eq!(masked, "/key openrouter sk-o***7890");
        assert!(!masked.contains("abcdef123456"));

        let short_masked = mask_sensitive_command("/key openai short");
        assert_eq!(short_masked, "/key openai ********");

        let normal = mask_sensitive_command("git status -sb");
        assert_eq!(normal, "git status -sb");
    }

    #[test]
    fn detects_interactive_fullscreen_tui_commands() {
        assert!(is_builtin_interactive_tui("vim src/main.rs"));
        assert!(is_builtin_interactive_tui("nvim ."));
        assert!(is_builtin_interactive_tui("htop"));
        assert!(is_builtin_interactive_tui("ssh prod-server"));
        assert!(is_builtin_interactive_tui("git commit"));
        assert!(!is_builtin_interactive_tui("git commit -m 'feat: init'"));
        assert!(!is_builtin_interactive_tui("cat Cargo.toml | less"));
        assert!(!is_builtin_interactive_tui("cargo test --quiet"));
    }

    #[test]
    fn reverse_history_search_finds_latest_substring_and_cycles() {
        let hist = vec![
            "cargo check".to_string(),
            "git status".to_string(),
            "cargo test --release".to_string(),
        ];
        let first = find_history_match(&hist, "cargo", None);
        assert_eq!(first, Some(2));

        let older = find_history_match(&hist, "cargo", Some(1));
        assert_eq!(older, Some(0));
    }

    #[test]
    fn history_file_round_trip_persists_jsonl_with_0600() {
        let tmp = std::env::temp_dir().join(format!("korkut-hist-test-{}.jsonl", Uuid::new_v4()));
        append_history_entry(
            &tmp,
            OperatingMode::Terminal,
            Path::new("/tmp"),
            "cargo test",
        )
        .unwrap();
        append_history_entry(
            &tmp,
            OperatingMode::Agent,
            Path::new("/tmp"),
            "/key openrouter sk-o***9999",
        )
        .unwrap();

        let loaded = load_history_entries(&tmp);
        assert_eq!(loaded, vec!["cargo test", "/key openrouter sk-o***9999"]);
        let _ = fs::remove_file(&tmp);
    }
}
