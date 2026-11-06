use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use tokio::sync::oneshot;

/// Primary interactive operating mode of Korkut Terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperatingMode {
    /// Daily-driver interactive shell: Enter executes commands directly with stateful `cwd` & `env`.
    Terminal,
    /// Single-agent coding assistant with ReAct tool execution & Seatbelt sandboxing.
    Agent,
    /// Multi-agent coordinator spawning isolated Git worktree workers in parallel.
    Swarm,
}

impl OperatingMode {
    pub fn next(self) -> Self {
        match self {
            Self::Terminal => Self::Agent,
            Self::Agent => Self::Swarm,
            Self::Swarm => Self::Terminal,
        }
    }

    pub fn label_tr(self) -> &'static str {
        match self {
            Self::Terminal => "TERMİNAL ($)",
            Self::Agent => "AJAN (⚡)",
            Self::Swarm => "SÜRÜ / SWARM (🐝)",
        }
    }
}

/// Kernel sandboxing enforcement level for child shell/tool processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxPolicy {
    /// macOS `sandbox-exec` Seatbelt: writes strictly limited to workspace + `/tmp`, secrets blocked, offline network for shell unless permitted.
    StrictSeatbelt,
    /// macOS `sandbox-exec` Seatbelt allowing network access (for `cargo`, `npm`, `git`), writes strictly limited to workspace + `/tmp`, secrets blocked.
    WorkspaceNetwork,
    /// Unconfined host execution (requires explicit user opt-in; secrets still scrubbed by default).
    TrustedHost,
}

impl SandboxPolicy {
    pub fn next(self) -> Self {
        match self {
            Self::StrictSeatbelt => Self::WorkspaceNetwork,
            Self::WorkspaceNetwork => Self::TrustedHost,
            Self::TrustedHost => Self::StrictSeatbelt,
        }
    }

    pub fn badge_tr(self) -> &'static str {
        match self {
            Self::StrictSeatbelt => "🛡 SEATBELT KATI",
            Self::WorkspaceNetwork => "🛡 SEATBELT + AĞ",
            Self::TrustedHost => "⚠ AÇIK (HOST)",
        }
    }
}

/// Risk classification evaluated deterministically in Rust (NEVER self-approved by an LLM).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RiskLevel {
    SafeRead,
    WorkspaceWrite,
    NeedsApproval { reason: String },
    Blocked { reason: String },
}

/// User response from the TUI human security gate modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalDecision {
    ApproveOnce,
    ApproveSessionPrefix,
    Deny,
}

/// Built-in specialist agent roles inside Korkut Terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentRole {
    Architect,
    Coder,
    Sentinel,
    Scout,
    Verifier,
}

impl AgentRole {
    pub fn all() -> &'static [AgentRole] {
        &[
            Self::Architect,
            Self::Coder,
            Self::Sentinel,
            Self::Scout,
            Self::Verifier,
        ]
    }

    pub fn title_tr(self) -> &'static str {
        match self {
            Self::Architect => "Baş Mimar",
            Self::Coder => "Kodlayıcı",
            Self::Sentinel => "Güvenlik Denetçisi",
            Self::Scout => "Kod Araştırmacısı",
            Self::Verifier => "Test ve Doğrulama Uzmanı",
        }
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Architect => "architect",
            Self::Coder => "coder",
            Self::Sentinel => "sentinel",
            Self::Scout => "scout",
            Self::Verifier => "verifier",
        }
    }

    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "architect" | "mimar" => Some(Self::Architect),
            "coder" | "kod" | "kodlayici" => Some(Self::Coder),
            "sentinel" | "guvenlik" | "security" => Some(Self::Sentinel),
            "scout" | "arastirmaci" | "research" => Some(Self::Scout),
            "verifier" | "test" => Some(Self::Verifier),
            _ => None,
        }
    }
}

/// Supported zero-telemetry LLM backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    OpenRouter,
    Anthropic,
    OpenAI,
    Gemini,
    Ollama,
}

impl ProviderKind {
    pub fn all() -> &'static [ProviderKind] {
        &[
            Self::OpenRouter,
            Self::Anthropic,
            Self::OpenAI,
            Self::Gemini,
            Self::Ollama,
        ]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
            Self::Anthropic => "anthropic",
            Self::OpenAI => "openai",
            Self::Gemini => "gemini",
            Self::Ollama => "ollama",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "openrouter" | "or" => Some(Self::OpenRouter),
            "anthropic" | "claude" => Some(Self::Anthropic),
            "openai" | "gpt" => Some(Self::OpenAI),
            "gemini" | "google" => Some(Self::Gemini),
            "ollama" | "local" | "yerel" => Some(Self::Ollama),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MessageRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolResult {
    pub tool_call_id: String,
    pub name: String,
    pub content: String,
    pub is_error: bool,
    pub diff_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: MessageRole,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCall>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub timestamp_utc: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
        }
    }

    pub fn assistant(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
        }
    }

    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            timestamp_utc: chrono::Utc::now().to_rfc3339(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellExecResult {
    pub command: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub cwd_after: PathBuf,
    pub duration_ms: u64,
    pub sandboxed: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub id: String,
    pub branch: String,
    pub path: PathBuf,
    pub task_title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwarmWorkerState {
    Queued,
    Running,
    Verifying,
    Merged,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmWorkerStatus {
    pub worker_id: String,
    pub role: AgentRole,
    pub task_title: String,
    pub worktree_path: Option<PathBuf>,
    pub state: SwarmWorkerState,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmTaskSpec {
    pub id: String,
    pub role: AgentRole,
    pub title: String,
    pub instructions: String,
    pub mutates_files: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmTaskOutcome {
    pub task_id: String,
    pub role: AgentRole,
    pub title: String,
    pub summary: String,
    pub diff: Option<String>,
    pub merged: bool,
    pub succeeded: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: i64,
    pub project_path: String,
    pub category: String,
    pub title: String,
    pub content: String,
    pub created_at: String,
}

/// Request sent to the TUI when a tool/command requires explicit human approval.
pub struct ApprovalRequest {
    pub command_or_action: String,
    pub reason: String,
    pub respond_to: oneshot::Sender<ApprovalDecision>,
}

/// Real-time asynchronous events flowing from Shell, LLM Streams, Tools, Swarm, and Self-Dev into the TUI.
pub enum UiEvent {
    StreamDelta(String),
    StreamReasoning(String),
    StreamDone {
        full_text: String,
        usage: TokenUsage,
        model_used: String,
    },
    StreamError(String),
    ShellLine {
        is_stderr: bool,
        line: String,
    },
    ShellFinished(ShellExecResult),
    ToolStarted {
        agent: AgentRole,
        tool_name: String,
        summary: String,
    },
    ToolFinished {
        agent: AgentRole,
        result: ToolResult,
    },
    ApprovalNeeded(ApprovalRequest),
    SwarmStatusUpdate(Vec<SwarmWorkerStatus>),
    SwarmCompleted {
        summary: String,
        outcomes: Vec<SwarmTaskOutcome>,
    },
    SystemNotice(String),
    SchemaDietUpdated(crate::schema_diet::SchemaDietStats),
    SelfBuildOutput(String),
    SelfBuildReadyToReload {
        binary_path: PathBuf,
    },
}
