use crate::config::KorkutConfig;
use crate::gates::{QuotaFailoverRouter, is_quota_or_rate_limit_error};
use crate::router::SmartRouter;
use crate::types::{
    ChatMessage, MessageRole, ProviderKind, TokenUsage, ToolCall, ToolSpec, UiEvent,
};
use anyhow::{Result, anyhow};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct LlmResponse {
    pub content: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: TokenUsage,
    pub model: String,
}

#[derive(Clone)]
pub struct ProviderClient {
    http: reqwest::Client,
}

impl Default for ProviderClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderClient {
    pub fn new() -> Self {
        // Zero telemetry headers, zero external analytics, pure rustls TLS
        let http = reqwest::Client::builder()
            .user_agent("korkut-terminal/2.0.0")
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_default();
        Self { http }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Probes local Ollama daemon (`/api/tags`) with a fast 1.5s timeout and returns installed model names.
    pub async fn probe_ollama_models(&self, base_url: &str) -> Vec<String> {
        let url = format!("{}/api/tags", base_url.trim_end_matches('/'));
        let resp = match self
            .http
            .get(&url)
            .timeout(Duration::from_millis(1500))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => return Vec::new(),
        };

        let Ok(body) = resp.text().await else {
            return Vec::new();
        };
        parse_ollama_tags_json(&body)
    }

    /// Unified streaming + tool-calling completion across OpenRouter, Anthropic, OpenAI, Gemini, and Ollama
    /// with automatic multi-account / multi-provider Quota Failover (`QuotaFailoverRouter`).
    pub async fn complete_streaming(
        &self,
        config: &KorkutConfig,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        event_tx: Option<UnboundedSender<UiEvent>>,
    ) -> Result<LlmResponse> {
        let provider = config.active_provider;

        // Validate credentials up front with actionable bilingual guidance
        let api_key = match provider {
            ProviderKind::Ollama => String::new(),
            cloud => match config.api_key_for(cloud).filter(|k| !k.trim().is_empty()) {
                Some(key) => key,
                None => {
                    let msg = missing_api_key_message(cloud);
                    emit_event(&event_tx, UiEvent::StreamError(msg.clone()));
                    return Err(anyhow!(msg));
                }
            },
        };

        match self
            .complete_streaming_single(
                provider,
                &api_key,
                config,
                model,
                messages,
                tools,
                event_tx.clone(),
                true,
            )
            .await
        {
            Ok(resp) => Ok(resp),
            Err(primary_err) => {
                let mut last_err_str = primary_err.to_string();
                if is_quota_or_rate_limit_error(&last_err_str) {
                    let mut router = QuotaFailoverRouter::from_config(config);
                    let mut prev_label = provider.as_str().to_string();

                    while let Some(next_slot) =
                        router.report_failure_and_failover(&last_err_str, Instant::now())
                    {
                        let chosen_model = if next_slot.provider == ProviderKind::Ollama {
                            let local_models =
                                self.probe_ollama_models(&config.ollama_base_url).await;
                            if local_models.is_empty() {
                                break;
                            }
                            if local_models.iter().any(|m| m == &next_slot.model) {
                                next_slot.model.clone()
                            } else {
                                local_models[0].clone()
                            }
                        } else {
                            next_slot.model.clone()
                        };

                        emit_event(
                            &event_tx,
                            UiEvent::SystemNotice(format!(
                                "⚡ Kota Devretme (Account Router): `{prev_label}` kotası/hız sınırı doldu -> `{}` (`{chosen_model}`) yuvasına otomatik geçiliyor.",
                                next_slot.label
                            )),
                        );

                        match self
                            .complete_streaming_single(
                                next_slot.provider,
                                &next_slot.api_key,
                                config,
                                &chosen_model,
                                messages,
                                tools,
                                event_tx.clone(),
                                true,
                            )
                            .await
                        {
                            Ok(fallback_resp) => return Ok(fallback_resp),
                            Err(next_err) => {
                                prev_label = next_slot.label.clone();
                                last_err_str = next_err.to_string();
                                if !is_quota_or_rate_limit_error(&last_err_str) {
                                    break;
                                }
                            }
                        }
                    }
                }

                emit_event(&event_tx, UiEvent::StreamError(last_err_str.clone()));
                Err(anyhow!(last_err_str))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn complete_streaming_single(
        &self,
        provider: ProviderKind,
        api_key: &str,
        config: &KorkutConfig,
        model: &str,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        event_tx: Option<UnboundedSender<UiEvent>>,
        defer_prestream_error_event: bool,
    ) -> Result<LlmResponse> {
        let request_builder = match provider {
            ProviderKind::OpenRouter => {
                let body = build_openai_request(model, messages, tools, true);
                self.http
                    .post("https://openrouter.ai/api/v1/chat/completions")
                    .header("Authorization", format!("Bearer {api_key}"))
                    .header("Content-Type", "application/json")
                    .json(&body)
            }
            ProviderKind::OpenAI => {
                let url = format!(
                    "{}/chat/completions",
                    config.openai_base_url.trim_end_matches('/')
                );
                let is_official = config.openai_base_url.contains("api.openai.com");
                let body = build_openai_request(model, messages, tools, is_official);
                self.http
                    .post(url)
                    .header("Authorization", format!("Bearer {api_key}"))
                    .header("Content-Type", "application/json")
                    .json(&body)
            }
            ProviderKind::Anthropic => {
                let body = build_anthropic_request(model, messages, tools);
                self.http
                    .post("https://api.anthropic.com/v1/messages")
                    .header("x-api-key", api_key)
                    .header("anthropic-version", "2023-06-01")
                    .header("content-type", "application/json")
                    .json(&body)
            }
            ProviderKind::Gemini => {
                let clean_model = model.strip_prefix("models/").unwrap_or(model);
                let url = format!(
                    "https://generativelanguage.googleapis.com/v1beta/models/{clean_model}:streamGenerateContent?alt=sse&key={api_key}"
                );
                let body = build_gemini_request(messages, tools);
                self.http
                    .post(url)
                    .header("Content-Type", "application/json")
                    .json(&body)
            }
            ProviderKind::Ollama => {
                let url = format!("{}/api/chat", config.ollama_base_url.trim_end_matches('/'));
                let body = build_ollama_request(model, messages, tools);
                self.http
                    .post(url)
                    .header("Content-Type", "application/json")
                    .json(&body)
            }
        };

        let resp = match request_builder.send().await {
            Ok(r) => r,
            Err(err) => {
                let msg = format_transport_error(provider, config, model, &err, api_key);
                if !defer_prestream_error_event {
                    emit_event(&event_tx, UiEvent::StreamError(msg.clone()));
                }
                return Err(anyhow!(msg));
            }
        };

        if !resp.status().is_success() {
            let status = resp.status();
            let raw_err = resp.text().await.unwrap_or_default();
            let scrubbed = scrub_secret(&raw_err, api_key);
            let snippet: String = scrubbed.chars().take(500).collect();
            let msg = format!(
                "[{}] HTTP {} hatası / API error ({model}): {}",
                provider.as_str(),
                status.as_u16(),
                if snippet.trim().is_empty() {
                    status.canonical_reason().unwrap_or("Unknown error")
                } else {
                    snippet.trim()
                }
            );
            if !defer_prestream_error_event {
                emit_event(&event_tx, UiEvent::StreamError(msg.clone()));
            }
            return Err(anyhow!(msg));
        }

        let mut parser = StreamAssembler::new(provider);
        let mut byte_stream = resp.bytes_stream();
        let mut line_buf: Vec<u8> = Vec::with_capacity(4096);

        while let Some(chunk_res) = byte_stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    let msg = scrub_secret(
                        &format!(
                            "[{}] Akış kesildi / Stream interrupted: {err}",
                            provider.as_str()
                        ),
                        api_key,
                    );
                    if !defer_prestream_error_event {
                        emit_event(&event_tx, UiEvent::StreamError(msg.clone()));
                    }
                    return Err(anyhow!(msg));
                }
            };

            line_buf.extend_from_slice(&chunk);
            while let Some(nl_pos) = line_buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = line_buf.drain(..=nl_pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed_line = line.trim_end_matches(['\r', '\n']);
                if let Err(e) = parser.feed_line(trimmed_line, &event_tx) {
                    let msg = scrub_secret(&e.to_string(), api_key);
                    if !defer_prestream_error_event {
                        emit_event(&event_tx, UiEvent::StreamError(msg.clone()));
                    }
                    return Err(anyhow!(msg));
                }
            }
        }

        // Flush any trailing unterminated line
        if !line_buf.is_empty() {
            let trailing = String::from_utf8_lossy(&line_buf);
            let trimmed_line = trailing.trim_end_matches(['\r', '\n']);
            if !trimmed_line.trim().is_empty()
                && let Err(e) = parser.feed_line(trimmed_line, &event_tx)
            {
                let msg = scrub_secret(&e.to_string(), api_key);
                if !defer_prestream_error_event {
                    emit_event(&event_tx, UiEvent::StreamError(msg.clone()));
                }
                return Err(anyhow!(msg));
            }
        }

        let mut out = parser.finalize(model);

        // Fallback token estimate if a local/proxy backend omitted usage counters
        if out.usage.input_tokens == 0
            && out.usage.output_tokens == 0
            && (!out.content.is_empty() || !out.tool_calls.is_empty())
        {
            let prompt_chars: usize = messages.iter().map(|m| m.content.len()).sum();
            out.usage.input_tokens = (prompt_chars as u64 / 4).max(1);
            out.usage.output_tokens = (out.content.len() as u64 / 4).max(1);
        }

        out.usage.estimated_cost_usd = SmartRouter::estimate_cost_usd(
            provider,
            model,
            out.usage.input_tokens,
            out.usage.output_tokens,
        );

        emit_event(
            &event_tx,
            UiEvent::StreamDone {
                full_text: out.content.clone(),
                usage: out.usage.clone(),
                model_used: out.model.clone(),
            },
        );

        Ok(out)
    }
}

/// Parses Ollama `/api/tags` JSON response into a list of local model names.
pub fn parse_ollama_tags_json(body: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    val.get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("name").and_then(Value::as_str))
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Builds OpenAI / OpenRouter Chat Completions JSON request body.
pub fn build_openai_request(
    model: &str,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
    include_stream_options: bool,
) -> Value {
    let serialized_msgs: Vec<Value> = messages
        .iter()
        .map(|m| match m.role {
            MessageRole::System => json!({
                "role": "system",
                "content": m.content,
            }),
            MessageRole::User => json!({
                "role": "user",
                "content": m.content,
            }),
            MessageRole::Assistant => {
                if m.tool_calls.is_empty() {
                    json!({
                        "role": "assistant",
                        "content": m.content,
                    })
                } else {
                    let tcs: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            let args_str = if let Some(s) = tc.arguments.as_str() {
                                s.to_string()
                            } else {
                                serde_json::to_string(&tc.arguments)
                                    .unwrap_or_else(|_| "{}".to_string())
                            };
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": args_str,
                                }
                            })
                        })
                        .collect();
                    json!({
                        "role": "assistant",
                        "content": if m.content.is_empty() { Value::Null } else { Value::String(m.content.clone()) },
                        "tool_calls": tcs,
                    })
                }
            }
            MessageRole::Tool => json!({
                "role": "tool",
                "tool_call_id": m.tool_call_id.clone().unwrap_or_else(|| "call_0".to_string()),
                "content": m.content,
            }),
        })
        .collect();

    let mut payload = json!({
        "model": model,
        "stream": true,
        "messages": serialized_msgs,
    });

    if include_stream_options {
        payload["stream_options"] = json!({ "include_usage": true });
    }

    if !tools.is_empty() {
        let tool_defs: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        payload["tools"] = Value::Array(tool_defs);
    }

    payload
}

/// Builds Anthropic `/v1/messages` JSON request body, coalescing consecutive same-role turns
/// so multi-tool results (`tool_result`) are grouped cleanly into a single `"user"` turn.
pub fn build_anthropic_request(
    model: &str,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
) -> Value {
    let mut system_parts: Vec<&str> = Vec::new();
    let mut turns: Vec<(String, Vec<Value>)> = Vec::new();

    for m in messages {
        match m.role {
            MessageRole::System => {
                if !m.content.trim().is_empty() {
                    system_parts.push(m.content.as_str());
                }
            }
            MessageRole::User => {
                let text = if m.content.is_empty() {
                    " ".to_string()
                } else {
                    m.content.clone()
                };
                push_merged_turn(&mut turns, "user", vec![json!({ "type": "text", "text": text })]);
            }
            MessageRole::Assistant => {
                let mut blocks = Vec::new();
                if !m.content.is_empty() {
                    blocks.push(json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    let input_obj = if tc.arguments.is_object() {
                        tc.arguments.clone()
                    } else {
                        json!({})
                    };
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": input_obj,
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": " " }));
                }
                push_merged_turn(&mut turns, "assistant", blocks);
            }
            MessageRole::Tool => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_else(|| "toolu_0".to_string()),
                    "content": m.content,
                });
                push_merged_turn(&mut turns, "user", vec![block]);
            }
        }
    }

    if turns.is_empty() {
        turns.push(("user".to_string(), vec![json!({ "type": "text", "text": "Merhaba" })]));
    } else if turns[0].0 != "user" {
        turns.insert(0, ("user".to_string(), vec![json!({ "type": "text", "text": "Devam et." })]));
    }

    let formatted_turns: Vec<Value> = turns
        .into_iter()
        .map(|(role, content)| json!({ "role": role, "content": content }))
        .collect();

    let mut payload = json!({
        "model": model,
        "max_tokens": 8192,
        "stream": true,
        "messages": formatted_turns,
    });

    if !system_parts.is_empty() {
        payload["system"] = Value::String(system_parts.join("\n\n"));
    }

    if !tools.is_empty() {
        let anthropic_tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();
        payload["tools"] = Value::Array(anthropic_tools);
    }

    payload
}

/// Builds Google Gemini `streamGenerateContent` JSON request body.
pub fn build_gemini_request(messages: &[ChatMessage], tools: &[ToolSpec]) -> Value {
    let mut tool_id_to_name: HashMap<String, String> = HashMap::new();
    for m in messages {
        for tc in &m.tool_calls {
            tool_id_to_name.insert(tc.id.clone(), tc.name.clone());
        }
    }

    let mut system_parts: Vec<&str> = Vec::new();
    let mut turns: Vec<(String, Vec<Value>)> = Vec::new();

    for m in messages {
        match m.role {
            MessageRole::System => {
                if !m.content.trim().is_empty() {
                    system_parts.push(m.content.as_str());
                }
            }
            MessageRole::User => {
                push_merged_turn(&mut turns, "user", vec![json!({ "text": m.content })]);
            }
            MessageRole::Assistant => {
                let mut parts = Vec::new();
                if !m.content.is_empty() {
                    parts.push(json!({ "text": m.content }));
                }
                for tc in &m.tool_calls {
                    parts.push(json!({
                        "functionCall": {
                            "name": tc.name,
                            "args": if tc.arguments.is_object() { tc.arguments.clone() } else { json!({}) },
                        }
                    }));
                }
                if parts.is_empty() {
                    parts.push(json!({ "text": " " }));
                }
                push_merged_turn(&mut turns, "model", parts);
            }
            MessageRole::Tool => {
                let call_id = m.tool_call_id.as_deref().unwrap_or("tool_call");
                let fn_name = tool_id_to_name
                    .get(call_id)
                    .cloned()
                    .unwrap_or_else(|| call_id.to_string());
                let part = json!({
                    "functionResponse": {
                        "name": fn_name,
                        "response": {
                            "result": m.content,
                        }
                    }
                });
                push_merged_turn(&mut turns, "user", vec![part]);
            }
        }
    }

    if turns.is_empty() {
        turns.push(("user".to_string(), vec![json!({ "text": "Merhaba" })]));
    }

    let contents: Vec<Value> = turns
        .into_iter()
        .map(|(role, parts)| json!({ "role": role, "parts": parts }))
        .collect();

    let mut payload = json!({
        "contents": contents,
    });

    if !system_parts.is_empty() {
        payload["systemInstruction"] = json!({
            "parts": [{ "text": system_parts.join("\n\n") }]
        });
    }

    if !tools.is_empty() {
        let decls: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": sanitize_gemini_schema(&t.parameters),
                })
            })
            .collect();
        payload["tools"] = json!([{ "functionDeclarations": decls }]);
    }

    payload
}

/// Builds local Ollama `/api/chat` NDJSON streaming request body.
pub fn build_ollama_request(
    model: &str,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
) -> Value {
    let ollama_msgs: Vec<Value> = messages
        .iter()
        .map(|m| match m.role {
            MessageRole::System => json!({ "role": "system", "content": m.content }),
            MessageRole::User => json!({ "role": "user", "content": m.content }),
            MessageRole::Assistant => {
                if m.tool_calls.is_empty() {
                    json!({ "role": "assistant", "content": m.content })
                } else {
                    let tcs: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "function": {
                                    "name": tc.name,
                                    "arguments": if tc.arguments.is_object() { tc.arguments.clone() } else { json!({}) },
                                }
                            })
                        })
                        .collect();
                    json!({
                        "role": "assistant",
                        "content": m.content,
                        "tool_calls": tcs,
                    })
                }
            }
            MessageRole::Tool => json!({
                "role": "tool",
                "content": m.content,
            }),
        })
        .collect();

    let mut payload = json!({
        "model": model,
        "stream": true,
        "messages": ollama_msgs,
    });

    if !tools.is_empty() {
        let tool_defs: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }
                })
            })
            .collect();
        payload["tools"] = Value::Array(tool_defs);
    }

    payload
}

#[derive(Debug, Default)]
struct PartialToolCall {
    id: String,
    name: String,
    args_buf: String,
    fallback_input: Option<Value>,
}

/// Stateful streaming parser supporting SSE (`OpenRouter`, `OpenAI`, `Anthropic`, `Gemini`)
/// and NDJSON (`Ollama`) with fragmented tool-call reassembly.
pub struct StreamAssembler {
    provider: ProviderKind,
    content: String,
    indexed_tools: BTreeMap<usize, PartialToolCall>,
    direct_tools: Vec<ToolCall>,
    usage: TokenUsage,
}

impl StreamAssembler {
    pub fn new(provider: ProviderKind) -> Self {
        Self {
            provider,
            content: String::new(),
            indexed_tools: BTreeMap::new(),
            direct_tools: Vec::new(),
            usage: TokenUsage::default(),
        }
    }

    pub fn feed_line(
        &mut self,
        line: &str,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Result<()> {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            return Ok(());
        }

        match self.provider {
            ProviderKind::OpenRouter | ProviderKind::OpenAI => {
                if let Some(data) = strip_sse_data(trimmed) {
                    self.feed_openai_sse_data(data, event_tx)?;
                }
            }
            ProviderKind::Anthropic => {
                if let Some(data) = strip_sse_data(trimmed) {
                    self.feed_anthropic_sse_data(data, event_tx)?;
                }
            }
            ProviderKind::Gemini => {
                if let Some(data) = strip_sse_data(trimmed) {
                    self.feed_gemini_sse_data(data, event_tx)?;
                }
            }
            ProviderKind::Ollama => {
                self.feed_ollama_ndjson_line(trimmed, event_tx)?;
            }
        }
        Ok(())
    }

    pub fn finalize(self, model: &str) -> LlmResponse {
        let mut tool_calls = self.direct_tools;
        for (_, partial) in self.indexed_tools {
            if partial.name.trim().is_empty() {
                continue;
            }
            let id = if partial.id.trim().is_empty() {
                format!("call_{}", Uuid::new_v4().simple())
            } else {
                partial.id
            };
            let arguments = if !partial.args_buf.trim().is_empty() {
                serde_json::from_str::<Value>(&partial.args_buf)
                    .unwrap_or_else(|_| json!({ "_raw": partial.args_buf }))
            } else {
                partial.fallback_input.unwrap_or_else(|| json!({}))
            };
            tool_calls.push(ToolCall {
                id,
                name: partial.name,
                arguments,
            });
        }

        LlmResponse {
            content: self.content,
            tool_calls,
            usage: self.usage,
            model: model.to_string(),
        }
    }

    fn feed_openai_sse_data(
        &mut self,
        data: &str,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Result<()> {
        if data == "[DONE]" {
            return Ok(());
        }
        let val: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };

        if let Some(err_obj) = val.get("error") {
            let msg = err_obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Stream provider error");
            return Err(anyhow!("[{}] {msg}", self.provider.as_str()));
        }

        if let Some(usage) = val.get("usage") {
            if let Some(pt) = usage.get("prompt_tokens").and_then(Value::as_u64) {
                self.usage.input_tokens = pt;
            }
            if let Some(ct) = usage.get("completion_tokens").and_then(Value::as_u64) {
                self.usage.output_tokens = ct;
            }
        }

        let Some(choices) = val.get("choices").and_then(Value::as_array) else {
            return Ok(());
        };
        let Some(first) = choices.first() else {
            return Ok(());
        };
        let Some(delta) = first.get("delta") else {
            return Ok(());
        };

        // Reasoning tokens (OpenRouter / DeepSeek R1 / OpenAI reasoning)
        for key in ["reasoning_content", "reasoning"] {
            if let Some(r_text) = delta.get(key).and_then(Value::as_str)
                && !r_text.is_empty()
            {
                emit_event(event_tx, UiEvent::StreamReasoning(r_text.to_string()));
                break;
            }
        }

        // Standard assistant text delta
        if let Some(text) = delta.get("content").and_then(Value::as_str)
            && !text.is_empty()
        {
            self.content.push_str(text);
            emit_event(event_tx, UiEvent::StreamDelta(text.to_string()));
        }

        // Fragmented tool_calls delta reassembly by `index`
        if let Some(tc_arr) = delta.get("tool_calls").and_then(Value::as_array) {
            for tc_delta in tc_arr {
                let idx = tc_delta
                    .get("index")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as usize;
                let entry = self.indexed_tools.entry(idx).or_default();

                if let Some(id) = tc_delta.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                    && entry.id.is_empty()
                {
                    entry.id = id.to_string();
                }

                if let Some(fn_obj) = tc_delta.get("function") {
                    if let Some(name) = fn_obj.get("name").and_then(Value::as_str)
                        && !name.is_empty()
                    {
                        if entry.name.is_empty() {
                            entry.name = name.to_string();
                        } else if entry.name != name {
                            entry.name.push_str(name);
                        }
                    }
                    if let Some(args_chunk) = fn_obj.get("arguments").and_then(Value::as_str) {
                        entry.args_buf.push_str(args_chunk);
                    }
                }
            }
        }

        Ok(())
    }

    fn feed_anthropic_sse_data(
        &mut self,
        data: &str,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Result<()> {
        if data == "[DONE]" {
            return Ok(());
        }
        let val: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };

        let event_type = val.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "error" => {
                let msg = val
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Anthropic SSE error");
                return Err(anyhow!("[anthropic] {msg}"));
            }
            "message_start" => {
                if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                    let base_in = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let cache_create = u
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let cache_read = u
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.usage.input_tokens = base_in + cache_create + cache_read;
                    if let Some(out_tok) = u.get("output_tokens").and_then(Value::as_u64) {
                        self.usage.output_tokens = out_tok;
                    }
                }
            }
            "content_block_start" => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(block) = val.get("content_block")
                    && block.get("type").and_then(Value::as_str) == Some("tool_use")
                {
                    let entry = self.indexed_tools.entry(idx).or_default();
                    entry.id = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    entry.name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if let Some(inp) = block.get("input")
                        && inp.is_object()
                    {
                        entry.fallback_input = Some(inp.clone());
                    }
                }
            }
            "content_block_delta" => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta") {
                    match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            if let Some(text) = delta.get("text").and_then(Value::as_str)
                                && !text.is_empty()
                            {
                                self.content.push_str(text);
                                emit_event(event_tx, UiEvent::StreamDelta(text.to_string()));
                            }
                        }
                        "thinking_delta" => {
                            if let Some(th) = delta.get("thinking").and_then(Value::as_str)
                                && !th.is_empty()
                            {
                                emit_event(event_tx, UiEvent::StreamReasoning(th.to_string()));
                            }
                        }
                        "input_json_delta" => {
                            if let Some(pj) = delta.get("partial_json").and_then(Value::as_str) {
                                let entry = self.indexed_tools.entry(idx).or_default();
                                entry.args_buf.push_str(pj);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "message_delta" => {
                if let Some(out_tok) = val
                    .get("usage")
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                {
                    self.usage.output_tokens = out_tok;
                }
            }
            _ => {}
        }

        Ok(())
    }

    fn feed_gemini_sse_data(
        &mut self,
        data: &str,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Result<()> {
        if data == "[DONE]" {
            return Ok(());
        }
        let val: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };

        if let Some(err) = val.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Gemini stream error");
            return Err(anyhow!("[gemini] {msg}"));
        }

        if let Some(meta) = val.get("usageMetadata") {
            if let Some(pt) = meta.get("promptTokenCount").and_then(Value::as_u64) {
                self.usage.input_tokens = pt;
            }
            let cand_tok = meta
                .get("candidatesTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let thought_tok = meta
                .get("thoughtsTokenCount")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if cand_tok + thought_tok > 0 {
                self.usage.output_tokens = cand_tok + thought_tok;
            }
        }

        if let Some(parts) = val
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                let is_thought = part
                    .get("thought")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                if let Some(text) = part.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    if is_thought {
                        emit_event(event_tx, UiEvent::StreamReasoning(text.to_string()));
                    } else {
                        self.content.push_str(text);
                        emit_event(event_tx, UiEvent::StreamDelta(text.to_string()));
                    }
                }

                if let Some(fc) = part.get("functionCall")
                    && let Some(name) = fc.get("name").and_then(Value::as_str)
                {
                    let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                    let id = format!("gemini_call_{}", self.direct_tools.len() + 1);
                    self.direct_tools.push(ToolCall {
                        id,
                        name: name.to_string(),
                        arguments: args,
                    });
                }
            }
        }

        Ok(())
    }

    fn feed_ollama_ndjson_line(
        &mut self,
        line: &str,
        event_tx: &Option<UnboundedSender<UiEvent>>,
    ) -> Result<()> {
        let val: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return Ok(()),
        };

        if let Some(err_msg) = val.get("error").and_then(Value::as_str) {
            return Err(anyhow!("[ollama] {err_msg}"));
        }

        if let Some(msg) = val.get("message") {
            if let Some(thinking) = msg.get("thinking").and_then(Value::as_str)
                && !thinking.is_empty()
            {
                emit_event(event_tx, UiEvent::StreamReasoning(thinking.to_string()));
            }

            if let Some(text) = msg.get("content").and_then(Value::as_str)
                && !text.is_empty()
            {
                self.content.push_str(text);
                emit_event(event_tx, UiEvent::StreamDelta(text.to_string()));
            }

            if let Some(tc_arr) = msg.get("tool_calls").and_then(Value::as_array) {
                for tc in tc_arr {
                    if let Some(fn_obj) = tc.get("function")
                        && let Some(name) = fn_obj.get("name").and_then(Value::as_str)
                    {
                        let raw_args = fn_obj.get("arguments").cloned().unwrap_or_else(|| json!({}));
                        let arguments = if let Some(s) = raw_args.as_str() {
                            serde_json::from_str::<Value>(s).unwrap_or_else(|_| json!({}))
                        } else {
                            raw_args
                        };
                        let id = format!("ollama_call_{}", self.direct_tools.len() + 1);
                        self.direct_tools.push(ToolCall {
                            id,
                            name: name.to_string(),
                            arguments,
                        });
                    }
                }
            }
        }

        if let Some(pe) = val.get("prompt_eval_count").and_then(Value::as_u64) {
            self.usage.input_tokens = pe;
        }
        if let Some(ec) = val.get("eval_count").and_then(Value::as_u64) {
            self.usage.output_tokens = ec;
        }

        Ok(())
    }
}

fn strip_sse_data(line: &str) -> Option<&str> {
    line.strip_prefix("data:").map(str::trim_start)
}

fn push_merged_turn(turns: &mut Vec<(String, Vec<Value>)>, role: &str, mut blocks: Vec<Value>) {
    if let Some((last_role, last_blocks)) = turns.last_mut()
        && last_role == role
    {
        last_blocks.append(&mut blocks);
        return;
    }
    turns.push((role.to_string(), blocks));
}

fn sanitize_gemini_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut clean = Map::new();
            for (k, v) in map {
                if k == "additionalProperties" || k == "$schema" {
                    continue;
                }
                clean.insert(k.clone(), sanitize_gemini_schema(v));
            }
            Value::Object(clean)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

fn missing_api_key_message(provider: ProviderKind) -> String {
    let (env_var, slug) = match provider {
        ProviderKind::OpenRouter => ("OPENROUTER_API_KEY", "openrouter"),
        ProviderKind::Anthropic => ("ANTHROPIC_API_KEY", "anthropic"),
        ProviderKind::OpenAI => ("OPENAI_API_KEY", "openai"),
        ProviderKind::Gemini => ("GEMINI_API_KEY", "gemini"),
        ProviderKind::Ollama => ("OLLAMA_HOST", "ollama"),
    };
    format!(
        "[{slug}] API anahtarı tanımlı değil! / Missing API key! \
Lütfen `{env_var}` ortam değişkenini ayarlayın veya TUI içinde `/key {slug} <ANAHTAR>` komutunu çalıştırın \
(ücretsiz çevrimdışı yerel model için: `/provider ollama`)."
    )
}

fn format_transport_error(
    provider: ProviderKind,
    config: &KorkutConfig,
    model: &str,
    err: &reqwest::Error,
    api_key: &str,
) -> String {
    let raw = scrub_secret(&err.to_string(), api_key);
    if provider == ProviderKind::Ollama {
        format!(
            "[ollama] Yerel Ollama sunucusuna ({}) bağlanılamadı! / Could not connect to local Ollama daemon! \
Lütfen `ollama serve` servisinin açık olduğundan ve `{model}` modelinin indirildiğinden (`ollama pull {model}`) emin olun. Detay: {raw}",
            config.ollama_base_url
        )
    } else {
        format!(
            "[{}] Ağ bağlantı hatası / Network transport error ({model}): {raw}",
            provider.as_str()
        )
    }
}

fn scrub_secret(input: &str, secret: &str) -> String {
    if secret.trim().len() >= 4 {
        input.replace(secret, "[REDACTED]")
    } else {
        input.to_string()
    }
}

fn emit_event(tx: &Option<UnboundedSender<UiEvent>>, event: UiEvent) {
    if let Some(sender) = tx {
        let _ = sender.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OperatingMode, SandboxPolicy};
    use tokio::sync::mpsc;

    fn sample_tool_spec() -> ToolSpec {
        ToolSpec {
            name: "read_file".to_string(),
            description: "Read workspace file".to_string(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" }
                },
                "required": ["path"],
                "additionalProperties": false
            }),
        }
    }

    #[test]
    fn parses_ollama_tags_models() {
        let raw = r#"{"models":[{"name":"qwen2.5-coder:14b"},{"name":"llama3.2:3b"}]}"#;
        let models = parse_ollama_tags_json(raw);
        assert_eq!(models, vec!["qwen2.5-coder:14b", "llama3.2:3b"]);
    }

    #[test]
    fn serializes_openai_and_ollama_tool_requests_cleanly() {
        let msgs = vec![
            ChatMessage::system("Sys"),
            ChatMessage::user("Read Cargo.toml"),
            ChatMessage::assistant(
                "",
                vec![ToolCall {
                    id: "call_1".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({"path": "Cargo.toml"}),
                }],
            ),
            ChatMessage::tool("call_1", "[package]"),
        ];
        let specs = vec![sample_tool_spec()];

        let oai = build_openai_request("gpt-4.1", &msgs, &specs, true);
        assert_eq!(oai["stream"], true);
        assert_eq!(oai["stream_options"]["include_usage"], true);
        // OpenAI requires stringified JSON arguments on assistant tool_calls
        assert!(oai["messages"][2]["tool_calls"][0]["function"]["arguments"].is_string());
        assert_eq!(oai["messages"][3]["tool_call_id"], "call_1");

        let oll = build_ollama_request("qwen2.5-coder:14b", &msgs, &specs);
        assert_eq!(oll["stream"], true);
        // Native Ollama /api/chat requires JSON object arguments on assistant tool_calls
        assert!(oll["messages"][2]["tool_calls"][0]["function"]["arguments"].is_object());
    }

    #[test]
    fn serializes_anthropic_multi_tool_turns_with_role_coalescing() {
        let msgs = vec![
            ChatMessage::system("Sistem yönergesi"),
            ChatMessage::user("İki dosyayı oku"),
            ChatMessage::assistant(
                "Hemen okuyorum.",
                vec![
                    ToolCall {
                        id: "toolu_1".to_string(),
                        name: "read_file".to_string(),
                        arguments: json!({"path": "a.rs"}),
                    },
                    ToolCall {
                        id: "toolu_2".to_string(),
                        name: "read_file".to_string(),
                        arguments: json!({"path": "b.rs"}),
                    },
                ],
            ),
            ChatMessage::tool("toolu_1", "fn a() {}"),
            ChatMessage::tool("toolu_2", "fn b() {}"),
        ];

        let req = build_anthropic_request("claude-sonnet-4-20250514", &msgs, &[sample_tool_spec()]);
        assert_eq!(req["system"], "Sistem yönergesi");
        let turns = req["messages"].as_array().unwrap();
        // user -> assistant -> single coalesced user turn with 2 tool_result blocks!
        assert_eq!(turns.len(), 3);
        assert_eq!(turns[2]["role"], "user");
        let result_blocks = turns[2]["content"].as_array().unwrap();
        assert_eq!(result_blocks.len(), 2);
        assert_eq!(result_blocks[0]["type"], "tool_result");
        assert_eq!(result_blocks[0]["tool_use_id"], "toolu_1");
        assert_eq!(result_blocks[1]["tool_use_id"], "toolu_2");
    }

    #[test]
    fn serializes_gemini_function_call_and_response_resolving_name() {
        let msgs = vec![
            ChatMessage::system("System prompt"),
            ChatMessage::user("Oku"),
            ChatMessage::assistant(
                "",
                vec![ToolCall {
                    id: "call_99".to_string(),
                    name: "read_file".to_string(),
                    arguments: json!({"path": "Cargo.toml"}),
                }],
            ),
            ChatMessage::tool("call_99", "[package]\nname = \"korkut\""),
        ];

        let req = build_gemini_request(&msgs, &[sample_tool_spec()]);
        let contents = req["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3);
        assert_eq!(
            contents[2]["parts"][0]["functionResponse"]["name"],
            "read_file"
        );
        // Verify `additionalProperties` stripped from Gemini schema
        assert!(
            req["tools"][0]["functionDeclarations"][0]["parameters"]
                .get("additionalProperties")
                .is_none()
        );
    }

    #[test]
    fn reassembles_openai_fragmented_sse_tool_calls_and_reasoning() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let opt_tx = Some(tx);
        let mut parser = StreamAssembler::new(ProviderKind::OpenRouter);

        let lines = [
            ": OPENROUTER PROCESSING",
            r#"data: {"choices":[{"delta":{"reasoning":"Önce dosyayı kontrol edelim."}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"Kontrol "}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"ediyorum."}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_abc","type":"function","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"src/lib.rs\"}"}}]}}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":45}}"#,
            "data: [DONE]",
        ];

        for l in lines {
            parser.feed_line(l, &opt_tx).unwrap();
        }

        let resp = parser.finalize("anthropic/claude-sonnet-4");
        assert_eq!(resp.content, "Kontrol ediyorum.");
        assert_eq!(resp.tool_calls.len(), 1);
        assert_eq!(resp.tool_calls[0].id, "call_abc");
        assert_eq!(resp.tool_calls[0].name, "read_file");
        assert_eq!(resp.tool_calls[0].arguments["path"], "src/lib.rs");
        assert_eq!(resp.usage.input_tokens, 120);
        assert_eq!(resp.usage.output_tokens, 45);

        let mut saw_reasoning = false;
        while let Ok(ev) = rx.try_recv() {
            if matches!(ev, UiEvent::StreamReasoning(_)) {
                saw_reasoning = true;
            }
        }
        assert!(saw_reasoning);
    }

    #[test]
    fn reassembles_anthropic_gemini_and_ollama_streams() {
        // 1. Anthropic SSE
        let mut anth = StreamAssembler::new(ProviderKind::Anthropic);
        for l in [
            r#"event: message_start"#,
            r#"data: {"type":"message_start","message":{"usage":{"input_tokens":80}}}"#,
            r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Merhaba!"}}"#,
            r#"data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_7","name":"read_file","input":{}}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\":"}}"#,
            r#"data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"\"README.md\"}"}}"#,
            r#"data: {"type":"message_delta","usage":{"output_tokens":33}}"#,
        ] {
            anth.feed_line(l, &None).unwrap();
        }
        let anth_out = anth.finalize("claude-sonnet-4-20250514");
        assert_eq!(anth_out.content, "Merhaba!");
        assert_eq!(anth_out.tool_calls.len(), 1);
        assert_eq!(anth_out.tool_calls[0].arguments["path"], "README.md");
        assert_eq!(anth_out.usage.input_tokens, 80);
        assert_eq!(anth_out.usage.output_tokens, 33);

        // 2. Gemini SSE
        let mut gem = StreamAssembler::new(ProviderKind::Gemini);
        gem.feed_line(
            r#"data: {"candidates":[{"content":{"parts":[{"text":"Selam "},{"functionCall":{"name":"read_file","args":{"path":"main.rs"}}}]}}],"usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":12}}"#,
            &None,
        )
        .unwrap();
        let gem_out = gem.finalize("gemini-2.5-flash");
        assert_eq!(gem_out.content, "Selam ");
        assert_eq!(gem_out.tool_calls.len(), 1);
        assert_eq!(gem_out.tool_calls[0].name, "read_file");
        assert_eq!(gem_out.usage.input_tokens, 50);
        assert_eq!(gem_out.usage.output_tokens, 12);

        // 3. Ollama NDJSON
        let mut oll = StreamAssembler::new(ProviderKind::Ollama);
        oll.feed_line(
            r#"{"message":{"role":"assistant","content":"Yerel yanıt"},"done":false}"#,
            &None,
        )
        .unwrap();
        oll.feed_line(
            r#"{"message":{"role":"assistant","content":"","tool_calls":[{"function":{"name":"read_file","arguments":{"path":"src/types.rs"}}}]},"done":true,"prompt_eval_count":64,"eval_count":19}"#,
            &None,
        )
        .unwrap();
        let oll_out = oll.finalize("qwen2.5-coder:14b");
        assert_eq!(oll_out.content, "Yerel yanıt");
        assert_eq!(oll_out.tool_calls.len(), 1);
        assert_eq!(oll_out.tool_calls[0].arguments["path"], "src/types.rs");
        assert_eq!(oll_out.usage.input_tokens, 64);
        assert_eq!(oll_out.usage.output_tokens, 19);
    }

    #[tokio::test]
    async fn missing_api_key_emits_actionable_bilingual_stream_error() {
        let client = ProviderClient::new();
        let cfg = KorkutConfig {
            active_provider: ProviderKind::Anthropic,
            frontier_model: "claude-sonnet-4-20250514".to_string(),
            fast_model: "claude-3-5-haiku-latest".to_string(),
            smart_routing: true,
            default_mode: OperatingMode::Agent,
            sandbox_policy: SandboxPolicy::WorkspaceNetwork,
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            openai_base_url: "https://api.openai.com/v1".to_string(),
            openrouter_api_key: None,
            anthropic_api_key: None,
            openai_api_key: None,
            gemini_api_key: None,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let res = client
            .complete_streaming(
                &cfg,
                "claude-sonnet-4-20250514",
                &[ChatMessage::user("test")],
                &[],
                Some(tx),
            )
            .await;
        assert!(res.is_err());
        let ev = rx.try_recv().unwrap();
        match ev {
            UiEvent::StreamError(msg) => {
                assert!(msg.contains("ANTHROPIC_API_KEY"));
                assert!(msg.contains("API anahtarı"));
            }
            _ => panic!("Expected UiEvent::StreamError"),
        }
    }
}
