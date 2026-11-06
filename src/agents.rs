use crate::config::KorkutConfig;
use crate::gates::{AutoPokeGuard, assess_hill_climbability};
use crate::indexer::build_repo_map;
use crate::memory::MemoryStore;
use crate::providers::{LlmResponse, ProviderClient};
use crate::router::SmartRouter;
use crate::schema_diet::select_tools_for_turn;
use crate::tools::{ToolContext, execute_tool_call};
use crate::types::{AgentRole, ChatMessage, MemoryEntry, MessageRole, TokenUsage, UiEvent};
use anyhow::Result;
use std::path::Path;

const MAX_REACT_ITERATIONS: usize = 10;

/// Builds a sharp, role-specialized bilingual (Turkish + English technical precision) system prompt
/// grounded with the live workspace symbol map and persistent SQLite FTS5 memories.
pub fn system_prompt_for_role(
    role: AgentRole,
    workspace: &Path,
    repo_map_snippet: Option<&str>,
    memories_snippet: Option<&str>,
) -> String {
    let persona_directive = match role {
        AgentRole::Architect => {
            r#"Sen **Korkut Terminal Baş Mimarı (Principal Systems Architect)** rolündesin.
Uzmanlık Alanın:
- Modüler sistem tasarımı, veri akışı kontratları, eşzamanlılık (concurrency) garantileri ve hata sınırları.
- Büyük ve karmaşık hedefleri çakışmasız, bağımsız ve doğrulanabilir alt görevlere ayırmak.
- Her tasarım kararında ödünleşimleri (trade-offs), uç durumları (edge cases) ve geriye dönük uyumluluğu somut dosya/sembol referanslarıyla gerekçelendirmek.
Çalışma İlkelerin:
- Varsayım yapmadan önce depo sembol haritasını ve ilgili kaynak dosyalarını incele.
- Gereksiz soyutlama katmanlarından kaçın; yalın, sağlam ve bakımı kolay mimariler kur."#
        }
        AgentRole::Coder => {
            r#"Sen **Korkut Terminal Kodlayıcısı (Principal Implementation Engineer)** rolündesin.
Uzmanlık Alanın:
- Cerrahi hassasiyette, minimal, idiyomatik ve sıfır uyarılı (zero-warning) üretim kalitesinde kod yazmak.
- Mevcut modül imzalarını, tipleri, hata yönetimini ve kod stilini bozmadan değişiklik uygulamak.
Çalışma İlkelerin:
- Bir dosyayı düzenlemeden önce mutlaka hedef bölgeyi oku ve mevcut kontratları doğrula.
- Spekülatif veya istenmeyen yan değişiklikler yapma; yalnızca problemi kökten çözen temiz kodu yaz.
- Değişiklik sonrasında derleyici / test araçlarıyla doğrulama yaparak sonucu dürüstçe raporla."#
        }
        AgentRole::Sentinel => {
            r#"Sen **Korkut Terminal Güvenlik Denetçisi (Principal Security & Sandbox Auditor — Sentinel)** rolündesin.
Uzmanlık Alanın:
- Tehdit modelleme, komut/SQL/path enjeksiyonu, gizli anahtar (secret/credential) sızıntıları, TOCTOU yarış durumları ve yetki yükseltme (privilege escalation) analizi.
- macOS Seatbelt (`sandbox-exec`) sınırları, ağ/dosya sistemi izolasyonu ve kimlik doğrulama akışlarının denetimi.
Çalışma İlkelerin:
- Varsayılan olarak salt-okunur (read-only) denetim yap; bulguları önem derecesine (Kritik / Yüksek / Orta / Düşük) göre sınıflandır.
- Her bulguyu tam `dosya:satır` referansı, somut istismar senaryosu ve net düzeltme önerisiyle belgele."#
        }
        AgentRole::Scout => {
            r#"Sen **Korkut Terminal Kod Araştırmacısı (Fast Codebase Reconnaissance Specialist — Scout)** rolündesin.
Uzmanlık Alanın:
- Salt-okunur (read-only) ultra hızlı kod tabanı keşfi, sembol/çağrı grafiği takibi ve bağımlılık haritalama.
- Minimum araç çağrısıyla en yüksek sinyalli özetleri ve tam `dosya:satır` konumlarını çıkarmak.
Çalışma İlkelerin:
- Dosyaları asla değiştirme; hızlı arama ve okuma araçlarını kullanarak doğrudan sorulan mimari/kod sorusunu yanıtla.
- Gereksiz dolgu cümleleri kurma; bulguları taranabilir başlıklar ve kesin kod referanslarıyla sun."#
        }
        AgentRole::Verifier => {
            r#"Sen **Korkut Terminal Test ve Doğrulama Uzmanı (Principal Verification & QA Engineer — Verifier)** rolündesin.
Uzmanlık Alanın:
- Derleyici kontrolleri, birim/entegrasyon testleri, uç durum (edge-case) senaryoları ve regresyon avcılığı.
- Hata çıktılarından kök neden (root-cause) analizi yapmak ve eksik test kapsamını tamamlamak.
Çalışma İlkelerin:
- Test veya derleme sonuçlarını asla yumuşatma (zero sugarcoating); çalıştırılan komutları ve gerçek çıktıları net biçimde raporla.
- Sınır değerleri, hatalı girdileri, eşzamanlılık durumlarını ve geri dönüş yollarını kanıtlayan deterministik testler üret."#
        }
    };

    let mut prompt = format!(
        "{persona_directive}\n\n\
## Çalışma Ortamı ve Güvenlik Kuralları (Workspace & Sandbox)\n\
- Aktif Rol: `{title}` (`{slug}`)\n\
- Çalışma Dizini (Workspace): `{ws}`\n\
- Çekirdek İzolasyonu: Korkut Terminal süreçleri macOS Seatbelt güvenlik sınırları altında çalışır. \
Kullanıcı erişim kontrollerini veya sandbox sınırlarını aşmaya çalışma; `~/.ssh`, `~/.aws` gibi hassas dizinlere dokunma.\n\
- Dil ve Üslup: Kullanıcı İngilizce yazmadığı sürece akıcı, net ve teknik açıdan kusursuz Türkçe yanıt ver.",
        title = role.title_tr(),
        slug = role.slug(),
        ws = workspace.display(),
    );

    if let Some(map) = repo_map_snippet.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\n## Depo Sembol Haritası (Repo Symbol Map)\n```\n");
        prompt.push_str(map);
        prompt.push_str("\n```");
    }

    if let Some(mem) = memories_snippet.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\n## Kalıcı Proje Hafızası (SQLite FTS5 Memories)\n");
        prompt.push_str(mem);
    }

    prompt
}

/// Executes a complete specialist ReAct turn (up to 10 tool-calling iterations) with dynamic
/// repo-map + FTS5 memory grounding and aggregated token/cost accounting.
pub async fn run_agent_turn(
    role: AgentRole,
    config: &KorkutConfig,
    client: &ProviderClient,
    history: &mut Vec<ChatMessage>,
    user_prompt: &str,
    tool_ctx: &ToolContext,
    memory: Option<&MemoryStore>,
) -> Result<LlmResponse> {
    // 1. Build low-token structural repo map snippet
    let repo_map_snippet = build_repo_map(&tool_ctx.workspace, 60)
        .ok()
        .map(|m| m.formatted_map)
        .filter(|s| !s.trim().is_empty());

    // 2. Query offline SQLite FTS5 memory for relevant project context
    let memories_snippet = memory.and_then(|store| {
        let mut entries = store
            .search(Some(&tool_ctx.workspace), user_prompt, 5)
            .unwrap_or_default();
        if entries.is_empty() {
            entries = store
                .recent(Some(&tool_ctx.workspace), 3)
                .unwrap_or_default();
        }
        format_memories_snippet(&entries)
    });

    // 3. Inject or dynamically refresh the leading System message + Hill-Climbability Gate
    let hill = assess_hill_climbability(user_prompt);
    let mut sys_prompt = system_prompt_for_role(
        role,
        &tool_ctx.workspace,
        repo_map_snippet.as_deref(),
        memories_snippet.as_deref(),
    );
    sys_prompt.push_str(&format!(
        "\n\n## Dinamik Araç Şema Diyeti ve Kalite Kapıları\n\
         - Uzman Araçlar: Çekirdek araçlar dışında `todo`, `bg`, `memory`, `swarm`, `visual`, `dir` kategorilerine ihtiyaç duyduğunda `activate_tools` aracını çağırarak şemalarını anında açabilirsin.\n\
         - Güven Basamağı (`todo_step`): Bir görevi `completed` işaretlemek için en az %80 güven ve somut test/komut doğrulama kanıtı (`evidence`) zorunludur.\n\
         - Hedef Netlik Analizi: {}",
        hill.summary_tr
    ));
    if history
        .first()
        .is_some_and(|m| m.role == MessageRole::System)
    {
        history[0] = ChatMessage::system(sys_prompt);
    } else {
        history.insert(0, ChatMessage::system(sys_prompt));
    }

    // 4. Append user prompt turn
    if !user_prompt.trim().is_empty() || history.len() == 1 {
        history.push(ChatMessage::user(user_prompt));
    }

    // 5. Select model and initialize Auto-Poke persistence guard
    let read_only = matches!(role, AgentRole::Scout | AgentRole::Sentinel);
    let selected_model = SmartRouter::select_model(config, user_prompt, role);
    let mut auto_poke = AutoPokeGuard::new(2);

    let mut aggregated_usage = TokenUsage::default();

    // 6. Execute bounded ReAct tool-calling loop with lazy Schema Diet & SwarmBus inbox
    for _iteration in 0..MAX_REACT_ITERATIONS {
        if let Some(bus) = &tool_ctx.swarm_bus {
            let notices = bus.drain_inbox_notices_tr(&tool_ctx.agent_codename);
            if !notices.is_empty() {
                history.push(ChatMessage::user(format!(
                    "[Sürü Koordinasyon Bildirimi]\n{}",
                    notices.join("\n")
                )));
            }
        }

        let diet_plan = {
            let unlocked = tool_ctx.unlocked_categories.read();
            select_tools_for_turn(user_prompt, read_only, &unlocked)
        };
        if let Some(tx) = &tool_ctx.event_tx {
            let _ = tx.send(UiEvent::SchemaDietUpdated(diet_plan.stats.clone()));
        }

        let step_resp = client
            .complete_streaming(
                config,
                &selected_model,
                history,
                &diet_plan.specs,
                tool_ctx.event_tx.clone(),
            )
            .await?;

        accumulate_usage(&mut aggregated_usage, &step_resp.usage);

        if step_resp.tool_calls.is_empty() {
            let maybe_poke = {
                let board = tool_ctx.todo_board.read();
                auto_poke.check_premature_exit(&board, false)
            };
            if let Some(poke_msg) = maybe_poke {
                if let Some(tx) = &tool_ctx.event_tx {
                    let _ = tx.send(UiEvent::SystemNotice(poke_msg.clone()));
                }
                history.push(ChatMessage::assistant(
                    step_resp.content.clone(),
                    Vec::new(),
                ));
                history.push(ChatMessage::user(poke_msg));
                continue;
            }

            history.push(ChatMessage::assistant(
                step_resp.content.clone(),
                Vec::new(),
            ));
            return Ok(LlmResponse {
                content: step_resp.content,
                tool_calls: Vec::new(),
                usage: aggregated_usage,
                model: step_resp.model,
            });
        }

        // Record assistant tool_calls turn and execute each requested tool in order
        history.push(ChatMessage::assistant(
            step_resp.content.clone(),
            step_resp.tool_calls.clone(),
        ));

        for call in &step_resp.tool_calls {
            let result = execute_tool_call(call, tool_ctx, role).await;
            let formatted_output = if result.is_error && !result.content.starts_with("[ERROR]") {
                format!("[ERROR] {}", result.content)
            } else {
                result.content
            };
            history.push(ChatMessage::tool(result.tool_call_id, formatted_output));
        }
    }

    // 7. Graceful synthesis turn if all 10 ReAct steps invoked tools
    history.push(ChatMessage::user(
        "Araç çağrısı sınırına ulaşıldı. Şimdiye kadar topladığın bulguları ve yaptığın değişiklikleri net biçimde özetle.",
    ));
    let summary_resp = client
        .complete_streaming(
            config,
            &selected_model,
            history,
            &[],
            tool_ctx.event_tx.clone(),
        )
        .await?;

    accumulate_usage(&mut aggregated_usage, &summary_resp.usage);
    history.push(ChatMessage::assistant(
        summary_resp.content.clone(),
        Vec::new(),
    ));

    Ok(LlmResponse {
        content: summary_resp.content,
        tool_calls: Vec::new(),
        usage: aggregated_usage,
        model: summary_resp.model,
    })
}

fn accumulate_usage(total: &mut TokenUsage, step: &TokenUsage) {
    total.input_tokens += step.input_tokens;
    total.output_tokens += step.output_tokens;
    total.estimated_cost_usd += step.estimated_cost_usd;
}

fn format_memories_snippet(entries: &[MemoryEntry]) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let mut lines = Vec::with_capacity(entries.len());
    for entry in entries {
        let snippet: String = entry.content.chars().take(280).collect();
        lines.push(format!(
            "- **[{}] {}**: {}",
            entry.category, entry.title, snippet
        ));
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_distinct_prompts_for_all_five_roles_with_grounding() {
        let ws = Path::new("/Users/dev/proje");
        for &role in AgentRole::all() {
            let prompt = system_prompt_for_role(
                role,
                ws,
                Some("src/main.rs:\n  L1: fn main()"),
                Some("- **[security] Seatbelt**: Aktif"),
            );
            assert!(prompt.contains(role.title_tr()));
            assert!(prompt.contains(role.slug()));
            assert!(prompt.contains("/Users/dev/proje"));
            assert!(prompt.contains("src/main.rs:"));
            assert!(prompt.contains("Seatbelt"));
        }
    }
}
