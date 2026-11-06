use crate::config::KorkutConfig;
use crate::types::{AgentRole, ProviderKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskComplexity {
    Fast,
    Frontier,
}

const FRONTIER_KEYWORDS: &[&str] = &[
    // Architecture & multi-file design (EN + TR)
    "architecture",
    "architectural",
    "mimari",
    "mimar",
    "system design",
    "redesign",
    "yeniden tasarla",
    "multi-file",
    "multifile",
    "çoklu dosya",
    // Refactoring & migrations
    "refactor",
    "refaktör",
    "migration",
    "migrate",
    // Swarm, concurrency & distributed systems
    "swarm",
    "sürü",
    "concurrency",
    "concurrent",
    "deadlock",
    "race condition",
    "thread-safe",
    "worktree",
    "async",
    "tokio",
    // Security auditing & sandboxing
    "security audit",
    "güvenlik denetim",
    "güvenlik açığı",
    "vulnerability",
    "zafiyet",
    "injection",
    "exploit",
    "seatbelt",
    "sandbox",
    "privilege escalation",
    // Deep root-cause debugging
    "root-cause",
    "root cause",
    "kök neden",
    "memory leak",
    "segfault",
    "regression",
    "panic",
];

const FAST_EXPLORATION_KEYWORDS: &[&str] = &[
    "explain",
    "açıkla",
    "nedir",
    "what is",
    "where is",
    "nerede",
    "hangi dosyada",
    "list ",
    "listele",
    "summarize",
    "özetle",
    "format",
    "formatla",
    "typo",
    "rename",
    "yeniden adlandır",
    "docstring",
    "comment",
    "yorum satırı",
    "translate",
    "çevir",
    "version",
    "help",
];

pub struct SmartRouter;

impl SmartRouter {
    pub fn classify_prompt(prompt: &str, role: AgentRole) -> TaskComplexity {
        // Architect and Sentinel always use Frontier reasoning
        if matches!(role, AgentRole::Architect | AgentRole::Sentinel) {
            return TaskComplexity::Frontier;
        }

        let trimmed = prompt.trim();
        let char_len = trimmed.chars().count();
        let line_count = trimmed.lines().count();
        let lower = trimmed.to_lowercase();

        // Long specifications, stack traces, or multi-block inputs require Frontier
        if char_len > 550 || line_count > 16 {
            return TaskComplexity::Frontier;
        }

        // Explicit complex / architectural / security / concurrency keywords -> Frontier
        if FRONTIER_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
            return TaskComplexity::Frontier;
        }

        // Scout defaults to Fast for codebase mapping & exploration
        if role == AgentRole::Scout {
            return TaskComplexity::Fast;
        }

        // Short exploration, explanation, formatting, or quick lookup queries -> Fast
        if char_len <= 260 && FAST_EXPLORATION_KEYWORDS.iter().any(|kw| lower.contains(kw)) {
            return TaskComplexity::Fast;
        }

        // Very short conversational pings without code-mutation verbs -> Fast
        if char_len <= 60
            && !lower.contains("implement")
            && !lower.contains("fix")
            && !lower.contains("düzelt")
            && !lower.contains("yaz")
            && !lower.contains("ekle")
            && !lower.contains("build")
            && !lower.contains("test")
        {
            return TaskComplexity::Fast;
        }

        TaskComplexity::Frontier
    }

    pub fn select_model(config: &KorkutConfig, prompt: &str, role: AgentRole) -> String {
        if !config.smart_routing {
            return config.frontier_model.clone();
        }

        match Self::classify_prompt(prompt, role) {
            TaskComplexity::Frontier => config.frontier_model.clone(),
            TaskComplexity::Fast => {
                if config.fast_model.trim().is_empty() {
                    config.frontier_model.clone()
                } else {
                    config.fast_model.clone()
                }
            }
        }
    }

    /// Estimates USD cost from input/output token counts using realistic per-1M-token rates.
    /// Local Apple Silicon Ollama inference is always `$0.00`.
    pub fn estimate_cost_usd(
        provider: ProviderKind,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> f64 {
        if provider == ProviderKind::Ollama || (input_tokens == 0 && output_tokens == 0) {
            return 0.0;
        }

        let (in_per_million, out_per_million) = rates_per_million_tokens(provider, model);
        let in_cost = (input_tokens as f64 / 1_000_000.0) * in_per_million;
        let out_cost = (output_tokens as f64 / 1_000_000.0) * out_per_million;
        in_cost + out_cost
    }
}

fn rates_per_million_tokens(provider: ProviderKind, model: &str) -> (f64, f64) {
    let m = model.trim().to_ascii_lowercase();

    // Anthropic Claude family (direct or via OpenRouter)
    if m.contains("opus") {
        return (15.0, 75.0);
    }
    if m.contains("sonnet") {
        return (3.0, 15.0);
    }
    if m.contains("haiku") {
        return (0.80, 4.0);
    }

    // Google Gemini family (direct or via OpenRouter)
    if m.contains("flash-lite") {
        return (0.10, 0.40);
    }
    if m.contains("flash") {
        return (0.15, 0.60);
    }
    if m.contains("gemini") && m.contains("pro") {
        return (1.25, 10.0);
    }

    // OpenAI GPT / o-series family (direct or via OpenRouter)
    if m.contains("nano") || m.contains("gpt-4o-mini") {
        return (0.15, 0.60);
    }
    if m.contains("mini") {
        return (0.40, 1.60);
    }
    if m.contains("gpt-4.1") || m.contains("gpt-4o") || m.contains("gpt-5") {
        return (2.0, 8.0);
    }
    if m.contains("/o1") || m.starts_with("o1") || m.contains("/o3") || m.starts_with("o3") {
        return (10.0, 40.0);
    }

    // Open-weights / OpenRouter popular coding models
    if m.contains("deepseek-r1") || m.contains("reasoner") {
        return (0.55, 2.19);
    }
    if m.contains("deepseek") {
        return (0.27, 1.10);
    }
    if m.contains("qwen") || m.contains("llama") || m.contains("mistral") || m.contains("codestral")
    {
        return (0.20, 0.60);
    }

    // Provider-level fallback defaults
    match provider {
        ProviderKind::Ollama => (0.0, 0.0),
        ProviderKind::Anthropic => (3.0, 15.0),
        ProviderKind::OpenAI => (2.0, 8.0),
        ProviderKind::Gemini => (1.25, 5.0),
        ProviderKind::OpenRouter => (1.0, 4.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OperatingMode, SandboxPolicy};

    fn sample_config(smart_routing: bool) -> KorkutConfig {
        KorkutConfig {
            active_provider: ProviderKind::OpenRouter,
            frontier_model: "anthropic/claude-sonnet-4".to_string(),
            fast_model: "google/gemini-2.5-flash".to_string(),
            smart_routing,
            default_mode: OperatingMode::Agent,
            sandbox_policy: SandboxPolicy::WorkspaceNetwork,
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            openai_base_url: "https://api.openai.com/v1".to_string(),
            openrouter_api_key: Some("test-key".to_string()),
            anthropic_api_key: None,
            openai_api_key: None,
            gemini_api_key: None,
        }
    }

    #[test]
    fn classifies_roles_and_prompts_accurately() {
        assert_eq!(
            SmartRouter::classify_prompt("merhaba", AgentRole::Architect),
            TaskComplexity::Frontier
        );
        assert_eq!(
            SmartRouter::classify_prompt("check file", AgentRole::Sentinel),
            TaskComplexity::Frontier
        );
        assert_eq!(
            SmartRouter::classify_prompt("src/ altındaki struct'ları listele", AgentRole::Scout),
            TaskComplexity::Fast
        );
        assert_eq!(
            SmartRouter::classify_prompt(
                "Explain what OperatingMode::next does",
                AgentRole::Coder
            ),
            TaskComplexity::Fast
        );
        assert_eq!(
            SmartRouter::classify_prompt(
                "Refactor the multi-file concurrency architecture to eliminate deadlock root-cause",
                AgentRole::Coder
            ),
            TaskComplexity::Frontier
        );
        let long_prompt = "a".repeat(700);
        assert_eq!(
            SmartRouter::classify_prompt(&long_prompt, AgentRole::Scout),
            TaskComplexity::Frontier
        );
    }

    #[test]
    fn selects_fast_or_frontier_respecting_smart_routing_toggle() {
        let cfg_on = sample_config(true);
        assert_eq!(
            SmartRouter::select_model(&cfg_on, "Where is main defined?", AgentRole::Scout),
            "google/gemini-2.5-flash"
        );
        assert_eq!(
            SmartRouter::select_model(
                &cfg_on,
                "Perform a security audit on sandbox-exec",
                AgentRole::Coder
            ),
            "anthropic/claude-sonnet-4"
        );

        let cfg_off = sample_config(false);
        assert_eq!(
            SmartRouter::select_model(&cfg_off, "Where is main defined?", AgentRole::Scout),
            "anthropic/claude-sonnet-4"
        );
    }

    #[test]
    fn estimates_realistic_costs_and_zero_for_ollama() {
        assert_eq!(
            SmartRouter::estimate_cost_usd(
                ProviderKind::Ollama,
                "qwen2.5-coder:14b",
                500_000,
                100_000
            ),
            0.0
        );

        // Claude Sonnet: $3/1M in, $15/1M out -> 1M in + 1M out = $18.0
        let sonnet_cost = SmartRouter::estimate_cost_usd(
            ProviderKind::Anthropic,
            "claude-sonnet-4-20250514",
            1_000_000,
            1_000_000,
        );
        assert!((sonnet_cost - 18.0).abs() < 1e-6);

        // Gemini Flash: $0.15/1M in, $0.60/1M out -> 1M in + 1M out = $0.75
        let flash_cost = SmartRouter::estimate_cost_usd(
            ProviderKind::Gemini,
            "gemini-2.5-flash",
            1_000_000,
            1_000_000,
        );
        assert!((flash_cost - 0.75).abs() < 1e-6);

        // DeepSeek V3 on OpenRouter: $0.27/1M in, $1.10/1M out
        let ds_cost = SmartRouter::estimate_cost_usd(
            ProviderKind::OpenRouter,
            "deepseek/deepseek-chat",
            1_000_000,
            1_000_000,
        );
        assert!((ds_cost - 1.37).abs() < 1e-6);
    }
}
