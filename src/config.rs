use crate::types::{OperatingMode, ProviderKind, SandboxPolicy};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Compile-time path to Korkut Terminal's own repository for `/self-build` from anywhere!
pub const KORKUT_SOURCE_DIR: &str = env!("CARGO_MANIFEST_DIR");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KorkutConfig {
    pub active_provider: ProviderKind,
    pub frontier_model: String,
    pub fast_model: String,
    pub smart_routing: bool,
    pub default_mode: OperatingMode,
    pub sandbox_policy: SandboxPolicy,
    pub ollama_base_url: String,
    pub openai_base_url: String,
    pub openrouter_api_key: Option<String>,
    pub anthropic_api_key: Option<String>,
    pub openai_api_key: Option<String>,
    pub gemini_api_key: Option<String>,
}

impl Default for KorkutConfig {
    fn default() -> Self {
        let openrouter_key = std::env::var("OPENROUTER_API_KEY").ok().filter(|s| !s.is_empty());
        let anthropic_key = std::env::var("ANTHROPIC_API_KEY").ok().filter(|s| !s.is_empty());
        let openai_key = std::env::var("OPENAI_API_KEY").ok().filter(|s| !s.is_empty());
        let gemini_key = std::env::var("GEMINI_API_KEY").ok().filter(|s| !s.is_empty());

        let (active_provider, frontier_model, fast_model) = if openrouter_key.is_some() {
            (
                ProviderKind::OpenRouter,
                "anthropic/claude-sonnet-4".to_string(),
                "google/gemini-2.5-flash".to_string(),
            )
        } else if anthropic_key.is_some() {
            (
                ProviderKind::Anthropic,
                "claude-sonnet-4-20250514".to_string(),
                "claude-3-5-haiku-latest".to_string(),
            )
        } else if gemini_key.is_some() {
            (
                ProviderKind::Gemini,
                "gemini-2.5-pro".to_string(),
                "gemini-2.5-flash".to_string(),
            )
        } else if openai_key.is_some() {
            (
                ProviderKind::OpenAI,
                "gpt-4.1".to_string(),
                "gpt-4.1-mini".to_string(),
            )
        } else {
            let opt = crate::ollama_setup::recommend_ollama_model(
                &crate::ollama_setup::HardwareSpec::detect(),
            )
            .model
            .to_string();
            (ProviderKind::Ollama, opt.clone(), opt)
        };

        Self {
            active_provider,
            frontier_model,
            fast_model,
            smart_routing: true,
            default_mode: OperatingMode::Terminal,
            sandbox_policy: SandboxPolicy::WorkspaceNetwork,
            ollama_base_url: std::env::var("OLLAMA_HOST")
                .unwrap_or_else(|_| "http://127.0.0.1:11434".to_string()),
            openai_base_url: std::env::var("OPENAI_BASE_URL")
                .unwrap_or_else(|_| "https://api.openai.com/v1".to_string()),
            openrouter_api_key: openrouter_key,
            anthropic_api_key: anthropic_key,
            openai_api_key: openai_key,
            gemini_api_key: gemini_key,
        }
    }
}

impl KorkutConfig {
    pub fn korkut_home() -> PathBuf {
        if let Ok(custom) = std::env::var("KORKUT_HOME") {
            if !custom.trim().is_empty() {
                return PathBuf::from(custom);
            }
        }
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(".korkut")
    }

    pub fn ensure_home_dir() -> Result<PathBuf> {
        let dir = Self::korkut_home();
        if !dir.exists() {
            fs::create_dir_all(&dir)
                .with_context(|| format!("Failed to create {}", dir.display()))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
            }
        }
        Ok(dir)
    }

    pub fn config_path() -> PathBuf {
        Self::korkut_home().join("config.toml")
    }

    pub fn memory_db_path() -> PathBuf {
        Self::korkut_home().join("memory.db")
    }

    pub fn history_path() -> PathBuf {
        Self::korkut_home().join("history.jsonl")
    }

    pub fn reload_snapshot_path() -> PathBuf {
        Self::korkut_home().join("reload_snapshot.json")
    }

    pub fn source_repo_path() -> PathBuf {
        PathBuf::from(KORKUT_SOURCE_DIR)
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let mut cfg = if let Ok(raw) = fs::read_to_string(&path) {
            toml::from_str::<KorkutConfig>(&raw).unwrap_or_default()
        } else {
            Self::default()
        };
        // Environment variables override empty stored keys without overwriting explicit config.
        if cfg.openrouter_api_key.is_none() {
            cfg.openrouter_api_key = std::env::var("OPENROUTER_API_KEY").ok().filter(|s| !s.is_empty());
        }
        if cfg.anthropic_api_key.is_none() {
            cfg.anthropic_api_key = std::env::var("ANTHROPIC_API_KEY").ok().filter(|s| !s.is_empty());
        }
        if cfg.openai_api_key.is_none() {
            cfg.openai_api_key = std::env::var("OPENAI_API_KEY").ok().filter(|s| !s.is_empty());
        }
        if cfg.gemini_api_key.is_none() {
            cfg.gemini_api_key = std::env::var("GEMINI_API_KEY").ok().filter(|s| !s.is_empty());
        }
        cfg
    }

    pub fn save(&self) -> Result<()> {
        let dir = Self::ensure_home_dir()?;
        let path = dir.join("config.toml");
        let serialized = toml::to_string_pretty(self).context("Failed to serialize config")?;
        fs::write(&path, serialized)
            .with_context(|| format!("Failed to write {}", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn api_key_for(&self, provider: ProviderKind) -> Option<String> {
        match provider {
            ProviderKind::OpenRouter => self.openrouter_api_key.clone(),
            ProviderKind::Anthropic => self.anthropic_api_key.clone(),
            ProviderKind::OpenAI => self.openai_api_key.clone(),
            ProviderKind::Gemini => self.gemini_api_key.clone(),
            ProviderKind::Ollama => None,
        }
    }

    pub fn set_api_key(&mut self, provider: ProviderKind, key: String) {
        let trimmed = Some(key.trim().to_string()).filter(|s| !s.is_empty());
        match provider {
            ProviderKind::OpenRouter => self.openrouter_api_key = trimmed,
            ProviderKind::Anthropic => self.anthropic_api_key = trimmed,
            ProviderKind::OpenAI => self.openai_api_key = trimmed,
            ProviderKind::Gemini => self.gemini_api_key = trimmed,
            ProviderKind::Ollama => {}
        }
    }

    pub fn has_configured_credentials(&self, provider: ProviderKind) -> bool {
        match provider {
            ProviderKind::Ollama => true,
            other => self.api_key_for(other).is_some(),
        }
    }

    pub fn is_inside_source_repo(cwd: &Path) -> bool {
        let src = Self::source_repo_path();
        cwd.starts_with(&src)
    }
}
