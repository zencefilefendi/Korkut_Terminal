//! Korkut v2.0 Dynamic Lazy Tool Schema Loader (~93%+ Token Savings).

use crate::types::ToolSpec;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

/// Baseline schema token bloat of traditional monolithic coding harnesses (40–60 eager tools).
pub const FULL_TRADITIONAL_HARNESS_SCHEMA_TOKENS: usize = 10_231;

/// Dynamically unlockable specialist tool categories beyond Korkut's lean Core coding tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCategory {
    /// Directory tree inspection (`list_dir`).
    Directory,
    /// Confidence-stepping verification todo board (`todo_step`).
    TodoConfidence,
    /// Event-driven background shell tasks (`bg_task`).
    BackgroundTask,
    /// Cross-session FTS5 search & persistent project notes (`session_search`, `remember_note`).
    SessionMemory,
    /// Peer-to-peer Swarm activity & broadcast bus (`swarm_broadcast`, `swarm_check_activity`).
    SwarmCoord,
    /// Diagram rendering & TUI layout/ANSI inspection (`render_diagram`, `debug_tui`).
    VisualDebug,
}

impl ToolCategory {
    pub fn all() -> &'static [ToolCategory] {
        &[
            Self::Directory,
            Self::TodoConfidence,
            Self::BackgroundTask,
            Self::SessionMemory,
            Self::SwarmCoord,
            Self::VisualDebug,
        ]
    }

    pub fn slug(self) -> &'static str {
        match self {
            Self::Directory => "dir",
            Self::TodoConfidence => "todo",
            Self::BackgroundTask => "bg",
            Self::SessionMemory => "memory",
            Self::SwarmCoord => "swarm",
            Self::VisualDebug => "visual",
        }
    }

    pub fn label_tr(self) -> &'static str {
        match self {
            Self::Directory => "Dizin Gezgini",
            Self::TodoConfidence => "Güven Basamaklı Plan",
            Self::BackgroundTask => "Arka Plan Görevleri",
            Self::SessionMemory => "Oturum ve Hafıza",
            Self::SwarmCoord => "Sürü Koordinasyonu",
            Self::VisualDebug => "Görsel ve TUI Hata Ayıklama",
        }
    }

    pub fn from_slug(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "dir" | "directory" | "list_dir" | "dizin" | "klasor" | "klasör" => {
                Some(Self::Directory)
            }
            "todo" | "todoconfidence" | "todo_confidence" | "todo_step" | "plan" | "adim"
            | "adım" => Some(Self::TodoConfidence),
            "bg" | "background" | "backgroundtask" | "background_task" | "bg_task"
            | "arkaplan" | "arka_plan" => Some(Self::BackgroundTask),
            "memory" | "session" | "sessionmemory" | "session_memory" | "session_search"
            | "remember_note" | "hafiza" | "hafıza" => Some(Self::SessionMemory),
            "swarm" | "swarmcoord" | "swarm_coord" | "swarm_broadcast"
            | "swarm_check_activity" | "suru" | "sürü" => Some(Self::SwarmCoord),
            "visual" | "visualdebug" | "visual_debug" | "diagram" | "render_diagram"
            | "debug_tui" | "gorsel" | "görsel" => Some(Self::VisualDebug),
            _ => None,
        }
    }
}

/// Token savings telemetry for the TUI status bar and `/doctor` / `/tools` diagnostics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SchemaDietStats {
    pub active_tool_count: usize,
    pub full_catalog_count: usize,
    pub active_schema_tokens: usize,
    pub baseline_bloat_tokens: usize,
    pub saved_tokens: usize,
    pub savings_pct: f32,
    pub active_categories: Vec<ToolCategory>,
}

/// Selected tool schemas and token telemetry for a single LLM turn.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchemaDietPlan {
    pub specs: Vec<ToolSpec>,
    pub stats: SchemaDietStats,
}

/// Estimates serialized JSON schema tokens (`byte_len / 4`).
pub fn estimate_specs_tokens(specs: &[ToolSpec]) -> usize {
    serde_json::to_string(specs)
        .map(|s| s.len() / 4)
        .unwrap_or(0)
}

/// Ultra-lean Core tool definitions (< 450 tokens total, >95% savings vs 10,231-token harnesses).
pub fn core_tool_specs(read_only: bool) -> Vec<ToolSpec> {
    let mut specs = vec![
        ToolSpec {
            name: "read_file".to_string(),
            description: "Dosya oku (isteğe bağlı satır aralığı).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "start_line": { "type": "integer" },
                    "end_line": { "type": "integer" }
                },
                "required": ["path"]
            }),
        },
        ToolSpec {
            name: "search_code".to_string(),
            description: "Regex veya metin ile hızlı kod ara.".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string" },
                    "max_results": { "type": "integer" }
                },
                "required": ["pattern"]
            }),
        },
    ];

    if !read_only {
        specs.extend([
            ToolSpec {
                name: "write_file".to_string(),
                description: "Dosya oluştur veya tamamını yaz.".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }),
            },
            ToolSpec {
                name: "edit_file".to_string(),
                description: "Dosyada tekil target bloğunu replacement ile değiştir.".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "target": { "type": "string" },
                        "replacement": { "type": "string" }
                    },
                    "required": ["path", "target", "replacement"]
                }),
            },
            ToolSpec {
                name: "run_command".to_string(),
                description: "Seatbelt kum havuzunda zsh komutu çalıştır.".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "command": { "type": "string" }
                    },
                    "required": ["command"]
                }),
            },
        ]);
    }

    specs.push(activate_tools_spec());
    specs
}

/// Meta-tool allowing the agent to lazy-load specialist categories mid-turn on demand.
pub fn activate_tools_spec() -> ToolSpec {
    ToolSpec {
        name: "activate_tools".to_string(),
        description: "Ek araç kategorilerini aç: todo, bg, memory, swarm, visual, dir.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "categories": {
                    "type": "array",
                    "items": {
                        "type": "string",
                        "enum": ["todo", "bg", "memory", "swarm", "visual", "dir"]
                    }
                }
            },
            "required": ["categories"]
        }),
    }
}

/// Builds surgical, token-conscious `ToolSpec` definitions for a single specialist category.
pub fn category_specs(category: ToolCategory, read_only: bool) -> Vec<ToolSpec> {
    match category {
        ToolCategory::Directory => vec![ToolSpec {
            name: "list_dir".to_string(),
            description: "Dizin içeriğini listele (.gitignore uyumlu).".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "max_depth": { "type": "integer" }
                },
                "required": ["path"]
            }),
        }],
        ToolCategory::TodoConfidence => vec![ToolSpec {
            name: "todo_step".to_string(),
            description: "Görev durumunu, güven yüzdesini (0-100) ve doğrulama kanıtını güncelle."
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "title": { "type": "string" },
                    "status": {
                        "type": "string",
                        "enum": ["pending", "in_progress", "completed", "blocked"]
                    },
                    "confidence": { "type": "integer" },
                    "evidence": { "type": "string" }
                },
                "required": ["id", "title", "status", "confidence"]
            }),
        }],
        ToolCategory::BackgroundTask => {
            let actions = if read_only {
                json!(["status", "list", "tail"])
            } else {
                json!(["spawn", "status", "list", "tail", "kill"])
            };
            vec![ToolSpec {
                name: "bg_task".to_string(),
                description: "Arka plan kabuk görevlerini yönet (spawn/status/list/tail/kill)."
                    .to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": actions },
                        "title": { "type": "string" },
                        "command": { "type": "string" },
                        "id": { "type": "string" },
                        "lines": { "type": "integer" }
                    },
                    "required": ["action"]
                }),
            }]
        }
        ToolCategory::SessionMemory => {
            let mut v = vec![ToolSpec {
                name: "session_search".to_string(),
                description: "Önceki oturumlarda ve proje hafızasında FTS5 araması yap."
                    .to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "limit": { "type": "integer" }
                    },
                    "required": ["query"]
                }),
            }];
            if !read_only {
                v.push(ToolSpec {
                    name: "remember_note".to_string(),
                    description: "Kalıcı proje hafızasına mimari/teknik not kaydet.".to_string(),
                    parameters: json!({
                        "type": "object",
                        "properties": {
                            "category": { "type": "string" },
                            "title": { "type": "string" },
                            "content": { "type": "string" }
                        },
                        "required": ["title", "content"]
                    }),
                });
            }
            v
        }
        ToolCategory::SwarmCoord => vec![
            ToolSpec {
                name: "swarm_broadcast".to_string(),
                description: "Sürüdeki (swarm) akran ajanlara eşzamanlı mesaj yayınla.".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "message": { "type": "string" },
                        "to": { "type": "string" }
                    },
                    "required": ["message"]
                }),
            },
            ToolSpec {
                name: "swarm_check_activity".to_string(),
                description: "Sürüdeki ajanların dosya etkinliklerini ve gelen mesajları denetle."
                    .to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "limit": { "type": "integer" }
                    }
                }),
            },
        ],
        ToolCategory::VisualDebug => vec![
            ToolSpec {
                name: "render_diagram".to_string(),
                description: "Terminal için mimari/akış diyagramı üret.".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "source": { "type": "string" },
                        "title": { "type": "string" },
                        "format": { "type": "string", "enum": ["mermaid", "ascii", "box"] }
                    },
                    "required": ["source"]
                }),
            },
            ToolSpec {
                name: "debug_tui".to_string(),
                description: "TUI düzenini, ANSI akışını veya panel durumunu incele.".to_string(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "target": { "type": "string" },
                        "inspect": { "type": "string", "enum": ["layout", "ansi", "state"] }
                    },
                    "required": ["target"]
                }),
            },
        ],
    }
}

/// Returns the complete Korkut v2.0 tool catalog (Core + all 6 specialist categories).
pub fn full_korkut_catalog_specs(read_only: bool) -> Vec<ToolSpec> {
    let mut specs = core_tool_specs(read_only);
    for &cat in ToolCategory::all() {
        specs.extend(category_specs(cat, read_only));
    }
    specs
}

/// Deterministically detects specialist tool categories implied by bilingual TR/EN prompt intent.
pub fn detect_intent_categories(prompt: &str) -> Vec<ToolCategory> {
    let lower = prompt.to_lowercase();
    let mut detected = Vec::new();

    // Directory exploration intent
    if contains_any(
        &lower,
        &[
            "list_dir",
            "dizin listele",
            "dizini listele",
            "klasör yapısı",
            "klasör ağacı",
            "dizin ağacı",
            "directory tree",
            "list directory",
            "folder structure",
        ],
    ) {
        detected.push(ToolCategory::Directory);
    }

    // Stepped Todo / Multi-step planning intent
    if contains_any(
        &lower,
        &[
            "todo",
            "adım adım",
            "adim adim",
            "adım",
            "planla",
            "görev listesi",
            "checklist",
            "roadmap",
        ],
    ) || contains_word_like(&lower, "plan")
    {
        detected.push(ToolCategory::TodoConfidence);
    }

    // Background process / watcher / dev server intent
    if contains_any(
        &lower,
        &[
            "arka plan",
            "arkaplan",
            "background",
            "bg_task",
            "izle",
            "watch",
            "server",
            "sunucu",
            "daemon",
            "dev server",
        ],
    ) {
        detected.push(ToolCategory::BackgroundTask);
    }

    // Cross-session FTS5 search & project memory intent
    if contains_any(
        &lower,
        &[
            "geçmiş",
            "gecmis",
            "önceki oturum",
            "onceki oturum",
            "hatırla",
            "hatirla",
            "session",
            "oturum ara",
            "hafıza",
            "hafiza",
            "remember",
            "daha önce",
        ],
    ) {
        detected.push(ToolCategory::SessionMemory);
    }

    // Swarm peer coordination intent
    if contains_any(
        &lower,
        &[
            "swarm",
            "sürü",
            "suru",
            "broadcast",
            "akran",
            "peer",
            "çakışma kontrol",
        ],
    ) {
        detected.push(ToolCategory::SwarmCoord);
    }

    // Visual diagram / TUI debugging intent
    if contains_any(
        &lower,
        &[
            "diyagram",
            "diagram",
            "mermaid",
            "görselleştir",
            "debug_tui",
            "tui hata",
            "render_diagram",
        ],
    ) {
        detected.push(ToolCategory::VisualDebug);
    }

    detected
}

/// Selects the minimal tool schema set for the current turn, merging already-unlocked categories
/// with prompt-inferred categories while keeping standard coding turns under 700 tokens.
pub fn select_tools_for_turn(
    prompt: &str,
    read_only: bool,
    unlocked: &HashSet<ToolCategory>,
) -> SchemaDietPlan {
    let mut active_set: HashSet<ToolCategory> = unlocked.iter().copied().collect();
    for inferred in detect_intent_categories(prompt) {
        active_set.insert(inferred);
    }

    // Deterministic category ordering matching `ToolCategory::all()`
    let mut active_categories = Vec::new();
    let mut specs = core_tool_specs(read_only);

    for &cat in ToolCategory::all() {
        if active_set.contains(&cat) {
            active_categories.push(cat);
            specs.extend(category_specs(cat, read_only));
        }
    }

    let full_catalog_count = full_korkut_catalog_specs(read_only).len();
    let active_tool_count = specs.len();
    let active_schema_tokens = estimate_specs_tokens(&specs);
    let baseline_bloat_tokens = FULL_TRADITIONAL_HARNESS_SCHEMA_TOKENS;
    let saved_tokens = baseline_bloat_tokens.saturating_sub(active_schema_tokens);
    let savings_pct = if baseline_bloat_tokens == 0 {
        0.0
    } else {
        (saved_tokens as f32 / baseline_bloat_tokens as f32) * 100.0
    };

    SchemaDietPlan {
        specs,
        stats: SchemaDietStats {
            active_tool_count,
            full_catalog_count,
            active_schema_tokens,
            baseline_bloat_tokens,
            saved_tokens,
            savings_pct,
            active_categories,
        },
    }
}

/// Parses arguments passed to the `activate_tools` meta-tool into deduplicated `ToolCategory` items.
pub fn parse_activate_tools_args(args: &Value) -> Vec<ToolCategory> {
    let mut out = Vec::new();
    let mut push_unique = |cat: ToolCategory| {
        if !out.contains(&cat) {
            out.push(cat);
        }
    };

    if let Some(arr) = args.get("categories").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                for part in s.split([',', ' ']) {
                    if let Some(cat) = ToolCategory::from_slug(part) {
                        push_unique(cat);
                    }
                }
            }
        }
    } else if let Some(single) = args
        .get("categories")
        .or_else(|| args.get("category"))
        .and_then(Value::as_str)
    {
        for part in single.split([',', ' ']) {
            if let Some(cat) = ToolCategory::from_slug(part) {
                push_unique(cat);
            }
        }
    }

    out
}

fn contains_any(haystack_lower: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack_lower.contains(n))
}

fn contains_word_like(haystack_lower: &str, word: &str) -> bool {
    haystack_lower
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|tok| tok == word || tok.starts_with(word) && tok.len() <= word.len() + 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_coding_turn_stays_under_700_tokens_and_saves_over_93_pct() {
        let unlocked = HashSet::new();
        let plan = select_tools_for_turn(
            "src/parser.rs dosyasındaki off-by-one hatasını düzelt ve cargo test çalıştır",
            false,
            &unlocked,
        );

        let names: Vec<&str> = plan.specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "read_file",
                "search_code",
                "write_file",
                "edit_file",
                "run_command",
                "activate_tools"
            ]
        );
        assert!(plan.stats.active_categories.is_empty());
        assert!(
            plan.stats.active_schema_tokens < 700,
            "Expected < 700 tokens on lean core turn, got {}",
            plan.stats.active_schema_tokens
        );
        assert!(
            plan.stats.savings_pct > 93.0,
            "Expected > 93% savings vs 10,231 baseline, got {:.2}%",
            plan.stats.savings_pct
        );
        assert_eq!(
            plan.stats.baseline_bloat_tokens,
            FULL_TRADITIONAL_HARNESS_SCHEMA_TOKENS
        );
        assert_eq!(
            plan.stats.active_schema_tokens + plan.stats.saved_tokens,
            FULL_TRADITIONAL_HARNESS_SCHEMA_TOKENS
        );
    }

    #[test]
    fn read_only_turn_excludes_mutating_core_and_memory_write_tools() {
        let mut unlocked = HashSet::new();
        unlocked.insert(ToolCategory::SessionMemory);

        let plan = select_tools_for_turn("src/lib.rs modüllerini incele", true, &unlocked);
        let names: Vec<&str> = plan.specs.iter().map(|s| s.name.as_str()).collect();

        assert!(names.contains(&"read_file"));
        assert!(names.contains(&"search_code"));
        assert!(names.contains(&"activate_tools"));
        assert!(names.contains(&"session_search"));
        assert!(!names.contains(&"write_file"));
        assert!(!names.contains(&"edit_file"));
        assert!(!names.contains(&"run_command"));
        assert!(!names.contains(&"remember_note"));
        assert!(plan.stats.active_schema_tokens < 500);
    }

    #[test]
    fn auto_unlocks_categories_from_turkish_and_english_prompts() {
        let empty = HashSet::new();

        // TodoConfidence (TR + EN)
        let p_todo = select_tools_for_turn(
            "Bu özelliği adım adım planla ve todo listesi çıkar",
            false,
            &empty,
        );
        assert!(
            p_todo
                .stats
                .active_categories
                .contains(&ToolCategory::TodoConfidence)
        );
        assert!(p_todo.specs.iter().any(|s| s.name == "todo_step"));

        // BackgroundTask (TR + EN)
        let p_bg = select_tools_for_turn(
            "Dev server'ı arka planda başlat ve logları izle",
            false,
            &empty,
        );
        assert!(
            p_bg.stats
                .active_categories
                .contains(&ToolCategory::BackgroundTask)
        );
        assert!(p_bg.specs.iter().any(|s| s.name == "bg_task"));

        // SessionMemory (TR + EN)
        let p_mem = select_tools_for_turn(
            "Önceki oturumda Seatbelt için ne karar verdiğimizi hatırla",
            false,
            &empty,
        );
        assert!(
            p_mem
                .stats
                .active_categories
                .contains(&ToolCategory::SessionMemory)
        );
        assert!(p_mem.specs.iter().any(|s| s.name == "session_search"));
        assert!(p_mem.specs.iter().any(|s| s.name == "remember_note"));

        // SwarmCoord (TR + EN)
        let p_swarm = select_tools_for_turn(
            "Swarm sürü ajanlarına broadcast mesajı gönder",
            false,
            &empty,
        );
        assert!(
            p_swarm
                .stats
                .active_categories
                .contains(&ToolCategory::SwarmCoord)
        );
        assert!(p_swarm.specs.iter().any(|s| s.name == "swarm_broadcast"));
        assert!(
            p_swarm
                .specs
                .iter()
                .any(|s| s.name == "swarm_check_activity")
        );

        // VisualDebug + Directory
        let p_vis = select_tools_for_turn(
            "Klasör ağacını incele ve mermaid mimari diyagram çiz",
            false,
            &empty,
        );
        assert!(
            p_vis
                .stats
                .active_categories
                .contains(&ToolCategory::Directory)
        );
        assert!(
            p_vis
                .stats
                .active_categories
                .contains(&ToolCategory::VisualDebug)
        );
        assert!(p_vis.specs.iter().any(|s| s.name == "list_dir"));
        assert!(p_vis.specs.iter().any(|s| s.name == "render_diagram"));
    }

    #[test]
    fn parses_activate_tools_arguments_cleanly_and_deduplicates() {
        let args = json!({
            "categories": ["todo", "bg", "memory", "swarm", "visual", "dir", "todo"]
        });
        let parsed = parse_activate_tools_args(&args);
        assert_eq!(
            parsed,
            vec![
                ToolCategory::TodoConfidence,
                ToolCategory::BackgroundTask,
                ToolCategory::SessionMemory,
                ToolCategory::SwarmCoord,
                ToolCategory::VisualDebug,
                ToolCategory::Directory,
            ]
        );

        // Also supports string fallback with Turkish aliases
        let fallback_args = json!({ "categories": "sürü, hafıza" });
        let parsed_fb = parse_activate_tools_args(&fallback_args);
        assert_eq!(
            parsed_fb,
            vec![ToolCategory::SwarmCoord, ToolCategory::SessionMemory]
        );

        // Even with ALL categories unlocked simultaneously, Korkut's entire catalog stays lean (< 1,500 tokens -> >85% savings!)
        let all_set: HashSet<ToolCategory> = parsed.into_iter().collect();
        let full_plan = select_tools_for_turn("hepsini kullan", false, &all_set);
        assert_eq!(
            full_plan.stats.active_tool_count,
            full_plan.stats.full_catalog_count
        );
        assert!(full_plan.stats.active_schema_tokens < 1_500);
    }
}
