//! Korkut v2.0 Frontier Intelligence Gates (Hill-Climbability, Confidence Stepping, Auto-Poke, Cache TTL, Quota Router).

use crate::config::KorkutConfig;
use crate::types::ProviderKind;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

// ============================================================================
// 1. Hill-Climbability Gate
// ============================================================================

/// Deterministic assessment of whether a user prompt supports autonomous iterative hill-climbing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HillClimbAssessment {
    pub score: u8,
    pub has_quantifiable_target: bool,
    pub has_verification_cmd: bool,
    pub has_bounded_scope: bool,
    pub summary_tr: String,
    pub refinement_prompts_tr: Vec<String>,
}

/// Evaluates `prompt` on `[0..=100]` based on concrete file/symbol scope, quantifiable engineering
/// targets, verification commands, and absence of vague open-ended phrasing.
pub fn assess_hill_climbability(prompt: &str) -> HillClimbAssessment {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return HillClimbAssessment {
            score: 0,
            has_quantifiable_target: false,
            has_verification_cmd: false,
            has_bounded_scope: false,
            summary_tr: "⚠ Belirsiz Hedef (0/100): Görev metni boş.".to_string(),
            refinement_prompts_tr: vec![
                "Hangi dosya, modül veya semboller (`src/...`) üzerinde çalışılmalı?".to_string(),
                "Başarıyı ölçen somut hedef/kısıt nedir (ör. beklenen çıktı, < X ms, 0 uyarı)?"
                    .to_string(),
                "Değişikliği doğrulamak için hangi test/derleme komutu çalıştırılmalı (ör. `cargo test`)?"
                    .to_string(),
            ],
        };
    }

    let lower = trimmed.to_lowercase();
    let has_bounded_scope = detect_bounded_scope(trimmed, &lower);
    let has_quantifiable_target = detect_quantifiable_target(trimmed, &lower);
    let has_verification_cmd = detect_verification_cmd(&lower);
    let is_vague = detect_vague_open_ended(&lower);
    let has_action_verb = detect_engineering_verb(&lower);

    let mut raw_score: i32 = if trimmed.chars().count() >= 14 { 15 } else { 5 };
    if has_bounded_scope {
        raw_score += 30;
    }
    if has_quantifiable_target {
        raw_score += 30;
    }
    if has_verification_cmd {
        raw_score += 25;
    }
    if has_action_verb && trimmed.chars().count() >= 24 {
        raw_score += 5;
    }
    if is_vague && (!has_quantifiable_target || !has_bounded_scope) {
        raw_score -= 20;
    }

    let score = raw_score.clamp(0, 100) as u8;

    let mut refinement_prompts_tr = Vec::new();
    if !has_bounded_scope {
        refinement_prompts_tr.push(
            "Hangi dosya, modül veya semboller (`src/...`) üzerinde çalışılmalı?".to_string(),
        );
    }
    if !has_quantifiable_target {
        refinement_prompts_tr.push(
            "Başarıyı ölçen somut hedef/kısıt nedir (ör. beklenen çıktı, hata kodu, < X ms / 0 uyarı)?"
                .to_string(),
        );
    }
    if !has_verification_cmd {
        refinement_prompts_tr.push(
            "Değişikliği doğrulamak için hangi test/derleme komutu çalıştırılmalı (ör. `cargo test --lib`)?"
                .to_string(),
        );
    }

    let summary_tr = if score >= 80 {
        format!(
            "⛰ Hill-Climb Hazır ({score}/100): Hedef ölçülebilir, kapsam sınırlı ve doğrulama kriteri net."
        )
    } else if score >= 50 {
        format!(
            "⛰ Orta Netlik ({score}/100): Görev kısmen tanımlı; doğrulama veya başarı ölçütü netleştirilebilir."
        )
    } else {
        format!(
            "⚠ Belirsiz Hedef ({score}/100): Otonom iterasyon (hill-climbing) için kapsam, metrik veya test komutu eksik."
        )
    };

    HillClimbAssessment {
        score,
        has_quantifiable_target,
        has_verification_cmd,
        has_bounded_scope,
        summary_tr,
        refinement_prompts_tr,
    }
}

fn detect_bounded_scope(raw: &str, lower: &str) -> bool {
    static FILE_EXT_RE: OnceLock<Regex> = OnceLock::new();
    static SYMBOL_RE: OnceLock<Regex> = OnceLock::new();

    let ext_re = FILE_EXT_RE.get_or_init(|| {
        Regex::new(r"(?i)\b[\w./-]+\.(rs|toml|ts|tsx|js|jsx|py|go|c|cc|cpp|h|json|yaml|yml|sql|sh|md)\b")
            .expect("valid file ext regex")
    });
    if ext_re.is_match(raw) {
        return true;
    }

    let sym_re = SYMBOL_RE.get_or_init(|| {
        Regex::new(r"(`[^`]{2,}`|\b\w+::\w+|\b(fn|struct|enum|trait|impl|mod)\s+[A-Za-z_]\w*)")
            .expect("valid symbol regex")
    });
    if sym_re.is_match(raw) {
        return true;
    }

    lower.contains("src/")
        || lower.contains("tests/")
        || lower.contains("crates/")
        || lower.contains("packages/")
}

fn detect_quantifiable_target(raw: &str, lower: &str) -> bool {
    static METRIC_RE: OnceLock<Regex> = OnceLock::new();

    let metric_re = METRIC_RE.get_or_init(|| {
        Regex::new(
            r"(?i)([<>]=?\s*\d+|\b\d+(\.\d+)?\s*(%|ms|sn|sec|s\b|kb|mb|gb|tok|token|fps|rps|uyarı|warning|hata|error|satır|line|test)\b|\b(exit\s*code|status|http)\s*=?\s*\d+)",
        )
        .expect("valid metric regex")
    });
    if metric_re.is_match(raw) {
        return true;
    }

    for phrase in [
        "sıfır uyarı",
        "zero warning",
        "zero-warning",
        "panic",
        "deadlock",
        "off-by-one",
        "bellek sızıntısı",
        "memory leak",
        "regression",
        "regresyon",
    ] {
        if lower.contains(phrase) {
            return true;
        }
    }

    // Concrete API/contract implementation with explicit symbol signature
    raw.contains("->") || (raw.contains('`') && detect_engineering_verb(lower))
}

fn detect_verification_cmd(lower: &str) -> bool {
    for kw in [
        "cargo test",
        "cargo check",
        "cargo clippy",
        "cargo build",
        "pytest",
        "npm test",
        "pnpm test",
        "yarn test",
        "go test",
        "jest",
        "vitest",
        "birim test",
        "unit test",
        "entegrasyon test",
        "integration test",
        "testleri çalıştır",
        "run tests",
        "--lib",
    ] {
        if lower.contains(kw) {
            return true;
        }
    }
    false
}

fn detect_vague_open_ended(lower: &str) -> bool {
    for vague in [
        "daha iyi yap",
        "güzelleştir",
        "bir şeyler yap",
        "her şeyi düzelt",
        "kodu iyileştir",
        "make it better",
        "make it faster",
        "improve things",
        "fix stuff",
        "clean up everything",
        "optimize everything",
    ] {
        if lower.contains(vague) {
            return true;
        }
    }
    false
}

fn detect_engineering_verb(lower: &str) -> bool {
    for verb in [
        "ekle",
        "düzelt",
        "uygula",
        "oluştur",
        "güncelle",
        "kaldır",
        "ayrıştır",
        "doğrula",
        "implement",
        "fix",
        "refactor",
        "add",
        "remove",
        "parse",
        "validate",
    ] {
        if lower.contains(verb) {
            return true;
        }
    }
    false
}

// ============================================================================
// 2. Confidence-Stepping Todo Verifier (`SteppedTodoBoard`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Blocked,
}

impl TodoStatus {
    pub fn from_str_loose(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "pending" | "bekliyor" | "todo" => Some(Self::Pending),
            "in_progress" | "inprogress" | "running" | "devam" | "aktif" => Some(Self::InProgress),
            "completed" | "complete" | "done" | "tamamlandı" | "tamamlandi" => {
                Some(Self::Completed)
            }
            "blocked" | "engellendi" | "bloke" => Some(Self::Blocked),
            _ => None,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Pending => "○",
            Self::InProgress => "◐",
            Self::Completed => "●",
            Self::Blocked => "✖",
        }
    }

    pub fn label_tr(self) -> &'static str {
        match self {
            Self::Pending => "Bekliyor",
            Self::InProgress => "Sürüyor",
            Self::Completed => "Tamamlandı",
            Self::Blocked => "Engellendi",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteppedTodoItem {
    pub id: String,
    pub title: String,
    pub status: TodoStatus,
    pub initial_confidence: u8,
    pub current_confidence: u8,
    pub evidence: Option<String>,
    pub updated_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfidenceViolation {
    pub item_id: String,
    pub prev_confidence: u8,
    pub attempted_confidence: u8,
    pub reason_tr: String,
}

impl fmt::Display for ConfidenceViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.reason_tr)
    }
}

impl std::error::Error for ConfidenceViolation {}

/// Enforces the Confidence Stepping Law: tasks cannot jump straight to `Completed` at high confidence
/// without concrete verification evidence (test output, diff check, or command verification).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SteppedTodoBoard {
    items: Vec<SteppedTodoItem>,
}

impl SteppedTodoBoard {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn upsert(
        &mut self,
        id: String,
        title: String,
        status: TodoStatus,
        confidence: u8,
        evidence: Option<String>,
    ) -> std::result::Result<&SteppedTodoItem, ConfidenceViolation> {
        let clamped_conf = confidence.min(100);
        let clean_evidence = evidence
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty());
        let non_ws_evidence_len = clean_evidence
            .as_deref()
            .map(|s| s.chars().filter(|c| !c.is_whitespace()).count())
            .unwrap_or(0);

        let existing_idx = self.items.iter().position(|it| it.id == id);
        let prev_confidence = existing_idx
            .map(|idx| self.items[idx].current_confidence)
            .unwrap_or(0);

        // Enforce Confidence Stepping Law when attempting `TodoStatus::Completed`
        if status == TodoStatus::Completed {
            let low_confidence = clamped_conf < 80;
            let needs_evidence =
                clamped_conf >= 90 || clamped_conf.saturating_sub(prev_confidence) > 25;
            let missing_evidence = needs_evidence && non_ws_evidence_len < 6;

            if low_confidence || missing_evidence {
                let held_confidence = prev_confidence.max(70);
                if let Some(idx) = existing_idx {
                    let slot = &mut self.items[idx];
                    if !title.trim().is_empty() {
                        slot.title = title.trim().to_string();
                    }
                    slot.status = TodoStatus::InProgress;
                    slot.current_confidence = held_confidence;
                    slot.updated_count += 1;
                } else {
                    self.items.push(SteppedTodoItem {
                        id: id.clone(),
                        title: title.trim().to_string(),
                        status: TodoStatus::InProgress,
                        initial_confidence: held_confidence,
                        current_confidence: held_confidence,
                        evidence: None,
                        updated_count: 1,
                    });
                }

                let reason_tr = if low_confidence {
                    format!(
                        "🛑 Güven Basamağı Engeli ('{id}'): Görevi 'Tamamlandı' işaretlemek için güven en az %80 olmalıdır (denenen: %{clamped_conf}). Somut test/diff/komut doğrulaması çalıştırıp kanıt (`evidence`) sunarak tekrar güncelleyin; görev %{held_confidence} güvenle 'InProgress' durumunda tutuldu."
                    )
                } else {
                    format!(
                        "🛑 Güven Basamağı Engeli ('{id}'): %{prev_confidence} -> %{clamped_conf} güvenle tamamlandı işaretlemek için somut doğrulama kanıtı (`evidence`, en az 6 karakterlik test çıktısı, diff veya komut sonucu) zorunludur! Görev %{held_confidence} güvenle 'InProgress' durumunda tutuldu."
                    )
                };

                return Err(ConfidenceViolation {
                    item_id: id,
                    prev_confidence,
                    attempted_confidence: clamped_conf,
                    reason_tr,
                });
            }
        }

        if let Some(idx) = existing_idx {
            let slot = &mut self.items[idx];
            if !title.trim().is_empty() {
                slot.title = title.trim().to_string();
            }
            slot.status = status;
            slot.current_confidence = clamped_conf;
            if clean_evidence.is_some() {
                slot.evidence = clean_evidence;
            }
            slot.updated_count += 1;
            Ok(&self.items[idx])
        } else {
            self.items.push(SteppedTodoItem {
                id,
                title: title.trim().to_string(),
                status,
                initial_confidence: clamped_conf,
                current_confidence: clamped_conf,
                evidence: clean_evidence,
                updated_count: 1,
            });
            let last = self.items.len() - 1;
            Ok(&self.items[last])
        }
    }

    pub fn incomplete_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.status != TodoStatus::Completed)
            .count()
    }

    pub fn completed_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.status == TodoStatus::Completed)
            .count()
    }

    pub fn overall_confidence(&self) -> u8 {
        if self.items.is_empty() {
            return 0;
        }
        let sum: u32 = self
            .items
            .iter()
            .map(|i| u32::from(i.current_confidence))
            .sum();
        (sum / self.items.len() as u32) as u8
    }

    pub fn items(&self) -> &[SteppedTodoItem] {
        &self.items
    }

    pub fn render_card_lines(&self) -> Vec<String> {
        if self.items.is_empty() {
            return Vec::new();
        }
        let mut lines = Vec::with_capacity(self.items.len() + 1);
        lines.push(format!(
            "📋 Görev Panosu: {}/{} tamamlandı · Genel Güven: %{}",
            self.completed_count(),
            self.items.len(),
            self.overall_confidence()
        ));
        for item in &self.items {
            let ev_suffix = item
                .evidence
                .as_deref()
                .map(|ev| {
                    let short: String = ev.chars().take(48).collect();
                    format!(" [kanıt: {short}]")
                })
                .unwrap_or_default();
            lines.push(format!(
                "  {} [{}] {} (%{} -> %{}){}",
                item.status.icon(),
                item.id,
                item.title,
                item.initial_confidence,
                item.current_confidence,
                ev_suffix
            ));
        }
        lines
    }
}

// ============================================================================
// 3. Auto-Poke Persistence Loop (`AutoPokeGuard`)
// ============================================================================

/// Prevents premature agent turn exit while incomplete tasks remain on the `SteppedTodoBoard`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoPokeGuard {
    pub max_pokes: usize,
    pub pokes_used: usize,
}

impl Default for AutoPokeGuard {
    fn default() -> Self {
        Self {
            max_pokes: 3,
            pokes_used: 0,
        }
    }
}

impl AutoPokeGuard {
    pub fn new(max_pokes: usize) -> Self {
        Self {
            max_pokes,
            pokes_used: 0,
        }
    }

    pub fn reset(&mut self) {
        self.pokes_used = 0;
    }

    pub fn check_premature_exit(
        &mut self,
        board: &SteppedTodoBoard,
        had_tool_calls: bool,
    ) -> Option<String> {
        let remaining = board.incomplete_count();
        if !had_tool_calls && remaining > 0 && self.pokes_used < self.max_pokes {
            self.pokes_used += 1;
            return Some(format!(
                "🩷 Otomatik Takip (Auto-Poke): Henüz tamamlanmamış {remaining} görev (todo) var. Erken durma — kalan maddeleri doğrulanmış kanıtlarıyla tamamla veya todo durumunu güncelle."
            ));
        }
        None
    }
}

// ============================================================================
// 4. Prompt Cache TTL Guard (`PromptCacheTracker`)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CacheState {
    Empty,
    Warm {
        remaining_secs: u64,
        cached_tokens: u64,
    },
    ExpiringSoon {
        remaining_secs: u64,
        cached_tokens: u64,
    },
    Cold {
        expired_ago_secs: u64,
        resend_tokens: u64,
    },
}

/// Tracks provider-specific prompt cache TTL windows, cache yield %, and miss attribution.
#[derive(Debug, Clone, Default)]
pub struct PromptCacheTracker {
    pub last_request_at: Option<Instant>,
    pub cached_prompt_tokens: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub missed_tokens_total: u64,
    pub last_miss_attribution: Option<String>,
}

impl PromptCacheTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Provider prompt-cache TTL in seconds (300s cloud providers, 900s local Ollama KV keep-alive).
    pub fn ttl_secs_for(provider: ProviderKind) -> u64 {
        match provider {
            ProviderKind::Ollama => 900,
            ProviderKind::Anthropic
            | ProviderKind::OpenAI
            | ProviderKind::OpenRouter
            | ProviderKind::Gemini => 300,
        }
    }

    pub fn state(&self, provider: ProviderKind) -> CacheState {
        self.state_at(provider, Instant::now())
    }

    pub fn state_at(&self, provider: ProviderKind, now: Instant) -> CacheState {
        let Some(last_at) = self.last_request_at else {
            return CacheState::Empty;
        };
        if self.cached_prompt_tokens == 0 {
            return CacheState::Empty;
        }

        let ttl = Self::ttl_secs_for(provider);
        let elapsed = now.saturating_duration_since(last_at).as_secs();

        if elapsed >= ttl {
            CacheState::Cold {
                expired_ago_secs: elapsed - ttl,
                resend_tokens: self.cached_prompt_tokens,
            }
        } else {
            let remaining = ttl - elapsed;
            if remaining < 60 {
                CacheState::ExpiringSoon {
                    remaining_secs: remaining,
                    cached_tokens: self.cached_prompt_tokens,
                }
            } else {
                CacheState::Warm {
                    remaining_secs: remaining,
                    cached_tokens: self.cached_prompt_tokens,
                }
            }
        }
    }

    pub fn record_turn(&mut self, provider: ProviderKind, turn_idx: usize, prompt_tokens: u64) {
        self.record_turn_at(provider, turn_idx, prompt_tokens, Instant::now());
    }

    pub fn record_turn_at(
        &mut self,
        provider: ProviderKind,
        turn_idx: usize,
        prompt_tokens: u64,
        now: Instant,
    ) {
        match self.state_at(provider, now) {
            CacheState::Empty => {}
            CacheState::Warm { .. } | CacheState::ExpiringSoon { .. } => {
                self.cache_hits += 1;
            }
            CacheState::Cold { resend_tokens, .. } => {
                self.cache_misses += 1;
                self.missed_tokens_total += resend_tokens;
                let k = format_thousands_tr(resend_tokens);
                self.last_miss_attribution =
                    Some(format!("Tur #{turn_idx}: ~{k}B tok (süre aşımı)"));
            }
        }

        self.last_request_at = Some(now);
        if prompt_tokens > 0 {
            self.cached_prompt_tokens = prompt_tokens;
        }
    }

    pub fn yield_pct(&self) -> f32 {
        let total = self.cache_hits + self.cache_misses;
        if total == 0 {
            0.0
        } else {
            (self.cache_hits as f32 / total as f32) * 100.0
        }
    }

    pub fn cold_warning_banner_tr(&self, provider: ProviderKind, now: Instant) -> Option<String> {
        match self.state_at(provider, now) {
            CacheState::Cold { resend_tokens, .. } => {
                let k = format_thousands_tr(resend_tokens);
                Some(format!(
                    "🧊 Prompt önbelleği soğudu · sonraki tur ~{k}B tok yeniden gönderebilir"
                ))
            }
            _ => None,
        }
    }
}

fn format_thousands_tr(tokens: u64) -> u64 {
    ((tokens + 500) / 1_000).max(1)
}

// ============================================================================
// 5. Multi-Account / Multi-Provider Quota Failover Router (`QuotaFailoverRouter`)
// ============================================================================

const QUOTA_COOLDOWN_SECS: u64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSlot {
    pub id: String,
    pub label: String,
    pub provider: ProviderKind,
    pub model: String,
    pub api_key: String,
    pub quota_remaining_pct: u8,
    pub cooldown_until: Option<Instant>,
    pub failovers_triggered: u32,
}

/// Detects HTTP 429/529, usage limit, rate limit, resource exhaustion, and provider overload errors.
pub fn is_quota_or_rate_limit_error(err_text: &str) -> bool {
    let lower = err_text.to_ascii_lowercase();
    for needle in [
        "429",
        "529",
        "usage_limit",
        "usage limit",
        "rate_limit",
        "rate limit",
        "ratelimit",
        "too many requests",
        "quota",
        "insufficient_quota",
        "overloaded",
        "resource_exhausted",
        "resource exhausted",
        "credit balance is too low",
    ] {
        if lower.contains(needle) {
            return true;
        }
    }
    false
}

/// Automatically fails over across configured API accounts/providers + local Ollama fallback
/// when rate-limit or usage-quota errors occur mid-session.
#[derive(Debug, Clone, Default)]
pub struct QuotaFailoverRouter {
    slots: Vec<AccountSlot>,
    active_idx: usize,
}

impl QuotaFailoverRouter {
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            active_idx: 0,
        }
    }

    /// Populates all configured cloud providers from `KorkutConfig` (starting with `cfg.active_provider`
    /// if credentialed) and always appends local zero-telemetry `Ollama` as the final safety net.
    pub fn from_config(cfg: &KorkutConfig) -> Self {
        let mut router = Self::new();

        // 1. Primary active provider first if configured
        if cfg.active_provider == ProviderKind::Ollama {
            router.add_slot(AccountSlot {
                id: "ollama-primary".to_string(),
                label: "Yerel Ollama (Birincil)".to_string(),
                provider: ProviderKind::Ollama,
                model: non_empty_or(&cfg.frontier_model, "qwen2.5-coder:14b"),
                api_key: String::new(),
                quota_remaining_pct: 100,
                cooldown_until: None,
                failovers_triggered: 0,
            });
        } else if let Some(key) = cfg
            .api_key_for(cfg.active_provider)
            .filter(|k| !k.trim().is_empty())
        {
            router.add_slot(AccountSlot {
                id: format!("{}-primary", cfg.active_provider.as_str()),
                label: format!("{} (Birincil)", provider_label(cfg.active_provider)),
                provider: cfg.active_provider,
                model: non_empty_or(
                    &cfg.frontier_model,
                    default_frontier_model_for(cfg.active_provider),
                ),
                api_key: key,
                quota_remaining_pct: 100,
                cooldown_until: None,
                failovers_triggered: 0,
            });
        }

        // 2. Remaining configured cloud providers as automatic failover slots
        for provider in [
            ProviderKind::OpenRouter,
            ProviderKind::Anthropic,
            ProviderKind::Gemini,
            ProviderKind::OpenAI,
        ] {
            if provider == cfg.active_provider {
                continue;
            }
            if let Some(key) = cfg.api_key_for(provider).filter(|k| !k.trim().is_empty()) {
                router.add_slot(AccountSlot {
                    id: format!("{}-backup", provider.as_str()),
                    label: format!("{} (Yedek)", provider_label(provider)),
                    provider,
                    model: default_frontier_model_for(provider).to_string(),
                    api_key: key,
                    quota_remaining_pct: 100,
                    cooldown_until: None,
                    failovers_triggered: 0,
                });
            }
        }

        // 3. Local Ollama fallback if not already added as primary
        if cfg.active_provider != ProviderKind::Ollama {
            router.add_slot(AccountSlot {
                id: "ollama-fallback".to_string(),
                label: "Yerel Ollama (Çevrimdışı Yedek)".to_string(),
                provider: ProviderKind::Ollama,
                model: "qwen2.5-coder:14b".to_string(),
                api_key: String::new(),
                quota_remaining_pct: 100,
                cooldown_until: None,
                failovers_triggered: 0,
            });
        }

        router
    }

    pub fn add_slot(&mut self, slot: AccountSlot) {
        self.slots.push(slot);
    }

    pub fn slots(&self) -> &[AccountSlot] {
        &self.slots
    }

    pub fn active_slot(&self, now: Instant) -> Option<&AccountSlot> {
        let idx = self.find_healthy_index(now, None)?;
        self.slots.get(idx)
    }

    /// Places the currently active slot on a 300s cooldown when `err_text` is a quota/rate-limit error,
    /// sets `quota_remaining_pct = 0` on hard usage limits, and advances to the next healthy slot.
    pub fn report_failure_and_failover(
        &mut self,
        err_text: &str,
        now: Instant,
    ) -> Option<AccountSlot> {
        if self.slots.is_empty() || !is_quota_or_rate_limit_error(err_text) {
            return None;
        }

        let current_idx = self
            .find_healthy_index(now, None)
            .unwrap_or_else(|| self.active_idx.min(self.slots.len() - 1));

        let lower = err_text.to_ascii_lowercase();
        let is_hard_usage_limit = lower.contains("usage_limit")
            || lower.contains("usage limit")
            || lower.contains("insufficient_quota")
            || lower.contains("quota_exceeded")
            || lower.contains("credit balance");

        {
            let failed_slot = &mut self.slots[current_idx];
            failed_slot.cooldown_until = Some(now + Duration::from_secs(QUOTA_COOLDOWN_SECS));
            failed_slot.failovers_triggered += 1;
            if is_hard_usage_limit {
                failed_slot.quota_remaining_pct = 0;
            } else {
                failed_slot.quota_remaining_pct =
                    failed_slot.quota_remaining_pct.saturating_sub(25);
            }
        }

        let next_idx = self.find_healthy_index(now, Some(current_idx))?;
        self.active_idx = next_idx;
        Some(self.slots[next_idx].clone())
    }

    fn find_healthy_index(&self, now: Instant, exclude_idx: Option<usize>) -> Option<usize> {
        if self.slots.is_empty() {
            return None;
        }
        let len = self.slots.len();
        let start = self.active_idx % len;

        // First pass: prefer uncooled slots that also have remaining quota > 0
        for offset in 0..len {
            let idx = (start + offset) % len;
            if Some(idx) == exclude_idx {
                continue;
            }
            let slot = &self.slots[idx];
            let uncooled = slot.cooldown_until.is_none_or(|until| now >= until);
            if uncooled && slot.quota_remaining_pct > 0 {
                return Some(idx);
            }
        }

        // Second pass: any slot whose cooldown window has expired
        for offset in 0..len {
            let idx = (start + offset) % len;
            if Some(idx) == exclude_idx {
                continue;
            }
            let slot = &self.slots[idx];
            if slot.cooldown_until.is_none_or(|until| now >= until) {
                return Some(idx);
            }
        }

        None
    }
}

fn default_frontier_model_for(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::OpenRouter => "anthropic/claude-sonnet-4",
        ProviderKind::Anthropic => "claude-sonnet-4-20250514",
        ProviderKind::Gemini => "gemini-2.5-pro",
        ProviderKind::OpenAI => "gpt-4.1",
        ProviderKind::Ollama => "qwen2.5-coder:14b",
    }
}

fn provider_label(provider: ProviderKind) -> &'static str {
    match provider {
        ProviderKind::OpenRouter => "OpenRouter",
        ProviderKind::Anthropic => "Anthropic",
        ProviderKind::Gemini => "Google Gemini",
        ProviderKind::OpenAI => "OpenAI",
        ProviderKind::Ollama => "Ollama",
    }
}

fn non_empty_or(val: &str, fallback: &str) -> String {
    if val.trim().is_empty() {
        fallback.to_string()
    } else {
        val.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OperatingMode, SandboxPolicy};

    #[test]
    fn hill_climbability_distinguishes_vague_vs_quantifiable_prompts() {
        let vague = assess_hill_climbability("kodu daha iyi yap ve güzelleştir");
        assert!(vague.score < 30, "vague score too high: {}", vague.score);
        assert!(!vague.has_bounded_scope);
        assert!(!vague.has_quantifiable_target);
        assert!(!vague.has_verification_cmd);
        assert_eq!(vague.refinement_prompts_tr.len(), 3);

        let crisp = assess_hill_climbability(
            "src/gates.rs içinde SteppedTodoBoard ekle, < 80 güveni reddet, sıfır uyarı ile `cargo test --lib gates` çalıştır",
        );
        assert!(crisp.score >= 90, "crisp score too low: {}", crisp.score);
        assert!(crisp.has_bounded_scope);
        assert!(crisp.has_quantifiable_target);
        assert!(crisp.has_verification_cmd);
        assert!(crisp.refinement_prompts_tr.is_empty());
        assert!(crisp.summary_tr.contains("Hill-Climb Hazır"));
    }

    #[test]
    fn confidence_stepping_law_blocks_unverified_completion_jumps() {
        let mut board = SteppedTodoBoard::new();

        // Step 1: Register task at 55% initial confidence
        let item = board
            .upsert(
                "t1".to_string(),
                "Parser sınır kontrolü".to_string(),
                TodoStatus::InProgress,
                55,
                None,
            )
            .unwrap();
        assert_eq!(item.initial_confidence, 55);
        assert_eq!(item.current_confidence, 55);

        // Violation (a): confidence < 80 on Completed
        let err_low = board
            .upsert(
                "t1".to_string(),
                "Parser sınır kontrolü".to_string(),
                TodoStatus::Completed,
                75,
                Some("cargo test ok".to_string()),
            )
            .unwrap_err();
        assert_eq!(err_low.item_id, "t1");
        assert_eq!(err_low.prev_confidence, 55);
        assert_eq!(err_low.attempted_confidence, 75);
        assert_eq!(board.items()[0].status, TodoStatus::InProgress);
        assert_eq!(board.items()[0].current_confidence, 70);

        // Violation (b1): confidence >= 90 with missing/short evidence ("ok" < 6 chars)
        let err_short_ev = board
            .upsert(
                "t1".to_string(),
                "Parser sınır kontrolü".to_string(),
                TodoStatus::Completed,
                95,
                Some("  ok ".to_string()),
            )
            .unwrap_err();
        assert!(err_short_ev.reason_tr.contains("kanıt"));
        assert_eq!(board.items()[0].status, TodoStatus::InProgress);
        assert_eq!(board.items()[0].current_confidence, 70);

        // Violation (b2): jump > 25% (e.g. new item t2 from 40 -> 85) with None evidence
        board
            .upsert(
                "t2".to_string(),
                "Seatbelt kural testi".to_string(),
                TodoStatus::Pending,
                40,
                None,
            )
            .unwrap();
        let err_jump = board
            .upsert(
                "t2".to_string(),
                "Seatbelt kural testi".to_string(),
                TodoStatus::Completed,
                85,
                None,
            )
            .unwrap_err();
        assert_eq!(err_jump.prev_confidence, 40);
        assert_eq!(board.items()[1].status, TodoStatus::InProgress);
        assert_eq!(board.items()[1].current_confidence, 70);

        // Valid completion with concrete verification evidence
        let done = board
            .upsert(
                "t1".to_string(),
                "Parser sınır kontrolü".to_string(),
                TodoStatus::Completed,
                96,
                Some("cargo test --lib gates -> 5 passed, 0 warnings".to_string()),
            )
            .unwrap();
        assert_eq!(done.status, TodoStatus::Completed);
        assert_eq!(done.current_confidence, 96);
        assert_eq!(board.completed_count(), 1);
        assert_eq!(board.incomplete_count(), 1);
        assert_eq!(board.overall_confidence(), (96 + 70) / 2);
        assert!(!board.render_card_lines().is_empty());
    }

    #[test]
    fn auto_poke_guard_nudges_premature_exit_up_to_max_pokes() {
        let mut board = SteppedTodoBoard::new();
        board
            .upsert(
                "step-1".to_string(),
                "Birim testlerini çalıştır".to_string(),
                TodoStatus::InProgress,
                60,
                None,
            )
            .unwrap();

        let mut poke = AutoPokeGuard::new(2);

        // If the turn DID make tool calls, no auto-poke needed
        assert!(poke.check_premature_exit(&board, true).is_none());
        assert_eq!(poke.pokes_used, 0);

        // Premature stop without tool calls triggers Turkish Auto-Poke #1 and #2
        let msg1 = poke.check_premature_exit(&board, false).unwrap();
        assert!(msg1.contains("🩷 Otomatik Takip (Auto-Poke)"));
        assert!(msg1.contains("1 görev"));

        let msg2 = poke.check_premature_exit(&board, false).unwrap();
        assert!(msg2.contains("🩷 Otomatik Takip"));
        assert_eq!(poke.pokes_used, 2);

        // Bounded at max_pokes (never infinite loops)
        assert!(poke.check_premature_exit(&board, false).is_none());

        // Once completed, never pokes even after reset
        poke.reset();
        board
            .upsert(
                "step-1".to_string(),
                "Birim testlerini çalıştır".to_string(),
                TodoStatus::Completed,
                92,
                Some("cargo test -> ok".to_string()),
            )
            .unwrap();
        assert!(poke.check_premature_exit(&board, false).is_none());
    }

    #[test]
    fn prompt_cache_ttl_tracker_handles_warm_expiring_cold_and_attribution() {
        let t0 = Instant::now();
        let mut tracker = PromptCacheTracker::new();
        assert_eq!(tracker.state_at(ProviderKind::Anthropic, t0), CacheState::Empty);

        // Turn 1 seeds 69,000 prompt tokens
        tracker.record_turn_at(ProviderKind::Anthropic, 1, 69_000, t0);
        assert_eq!(
            tracker.state_at(ProviderKind::Anthropic, t0 + Duration::from_secs(120)),
            CacheState::Warm {
                remaining_secs: 180,
                cached_tokens: 69_000,
            }
        );

        // Turn 2 within TTL -> cache hit!
        let t1 = t0 + Duration::from_secs(120);
        tracker.record_turn_at(ProviderKind::Anthropic, 2, 71_000, t1);
        assert_eq!(tracker.cache_hits, 1);
        assert_eq!(tracker.cache_misses, 0);
        assert!((tracker.yield_pct() - 100.0).abs() < 1e-4);

        // 260s after Turn 2 -> 40s left (< 60s) -> ExpiringSoon
        let t_expiring = t1 + Duration::from_secs(260);
        assert_eq!(
            tracker.state_at(ProviderKind::Anthropic, t_expiring),
            CacheState::ExpiringSoon {
                remaining_secs: 40,
                cached_tokens: 71_000,
            }
        );
        assert!(
            tracker
                .cold_warning_banner_tr(ProviderKind::Anthropic, t_expiring)
                .is_none()
        );

        // 325s after Turn 2 -> Cold (expired 25s ago)
        let t_cold = t1 + Duration::from_secs(325);
        assert_eq!(
            tracker.state_at(ProviderKind::Anthropic, t_cold),
            CacheState::Cold {
                expired_ago_secs: 25,
                resend_tokens: 71_000,
            }
        );
        let banner = tracker
            .cold_warning_banner_tr(ProviderKind::Anthropic, t_cold)
            .unwrap();
        assert_eq!(
            banner,
            "🧊 Prompt önbelleği soğudu · sonraki tur ~71B tok yeniden gönderebilir"
        );

        // Turn 3 after Cold -> records cache miss + Turkish attribution
        tracker.record_turn_at(ProviderKind::Anthropic, 3, 72_000, t_cold);
        assert_eq!(tracker.cache_hits, 1);
        assert_eq!(tracker.cache_misses, 1);
        assert_eq!(tracker.missed_tokens_total, 71_000);
        assert_eq!(
            tracker.last_miss_attribution.as_deref(),
            Some("Tur #3: ~71B tok (süre aşımı)")
        );
        assert!((tracker.yield_pct() - 50.0).abs() < 1e-4);

        // Ollama enjoys 900s TTL
        assert_eq!(PromptCacheTracker::ttl_secs_for(ProviderKind::Ollama), 900);
    }

    #[test]
    fn quota_failover_router_rotates_accounts_and_falls_back_to_ollama() {
        assert!(is_quota_or_rate_limit_error("HTTP 429 Too Many Requests"));
        assert!(is_quota_or_rate_limit_error("Anthropic 529 overloaded_error"));
        assert!(is_quota_or_rate_limit_error("Error: usage_limit reached for plan"));
        assert!(is_quota_or_rate_limit_error("RESOURCE_EXHAUSTED: quota exceeded"));
        assert!(!is_quota_or_rate_limit_error("400 Bad Request: invalid JSON syntax"));

        let cfg = KorkutConfig {
            active_provider: ProviderKind::Anthropic,
            frontier_model: "claude-sonnet-4-20250514".to_string(),
            fast_model: "claude-3-5-haiku-latest".to_string(),
            smart_routing: true,
            default_mode: OperatingMode::Agent,
            sandbox_policy: SandboxPolicy::WorkspaceNetwork,
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            openai_base_url: "https://api.openai.com/v1".to_string(),
            openrouter_api_key: Some("or-key-1".to_string()),
            anthropic_api_key: Some("ant-key-1".to_string()),
            openai_api_key: None,
            gemini_api_key: None,
        };

        let now = Instant::now();
        let mut router = QuotaFailoverRouter::from_config(&cfg);
        assert_eq!(router.slots().len(), 3); // Anthropic primary -> OpenRouter backup -> Ollama fallback
        assert_eq!(router.active_slot(now).unwrap().provider, ProviderKind::Anthropic);

        // Non-quota error does NOT trigger failover
        assert!(
            router
                .report_failure_and_failover("400 invalid tool schema", now)
                .is_none()
        );
        assert_eq!(router.active_slot(now).unwrap().provider, ProviderKind::Anthropic);

        // Hard usage_limit on Anthropic -> sets quota_remaining_pct = 0, 300s cooldown, switches to OpenRouter
        let next1 = router
            .report_failure_and_failover("HTTP 429 usage_limit exceeded", now)
            .unwrap();
        assert_eq!(next1.provider, ProviderKind::OpenRouter);
        assert_eq!(router.slots()[0].quota_remaining_pct, 0);
        assert_eq!(router.slots()[0].failovers_triggered, 1);
        assert_eq!(
            router.slots()[0].cooldown_until,
            Some(now + Duration::from_secs(300))
        );

        // Rate limit on OpenRouter 10s later -> switches seamlessly to local Ollama fallback!
        let t2 = now + Duration::from_secs(10);
        let next2 = router
            .report_failure_and_failover("529 provider overloaded", t2)
            .unwrap();
        assert_eq!(next2.provider, ProviderKind::Ollama);
        assert_eq!(router.active_slot(t2).unwrap().provider, ProviderKind::Ollama);
    }
}
