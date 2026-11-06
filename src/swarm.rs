use crate::agents::{run_agent_turn, system_prompt_for_role};
use crate::config::KorkutConfig;
use crate::daemon::codename_for_index;
use crate::gates::SteppedTodoBoard;
use crate::indexer::build_repo_map;
use crate::memory::MemoryStore;
use crate::providers::ProviderClient;
use crate::router::SmartRouter;
use crate::schema_diet::ToolCategory;
use crate::swarm_bus::SwarmBus;
use crate::tools::ToolContext;
use crate::types::{
    AgentRole, ChatMessage, SwarmTaskOutcome, SwarmTaskSpec, SwarmWorkerState, SwarmWorkerStatus,
    UiEvent, WorktreeInfo,
};
use crate::worktree::WorktreeManager;
use anyhow::Result;
use futures_util::future::join_all;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};

const MAX_SWARM_TASKS: usize = 4;

struct WorkerExecutionResult {
    idx: usize,
    task: SwarmTaskSpec,
    worktree: Option<WorktreeInfo>,
    diff: Option<String>,
    agent_output: Result<String>,
}

/// Orchestrates a bounded (depth = 1, 2–4 parallel workers) multi-agent Swarm over isolated Git worktrees.
pub async fn run_swarm_goal(
    goal: &str,
    config: &KorkutConfig,
    client: &ProviderClient,
    base_tool_ctx: &ToolContext,
    memory: Option<&MemoryStore>,
) -> Result<(String, Vec<SwarmTaskOutcome>)> {
    emit_ui(
        &base_tool_ctx.event_tx,
        UiEvent::SystemNotice("🐝 Baş Mimar hedefi paralel sürü görevlerine ayrıştırıyor...".to_string()),
    );

    // Step 1: Architect decomposes `goal` into 2–4 bounded parallel tasks
    let repo_map_snippet = build_repo_map(&base_tool_ctx.workspace, 60)
        .ok()
        .map(|m| m.formatted_map)
        .filter(|s| !s.trim().is_empty());

    let mem_snippet = memory.and_then(|m| {
        let hits = m
            .search(Some(&base_tool_ctx.workspace), goal, 4)
            .unwrap_or_default();
        if hits.is_empty() {
            None
        } else {
            Some(
                hits.iter()
                    .map(|e| format!("- [{}] {}: {}", e.category, e.title, e.content))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        }
    });

    let arch_sys = system_prompt_for_role(
        AgentRole::Architect,
        &base_tool_ctx.workspace,
        repo_map_snippet.as_deref(),
        mem_snippet.as_deref(),
    );

    let decomposition_prompt = format!(
        "Aşağıdaki kullanıcı hedefini paralel çalışabilecek **2 ile 4 arası** uzman alt göreve ayır \
(Derinlik = 1; alt ajanlar yeni sürü başlatamaz). \
Dosya değiştirecek görevlerin (`mutates_files: true`) birbiriyle çakışmayan farklı dosya/modüllere odaklanmasına dikkat et.\n\n\
Kullanılabilir roller (`role`): `\"Scout\"`, `\"Coder\"`, `\"Sentinel\"`, `\"Verifier\"`, `\"Architect\"`.\n\
YALNIZCA geçerli bir JSON dizisi döndür:\n\
```json\n\
[\n  {{\n    \"id\": \"worker-1\",\n    \"role\": \"Scout\",\n    \"title\": \"Kısa görev başlığı\",\n    \"instructions\": \"Net ve kendi kendine yeten teknik talimatlar\",\n    \"mutates_files\": false\n  }}\n]\n\
```\n\n\
HEDEF:\n{goal}"
    );

    let arch_model = SmartRouter::select_model(config, goal, AgentRole::Architect);
    let plan_messages = vec![
        ChatMessage::system(arch_sys),
        ChatMessage::user(decomposition_prompt),
    ];

    let plan_resp = client
        .complete_streaming(config, &arch_model, &plan_messages, &[], None)
        .await?;

    emit_ui(
        &base_tool_ctx.event_tx,
        UiEvent::StreamDone {
            full_text: String::new(),
            usage: plan_resp.usage.clone(),
            model_used: plan_resp.model.clone(),
        },
    );

    let tasks = parse_swarm_plan_json(&plan_resp.content, goal);

    // Step 2: Initialize worker status board (`Queued`) with mythological codenames and shared SwarmBus
    let swarm_bus = SwarmBus::new();
    let initial_statuses: Vec<SwarmWorkerStatus> = tasks
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            let (codename, emoji) = codename_for_index(idx);
            SwarmWorkerStatus {
                worker_id: format!("{emoji} {codename} ({})", t.id),
                role: t.role,
                task_title: t.title.clone(),
                worktree_path: None,
                state: SwarmWorkerState::Queued,
                detail: format!("{emoji} {codename} · Sırada bekliyor"),
            }
        })
        .collect();

    let statuses = Arc::new(Mutex::new(initial_statuses.clone()));
    emit_ui(
        &base_tool_ctx.event_tx,
        UiEvent::SwarmStatusUpdate(initial_statuses),
    );

    // Step 3: Launch workers concurrently (isolated Git worktrees + APFS CoW target cache for mutating tasks)
    let repo_has_commits = WorktreeManager::new(base_tool_ctx.workspace.clone()).has_commits();

    let worker_futures = tasks.iter().cloned().enumerate().map(|(idx, task)| {
        let statuses_ref = Arc::clone(&statuses);
        let cfg = config.clone();
        let cli = client.clone();
        let base_ctx = base_tool_ctx.clone();
        let mem_clone = memory.cloned();
        let bus_clone = swarm_bus.clone();
        let overall_goal = goal.to_string();
        let (codename, emoji) = codename_for_index(idx);

        async move {
            let wt_mgr = WorktreeManager::new(base_ctx.workspace.clone());
            let mut worktree_opt: Option<WorktreeInfo> = None;

            // Provision isolated Git worktree if task mutates files and repo has at least one commit
            if task.mutates_files && repo_has_commits {
                match wt_mgr.create_worker_worktree(&task.id, &task.title) {
                    Ok(wt_info) => {
                        update_and_broadcast_status(
                            &statuses_ref,
                            idx,
                            SwarmWorkerState::Running,
                            Some(wt_info.path.clone()),
                            format!("{emoji} {codename} · İzole worktree + APFS CoW ({})", wt_info.branch),
                            &base_ctx.event_tx,
                        )
                        .await;
                        worktree_opt = Some(wt_info);
                    }
                    Err(wt_err) => {
                        let msg = format!("Worktree oluşturulamadı: {wt_err}");
                        update_and_broadcast_status(
                            &statuses_ref,
                            idx,
                            SwarmWorkerState::Failed,
                            None,
                            msg.clone(),
                            &base_ctx.event_tx,
                        )
                        .await;
                        return WorkerExecutionResult {
                            idx,
                            task,
                            worktree: None,
                            diff: None,
                            agent_output: Err(anyhow::anyhow!(msg)),
                        };
                    }
                }
            } else {
                update_and_broadcast_status(
                    &statuses_ref,
                    idx,
                    SwarmWorkerState::Running,
                    None,
                    format!("{emoji} {codename} · {} görevini yürütüyor", task.role.title_tr()),
                    &base_ctx.event_tx,
                )
                .await;
            }

            let target_workspace = worktree_opt
                .as_ref()
                .map(|w| w.path.clone())
                .unwrap_or_else(|| base_ctx.workspace.clone());

            // Forward tool & approval events to TUI without interleaving parallel token deltas
            let worker_event_tx = spawn_swarm_event_forwarder(base_ctx.event_tx.clone());
            let mut initial_unlocked = HashSet::new();
            initial_unlocked.insert(ToolCategory::SwarmCoord);
            initial_unlocked.insert(ToolCategory::TodoConfidence);

            let worker_ctx = ToolContext {
                workspace: target_workspace,
                sandbox_policy: base_ctx.sandbox_policy,
                event_tx: worker_event_tx,
                approved_prefixes: Arc::clone(&base_ctx.approved_prefixes),
                unlocked_categories: Arc::new(parking_lot::RwLock::new(initial_unlocked)),
                todo_board: Arc::new(parking_lot::RwLock::new(SteppedTodoBoard::new())),
                bg_tasks: base_ctx.bg_tasks.clone(),
                swarm_bus: Some(bus_clone),
                memory: mem_clone.clone(),
                agent_codename: codename.to_string(),
                agent_emoji: emoji.to_string(),
            };

            let worker_prompt = format!(
                "## Üst Sürü Hedefi (Swarm Goal)\n{overall_goal}\n\n\
## Senin Uzman Görevin ({emoji} {codename} · {id} — {title})\n\
{instructions}\n\n\
Not: Yaprak (leaf) uzman ajansın (Derinlik = 1). Sürü koordinasyon araçları (`swarm_broadcast`, `swarm_check_activity`) ve `todo_step` aktiftir. Görevini doğrudan tamamla ve yaptığın işlemleri net bir özetle raporla.",
                id = task.id,
                title = task.title,
                instructions = task.instructions,
            );

            let mut worker_history: Vec<ChatMessage> = Vec::new();
            let turn_res = run_agent_turn(
                task.role,
                &cfg,
                &cli,
                &mut worker_history,
                &worker_prompt,
                &worker_ctx,
                mem_clone.as_ref(),
            )
            .await;

            update_and_broadcast_status(
                &statuses_ref,
                idx,
                SwarmWorkerState::Verifying,
                worktree_opt.as_ref().map(|w| w.path.clone()),
                "Çıktılar ve farklar (diff) doğrulanıyor...".to_string(),
                &base_ctx.event_tx,
            )
            .await;

            let diff = worktree_opt
                .as_ref()
                .and_then(|wt| wt_mgr.diff_worktree(wt).ok())
                .filter(|d| !d.trim().is_empty());

            WorkerExecutionResult {
                idx,
                task,
                worktree: worktree_opt,
                diff,
                agent_output: turn_res.map(|r| r.content),
            }
        }
    });

    let mut raw_results = join_all(worker_futures).await;
    raw_results.sort_by_key(|r| r.idx);

    // Sequential conflict-free merge & cleanup phase
    let wt_mgr = WorktreeManager::new(base_tool_ctx.workspace.clone());
    let mut outcomes: Vec<SwarmTaskOutcome> = Vec::with_capacity(raw_results.len());

    for res in raw_results {
        match (res.agent_output, res.worktree) {
            (Ok(summary), Some(wt_info)) => {
                let (merged, succeeded, final_state, detail, final_summary) =
                    match wt_mgr.merge_worktree(&wt_info) {
                        Ok(merge_note) => {
                            let d = if merge_note.trim().is_empty() {
                                "İzole worktree ana çalışma alanına birleştirildi".to_string()
                            } else {
                                merge_note.trim().to_string()
                            };
                            (true, true, SwarmWorkerState::Merged, d, summary)
                        }
                        Err(merge_err) => {
                            let d = format!("Birleştirme çakışması (merge error): {merge_err}");
                            let combined = format!("{summary}\n\n⚠ **Birleştirme Hatası**: {merge_err}");
                            (false, false, SwarmWorkerState::Failed, d, combined)
                        }
                    };

                let _ = wt_mgr.remove_worktree(&wt_info);
                update_and_broadcast_status(
                    &statuses,
                    res.idx,
                    final_state,
                    None,
                    detail,
                    &base_tool_ctx.event_tx,
                )
                .await;

                outcomes.push(SwarmTaskOutcome {
                    task_id: res.task.id,
                    role: res.task.role,
                    title: res.task.title,
                    summary: final_summary,
                    diff: res.diff,
                    merged,
                    succeeded,
                });
            }
            (Ok(summary), None) => {
                update_and_broadcast_status(
                    &statuses,
                    res.idx,
                    SwarmWorkerState::Merged,
                    None,
                    "Tamamlandı".to_string(),
                    &base_tool_ctx.event_tx,
                )
                .await;

                outcomes.push(SwarmTaskOutcome {
                    task_id: res.task.id,
                    role: res.task.role,
                    title: res.task.title,
                    summary,
                    diff: res.diff,
                    merged: false,
                    succeeded: true,
                });
            }
            (Err(err), wt_opt) => {
                if let Some(wt_info) = wt_opt {
                    let _ = wt_mgr.remove_worktree(&wt_info);
                }
                let err_text = err.to_string();
                update_and_broadcast_status(
                    &statuses,
                    res.idx,
                    SwarmWorkerState::Failed,
                    None,
                    format!("Hata: {}", truncate_detail(&err_text, 90)),
                    &base_tool_ctx.event_tx,
                )
                .await;

                outcomes.push(SwarmTaskOutcome {
                    task_id: res.task.id,
                    role: res.task.role,
                    title: res.task.title,
                    summary: format!("Görev başarısız oldu: {err_text}"),
                    diff: res.diff,
                    merged: false,
                    succeeded: false,
                });
            }
        }
    }

    // Step 4: Synthesize crisp final summary, store concise memory, and emit SwarmCompleted
    let final_summary = synthesize_swarm_summary(goal, &outcomes);

    if let Some(mem) = memory
        && outcomes.iter().any(|o| o.succeeded)
    {
        let title_snip: String = goal.chars().take(80).collect();
        let ok_count = outcomes.iter().filter(|o| o.succeeded).count();
        let brief = format!(
            "{}/{} sürü görevi tamamlandı: {}",
            ok_count,
            outcomes.len(),
            outcomes
                .iter()
                .map(|o| format!("{} ({})", o.title, o.role.title_tr()))
                .collect::<Vec<_>>()
                .join(", ")
        );
        let _ = mem.remember(&base_tool_ctx.workspace, "swarm", &title_snip, &brief);
    }

    emit_ui(
        &base_tool_ctx.event_tx,
        UiEvent::SwarmCompleted {
            summary: final_summary.clone(),
            outcomes: outcomes.clone(),
        },
    );

    Ok((final_summary, outcomes))
}

/// Resiliently parses an Architect's Swarm plan response (fenced JSON, raw JSON array,
/// `{ "tasks": [...] }` wrapper, or prose fallback) into 1..=4 `SwarmTaskSpec` items.
pub fn parse_swarm_plan_json(raw: &str, fallback_goal: &str) -> Vec<SwarmTaskSpec> {
    if let Some(json_candidate) = extract_json_candidate(raw)
        && let Ok(val) = serde_json::from_str::<Value>(&json_candidate)
    {
        let arr_opt = if let Some(arr) = val.as_array() {
            Some(arr)
        } else {
            val.get("tasks")
                .or_else(|| val.get("plan"))
                .and_then(Value::as_array)
        };

        if let Some(arr) = arr_opt {
            let mut parsed = Vec::new();
            for (idx, item) in arr.iter().take(MAX_SWARM_TASKS).enumerate() {
                if let Some(spec) = parse_single_task_value(item, idx + 1) {
                    parsed.push(spec);
                }
            }
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }

    // Resilient single-task fallback when a model emits plain prose instead of JSON
    let lower = fallback_goal.to_lowercase();
    let is_read_only_query = lower.contains("açıkla")
        || lower.contains("explain")
        || lower.contains("listele")
        || lower.contains("araştır")
        || lower.contains("denetle")
        || lower.contains("audit");
    let role = if lower.contains("güvenlik") || lower.contains("security") || lower.contains("audit")
    {
        AgentRole::Sentinel
    } else if is_read_only_query {
        AgentRole::Scout
    } else {
        AgentRole::Coder
    };

    let short_title: String = fallback_goal
        .lines()
        .next()
        .unwrap_or("Sürü Görevi")
        .chars()
        .take(56)
        .collect();

    vec![SwarmTaskSpec {
        id: "worker-1".to_string(),
        role,
        title: if short_title.trim().is_empty() {
            "Sürü Görevi".to_string()
        } else {
            short_title.trim().to_string()
        },
        instructions: fallback_goal.to_string(),
        mutates_files: !matches!(role, AgentRole::Scout | AgentRole::Sentinel),
    }]
}

fn parse_single_task_value(item: &Value, index_1: usize) -> Option<SwarmTaskSpec> {
    let obj = item.as_object()?;

    let role_str = obj
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("coder");
    let role = AgentRole::from_slug(role_str).unwrap_or(AgentRole::Coder);

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(sanitize_worker_id)
        .unwrap_or_else(|| format!("worker-{index_1}"));

    let title = obj
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{} Görevi #{index_1}", role.title_tr()));

    let instructions = obj
        .get("instructions")
        .or_else(|| obj.get("description"))
        .or_else(|| obj.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();

    // Scout and Sentinel use read-only tool specs in `agents.rs`, so they never mutate files
    let mutates_files = if matches!(role, AgentRole::Scout | AgentRole::Sentinel) {
        false
    } else {
        obj.get("mutates_files")
            .and_then(Value::as_bool)
            .unwrap_or(role == AgentRole::Coder)
    };

    Some(SwarmTaskSpec {
        id,
        role,
        title,
        instructions,
        mutates_files,
    })
}

fn sanitize_worker_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() {
        "worker".to_string()
    } else {
        trimmed.to_string()
    }
}

fn extract_json_candidate(raw: &str) -> Option<String> {
    // 1. Check ```json ... ``` or ``` ... ``` fenced blocks
    if let Some(fence_start) = raw.find("```") {
        let after_ticks = &raw[fence_start + 3..];
        if let Some(nl) = after_ticks.find('\n') {
            let body = &after_ticks[nl + 1..];
            if let Some(fence_end) = body.find("```") {
                let candidate = body[..fence_end].trim();
                if !candidate.is_empty() {
                    return Some(candidate.to_string());
                }
            }
        }
    }

    // 2. Locate outermost `[` ... `]` array
    if let (Some(start), Some(end)) = (raw.find('['), raw.rfind(']'))
        && end > start
    {
        return Some(raw[start..=end].to_string());
    }

    // 3. Locate outermost `{` ... `}` object
    if let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}'))
        && end > start
    {
        return Some(raw[start..=end].to_string());
    }

    None
}

fn spawn_swarm_event_forwarder(
    parent_tx: Option<mpsc::UnboundedSender<UiEvent>>,
) -> Option<mpsc::UnboundedSender<UiEvent>> {
    let parent = parent_tx?;
    let (tx, mut rx) = mpsc::unbounded_channel::<UiEvent>();
    tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            match ev {
                // Suppress interleaved per-token deltas from concurrent workers
                UiEvent::StreamDelta(_) | UiEvent::StreamReasoning(_) | UiEvent::StreamError(_) => {}
                // Forward token/cost usage telemetry without pushing raw text into the shared chat buffer
                UiEvent::StreamDone {
                    usage, model_used, ..
                } => {
                    let _ = parent.send(UiEvent::StreamDone {
                        full_text: String::new(),
                        usage,
                        model_used,
                    });
                }
                important => {
                    let _ = parent.send(important);
                }
            }
        }
    });
    Some(tx)
}

async fn update_and_broadcast_status(
    statuses: &Arc<Mutex<Vec<SwarmWorkerStatus>>>,
    idx: usize,
    new_state: SwarmWorkerState,
    worktree_path: Option<std::path::PathBuf>,
    detail: String,
    event_tx: &Option<mpsc::UnboundedSender<UiEvent>>,
) {
    let snapshot = {
        let mut guard = statuses.lock().await;
        if let Some(slot) = guard.get_mut(idx) {
            slot.state = new_state;
            slot.worktree_path = worktree_path;
            slot.detail = detail;
        }
        guard.clone()
    };
    emit_ui(event_tx, UiEvent::SwarmStatusUpdate(snapshot));
}

fn synthesize_swarm_summary(goal: &str, outcomes: &[SwarmTaskOutcome]) -> String {
    let total = outcomes.len();
    let succeeded = outcomes.iter().filter(|o| o.succeeded).count();
    let merged = outcomes.iter().filter(|o| o.merged).count();

    let mut out = format!(
        "### 🐝 Korkut Sürü (Swarm) Sonuç Raporu\n\
- **Hedef**: {goal}\n\
- **Durum**: {succeeded}/{total} uzman görev başarılı ({merged} izole Git worktree birleştirildi)\n\n"
    );

    for item in outcomes {
        let badge = if item.succeeded {
            if item.merged {
                "✅ BİRLEŞTİRİLDİ"
            } else {
                "✅ TAMAMLANDI"
            }
        } else {
            "❌ BAŞARISIZ"
        };

        out.push_str(&format!(
            "#### {} — `{}` ({}) [{}]\n{}\n\n",
            item.title,
            item.task_id,
            item.role.title_tr(),
            badge,
            item.summary.trim()
        ));
    }

    out.trim_end().to_string()
}

fn truncate_detail(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max_chars.saturating_sub(3)).collect();
    t.push_str("...");
    t
}

fn emit_ui(tx: &Option<mpsc::UnboundedSender<UiEvent>>, ev: UiEvent) {
    if let Some(sender) = tx {
        let _ = sender.send(ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_json_swarm_plan_and_caps_at_four_tasks() {
        let architect_output = r#"
Hedefi inceledim, aşağıdaki paralel görev planını öneriyorum:

```json
[
  {
    "id": "w1",
    "role": "scout",
    "title": "Sembol analizi",
    "instructions": "src/ içindeki modülleri tara",
    "mutates_files": true
  },
  {
    "id": "w2",
    "role": "Coder",
    "title": "Hata düzeltmesi",
    "instructions": "Parser hatasını gider",
    "mutates_files": true
  },
  {
    "id": "w3",
    "role": "guvenlik",
    "title": "Seatbelt denetimi",
    "instructions": "Profil kurallarını denetle",
    "mutates_files": false
  },
  {
    "id": "w4",
    "role": "verifier",
    "title": "Birim testleri",
    "instructions": "cargo test çalıştır",
    "mutates_files": false
  },
  {
    "id": "w5",
    "role": "coder",
    "title": "Fazla görev kırpılmalı",
    "instructions": "5. görev",
    "mutates_files": true
  }
]
```
"#;

        let plan = parse_swarm_plan_json(architect_output, "Hedef");
        assert_eq!(plan.len(), 4);
        assert_eq!(plan[0].role, AgentRole::Scout);
        // Scout must be forced read-only (`mutates_files == false`) even if LLM wrote `true`!
        assert!(!plan[0].mutates_files);
        assert_eq!(plan[1].role, AgentRole::Coder);
        assert!(plan[1].mutates_files);
        assert_eq!(plan[2].role, AgentRole::Sentinel);
        assert!(!plan[2].mutates_files);
        assert_eq!(plan[3].role, AgentRole::Verifier);
    }

    #[test]
    fn parses_wrapped_object_and_falls_back_gracefully_on_plain_prose() {
        let wrapped = r#"{"tasks":[{"id":"t1","role":"kodlayici","title":"Modül yaz","instructions":"src/foo.rs oluştur"}]}"#;
        let p1 = parse_swarm_plan_json(wrapped, "Modül yaz");
        assert_eq!(p1.len(), 1);
        assert_eq!(p1[0].role, AgentRole::Coder);
        assert!(p1[0].mutates_files);

        // Prose fallback (no JSON at all)
        let prose = "Bu görev için doğrudan güvenlik denetimi yapılmalıdır.";
        let fallback = parse_swarm_plan_json(prose, "Güvenlik audit kontrolü yap");
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].id, "worker-1");
        assert_eq!(fallback[0].role, AgentRole::Sentinel);
        assert!(!fallback[0].mutates_files);
    }
}
