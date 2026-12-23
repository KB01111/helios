//! Model-agnostic async streaming LLM router supporting OpenAI-compatible APIs
//! (OpenAI, Ollama, LM Studio, OpenRouter, custom), Anthropic Messages API, and
//! Google Gemini API over HTTP SSE.
//!
//! Security invariants:
//! - API keys are never logged, formatted in `Debug` output, or placed in URL query strings.
//! - Gemini keys are sent exclusively via the `x-goog-api-key` HTTP header.
//! - Every HTTP call and SSE stream honors cancellation via [`CancelSignal`].

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{mpsc, watch};

use crate::config::{ProviderKind, parse_provider_model};

/// Lightweight cooperative cancellation token built on `tokio::sync::watch`.
#[derive(Clone)]
pub struct CancelSignal {
    tx: watch::Sender<bool>,
    rx: watch::Receiver<bool>,
}

impl Default for CancelSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelSignal {
    pub fn new() -> Self {
        let (tx, rx) = watch::channel(false);
        Self { tx, rx }
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.rx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.rx.clone();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

/// Tool schema exposed to an LLM provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

/// A tool invocation requested by the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallRequest {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

/// Normalized chat message for provider translation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ChatMessage {
    System(String),
    User(String),
    Assistant { text: String, tool_calls: Vec<ToolCallRequest> },
    ToolResult { tool_call_id: String, tool_name: String, content: String, is_error: bool },
}

/// Completed turn produced by [`ProviderClient::stream_turn`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderTurn {
    pub text: String,
    pub tool_calls: Vec<ToolCallRequest>,
}

/// Request parameters for one streaming LLM turn.
/// Implements a redacted `Debug` that never reveals `api_key`.
#[derive(Clone)]
pub struct TurnRequest {
    pub provider_model: String,
    pub base_url: Option<String>,
    pub api_key: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: u32,
}

impl fmt::Debug for TurnRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnRequest")
            .field("provider_model", &self.provider_model)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("messages_len", &self.messages.len())
            .field("tools_len", &self.tools.len())
            .field("max_tokens", &self.max_tokens)
            .finish()
    }
}

/// Async streaming client for all supported LLM providers.
#[derive(Clone)]
pub struct ProviderClient {
    remote_http: reqwest::Client,
    local_http: reqwest::Client,
}

impl ProviderClient {
    pub fn new() -> Result<Self> {
        let remote_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .user_agent("helios-ai/0.5")
            .build()
            .context("failed to build HTTP client")?;
        let local_http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .no_proxy()
            .user_agent("helios-ai/0.5")
            .build()
            .context("failed to build local HTTP client")?;
        Ok(Self { remote_http, local_http })
    }

    fn client_for_url(&self, url: &str) -> &reqwest::Client {
        let lower = url.to_ascii_lowercase();
        if lower.starts_with("http://127.0.0.1")
            || lower.starts_with("http://localhost")
            || lower.starts_with("http://[::1]")
        {
            &self.local_http
        } else {
            &self.remote_http
        }
    }

    /// Streams one model turn, pushing text deltas onto `delta_tx` and returning the full
    /// accumulated text and any tool calls requested by the model.
    pub async fn stream_turn(
        &self,
        request: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<String>,
        cancel: CancelSignal,
    ) -> Result<ProviderTurn> {
        let parsed = parse_provider_model(&request.provider_model).map_err(|e| anyhow!("{e}"))?;
        let kind = parsed.provider;
        let model = parsed.model;

        let api_key = request.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty());

        if kind.requires_api_key() && api_key.is_none() {
            bail!(
                "No API key configured for provider '{}'. Set one in Settings -> AI or via environment variable.",
                kind.as_str()
            );
        }

        let base_url = request
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| kind.default_base_url())
            .ok_or_else(|| anyhow!("provider '{}' requires a custom base_url", kind.as_str()))?
            .trim_end_matches('/')
            .to_owned();

        if api_key.is_some() {
            validate_credential_destination(kind, &base_url)?;
        }
        match kind {
            ProviderKind::OpenAi
            | ProviderKind::Ollama
            | ProviderKind::LmStudio
            | ProviderKind::OpenRouter
            | ProviderKind::Custom => {
                self.stream_openai_compatible(&base_url, &model, api_key, request, delta_tx, cancel).await
            }
            ProviderKind::Anthropic => {
                let key = api_key.ok_or_else(|| anyhow!("anthropic requires an API key"))?;
                self.stream_anthropic(&base_url, &model, key, request, delta_tx, cancel).await
            }
            ProviderKind::Gemini => {
                let key = api_key.ok_or_else(|| anyhow!("gemini requires an API key"))?;
                self.stream_gemini(&base_url, &model, key, request, delta_tx, cancel).await
            }
        }
    }

    async fn stream_openai_compatible(
        &self,
        base_url: &str,
        model: &str,
        api_key: Option<&str>,
        request: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<String>,
        cancel: CancelSignal,
    ) -> Result<ProviderTurn> {
        let url = format!("{base_url}/chat/completions");
        let messages = build_openai_messages(&request.messages);

        let mut body = json!({
            "model": model,
            "messages": messages,
            "stream": true,
            "max_tokens": request.max_tokens,
        });

        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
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
            body["tools"] = Value::Array(tools);
            body["tool_choice"] = Value::String("auto".into());
        }

        let mut req_builder = self
            .client_for_url(&url)
            .post(&url)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .json(&body);

        if let Some(key) = api_key {
            req_builder = req_builder.bearer_auth(key);
        }

        let response = send_cancellable(req_builder, &cancel).await?;
        let response = check_http_status(response, api_key, &cancel).await?;

        let mut text = String::new();
        let mut tool_acc: BTreeMap<usize, OpenAiToolAccum> = BTreeMap::new();

        read_sse_events(response, &cancel, |_event_type, data| {
            let trimmed = data.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                return Ok(trimmed != "[DONE]");
            }
            let payload: Value =
                serde_json::from_str(trimmed).with_context(|| "invalid JSON chunk in OpenAI SSE stream")?;
            if let Some(err) = payload.get("error") {
                let msg = err.get("message").and_then(Value::as_str).unwrap_or("provider stream error");
                bail!("{msg}");
            }
            let Some(choice) = payload.get("choices").and_then(Value::as_array).and_then(|a| a.first()) else {
                return Ok(true);
            };
            let Some(delta) = choice.get("delta") else {
                return Ok(true);
            };
            if let Some(content) = delta.get("content").and_then(Value::as_str)
                && !content.is_empty()
            {
                text.push_str(content);
                let _ = delta_tx.send(content.to_owned());
            }
            if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                for (fallback_idx, call) in calls.iter().enumerate() {
                    let index = call.get("index").and_then(Value::as_u64).map(|v| v as usize).unwrap_or(fallback_idx);
                    let entry = tool_acc.entry(index).or_default();
                    if let Some(id) = call.get("id").and_then(Value::as_str)
                        && !id.is_empty()
                    {
                        entry.id = id.to_owned();
                    }
                    if let Some(func) = call.get("function") {
                        if let Some(name) = func.get("name").and_then(Value::as_str)
                            && !name.is_empty()
                        {
                            entry.name.push_str(name);
                        }
                        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                            entry.arguments_json.push_str(args);
                        }
                    }
                }
            }
            Ok(true)
        })
        .await?;

        let mut tool_calls = Vec::with_capacity(tool_acc.len());
        for (idx, acc) in tool_acc {
            if acc.name.is_empty() {
                continue;
            }
            let id = if acc.id.is_empty() { format!("call_{idx}") } else { acc.id };
            let arguments = parse_tool_args(&acc.arguments_json);
            tool_calls.push(ToolCallRequest { id, name: acc.name, arguments });
        }

        Ok(ProviderTurn { text, tool_calls })
    }

    async fn stream_anthropic(
        &self,
        base_url: &str,
        model: &str,
        api_key: &str,
        request: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<String>,
        cancel: CancelSignal,
    ) -> Result<ProviderTurn> {
        let base = base_url.trim_end_matches("/v1");
        let url = format!("{base}/v1/messages");
        let (system_prompt, messages) = build_anthropic_messages(&request.messages);

        let mut body = json!({
            "model": model,
            "max_tokens": request.max_tokens.max(1024),
            "messages": messages,
            "stream": true,
        });
        if !system_prompt.is_empty() {
            body["system"] = Value::String(system_prompt);
        }
        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }

        let req_builder = self
            .client_for_url(&url)
            .post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .json(&body);

        let response = send_cancellable(req_builder, &cancel).await?;
        let response = check_http_status(response, Some(api_key), &cancel).await?;

        let mut text = String::new();
        let mut active_tools: BTreeMap<usize, AnthropicToolAccum> = BTreeMap::new();
        let mut tool_calls: Vec<ToolCallRequest> = Vec::new();

        read_sse_events(response, &cancel, |event_type, data| {
            let trimmed = data.trim();
            if trimmed.is_empty() {
                return Ok(true);
            }
            let payload: Value =
                serde_json::from_str(trimmed).with_context(|| "invalid JSON chunk in Anthropic SSE stream")?;
            let kind = payload.get("type").and_then(Value::as_str).or(event_type);

            match kind {
                Some("content_block_start") => {
                    let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(block) = payload.get("content_block") {
                        match block.get("type").and_then(Value::as_str) {
                            Some("tool_use") => {
                                let id = block.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                                let name = block.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
                                let initial_input = block
                                    .get("input")
                                    .filter(|v| v.as_object().is_some_and(|m| !m.is_empty()))
                                    .cloned();
                                active_tools.insert(
                                    index,
                                    AnthropicToolAccum { id, name, partial_json: String::new(), initial_input },
                                );
                            }
                            Some("text") => {
                                if let Some(initial) = block.get("text").and_then(Value::as_str)
                                    && !initial.is_empty()
                                {
                                    text.push_str(initial);
                                    let _ = delta_tx.send(initial.to_owned());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some("content_block_delta") => {
                    let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(delta) = payload.get("delta") {
                        match delta.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                if let Some(chunk) = delta.get("text").and_then(Value::as_str)
                                    && !chunk.is_empty()
                                {
                                    text.push_str(chunk);
                                    let _ = delta_tx.send(chunk.to_owned());
                                }
                            }
                            Some("input_json_delta") => {
                                if let Some(part) = delta.get("partial_json").and_then(Value::as_str)
                                    && let Some(acc) = active_tools.get_mut(&index)
                                {
                                    acc.partial_json.push_str(part);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some("content_block_stop") => {
                    let index = payload.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    if let Some(acc) = active_tools.remove(&index)
                        && !acc.name.is_empty()
                    {
                        let arguments = if !acc.partial_json.trim().is_empty() {
                            parse_tool_args(&acc.partial_json)
                        } else {
                            acc.initial_input.unwrap_or_else(|| Value::Object(Map::new()))
                        };
                        let id = if acc.id.is_empty() { format!("toolu_{index}") } else { acc.id };
                        tool_calls.push(ToolCallRequest { id, name: acc.name, arguments });
                    }
                }
                Some("message_stop") => return Ok(false),
                Some("error") => {
                    let msg = payload
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("Anthropic stream error");
                    bail!("{msg}");
                }
                _ => {}
            }
            Ok(true)
        })
        .await?;

        // Flush any remaining tool block if stream ended before content_block_stop.
        for (index, acc) in active_tools {
            if !acc.name.is_empty() {
                let arguments = if !acc.partial_json.trim().is_empty() {
                    parse_tool_args(&acc.partial_json)
                } else {
                    acc.initial_input.unwrap_or_else(|| Value::Object(Map::new()))
                };
                let id = if acc.id.is_empty() { format!("toolu_{index}") } else { acc.id };
                tool_calls.push(ToolCallRequest { id, name: acc.name, arguments });
            }
        }

        Ok(ProviderTurn { text, tool_calls })
    }

    async fn stream_gemini(
        &self,
        base_url: &str,
        model: &str,
        api_key: &str,
        request: &TurnRequest,
        delta_tx: mpsc::UnboundedSender<String>,
        cancel: CancelSignal,
    ) -> Result<ProviderTurn> {
        let base = base_url.trim_end_matches("/v1beta");
        // Security invariant: API key is NEVER placed in query parameters — header only.
        let url = format!("{base}/v1beta/models/{model}:streamGenerateContent?alt=sse");
        let (system_prompt, contents) = build_gemini_messages(&request.messages);

        let mut body = json!({
            "contents": contents,
            "generationConfig": {
                "maxOutputTokens": request.max_tokens,
            }
        });
        if !system_prompt.is_empty() {
            body["systemInstruction"] = json!({
                "parts": [{ "text": system_prompt }]
            });
        }
        if !request.tools.is_empty() {
            let decls: Vec<Value> = request
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": sanitize_gemini_schema(&t.parameters),
                    })
                })
                .collect();
            body["tools"] = json!([{ "functionDeclarations": decls }]);
        }

        let req_builder = self
            .client_for_url(&url)
            .post(&url)
            .header("x-goog-api-key", api_key)
            .header("content-type", "application/json")
            .header("accept", "text/event-stream")
            .json(&body);

        let response = send_cancellable(req_builder, &cancel).await?;
        let response = check_http_status(response, Some(api_key), &cancel).await?;

        let mut text = String::new();
        let mut tool_calls: Vec<ToolCallRequest> = Vec::new();
        let mut call_seq: usize = 0;

        read_sse_events(response, &cancel, |_event_type, data| {
            let trimmed = data.trim();
            if trimmed.is_empty() {
                return Ok(true);
            }
            let payload: Value =
                serde_json::from_str(trimmed).with_context(|| "invalid JSON chunk in Gemini SSE stream")?;
            if let Some(err) = payload.get("error") {
                let msg = err.get("message").and_then(Value::as_str).unwrap_or("Gemini stream error");
                bail!("{msg}");
            }
            let Some(parts) = payload
                .get("candidates")
                .and_then(Value::as_array)
                .and_then(|c| c.first())
                .and_then(|c| c.get("content"))
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
            else {
                return Ok(true);
            };
            for part in parts {
                if let Some(chunk) = part.get("text").and_then(Value::as_str)
                    && !chunk.is_empty()
                {
                    text.push_str(chunk);
                    let _ = delta_tx.send(chunk.to_owned());
                }
                if let Some(fc) = part.get("functionCall")
                    && let Some(name) = fc.get("name").and_then(Value::as_str)
                {
                    call_seq += 1;
                    let arguments = fc.get("args").cloned().unwrap_or_else(|| Value::Object(Map::new()));
                    tool_calls.push(ToolCallRequest {
                        id: format!("gemini_call_{call_seq}"),
                        name: name.to_owned(),
                        arguments,
                    });
                }
            }
            Ok(true)
        })
        .await?;

        Ok(ProviderTurn { text, tool_calls })
    }
}

#[derive(Default)]
struct OpenAiToolAccum {
    id: String,
    name: String,
    arguments_json: String,
}

struct AnthropicToolAccum {
    id: String,
    name: String,
    partial_json: String,
    initial_input: Option<Value>,
}

fn parse_tool_args(raw: &str) -> Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Value::Object(Map::new());
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| json!({ "_raw": trimmed }))
}

fn build_openai_messages(messages: &[ChatMessage]) -> Vec<Value> {
    let mut out = Vec::with_capacity(messages.len());
    for msg in messages {
        match msg {
            ChatMessage::System(content) => {
                out.push(json!({ "role": "system", "content": content }));
            }
            ChatMessage::User(content) => {
                out.push(json!({ "role": "user", "content": content }));
            }
            ChatMessage::Assistant { text, tool_calls } => {
                let mut obj = Map::new();
                obj.insert("role".into(), Value::String("assistant".into()));
                if text.is_empty() && !tool_calls.is_empty() {
                    obj.insert("content".into(), Value::Null);
                } else {
                    obj.insert("content".into(), Value::String(text.clone()));
                }
                if !tool_calls.is_empty() {
                    let calls: Vec<Value> = tool_calls
                        .iter()
                        .map(|tc| {
                            json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": serde_json::to_string(&tc.arguments).unwrap_or_else(|_| "{}".into()),
                                }
                            })
                        })
                        .collect();
                    obj.insert("tool_calls".into(), Value::Array(calls));
                }
                out.push(Value::Object(obj));
            }
            ChatMessage::ToolResult { tool_call_id, content, .. } => {
                out.push(json!({
                    "role": "tool",
                    "tool_call_id": tool_call_id,
                    "content": content,
                }));
            }
        }
    }
    out
}

fn build_anthropic_messages(messages: &[ChatMessage]) -> (String, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut out: Vec<Value> = Vec::new();
    let mut pending_tool_results: Vec<Value> = Vec::new();

    let flush_tool_results = |pending: &mut Vec<Value>, out: &mut Vec<Value>| {
        if !pending.is_empty() {
            let blocks = std::mem::take(pending);
            out.push(json!({ "role": "user", "content": blocks }));
        }
    };

    for msg in messages {
        match msg {
            ChatMessage::System(content) => {
                if !content.is_empty() {
                    system_parts.push(content.as_str());
                }
            }
            ChatMessage::User(content) => {
                flush_tool_results(&mut pending_tool_results, &mut out);
                out.push(json!({ "role": "user", "content": content }));
            }
            ChatMessage::Assistant { text, tool_calls } => {
                flush_tool_results(&mut pending_tool_results, &mut out);
                let mut blocks = Vec::new();
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
                for tc in tool_calls {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": tc.arguments,
                    }));
                }
                if blocks.is_empty() {
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                out.push(json!({ "role": "assistant", "content": blocks }));
            }
            ChatMessage::ToolResult { tool_call_id, content, is_error, .. } => {
                let mut block = json!({
                    "type": "tool_result",
                    "tool_use_id": tool_call_id,
                    "content": content,
                });
                if *is_error {
                    block["is_error"] = Value::Bool(true);
                }
                pending_tool_results.push(block);
            }
        }
    }
    flush_tool_results(&mut pending_tool_results, &mut out);

    (system_parts.join("\n\n"), out)
}

fn build_gemini_messages(messages: &[ChatMessage]) -> (String, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    let mut pending_responses: Vec<Value> = Vec::new();

    let flush_responses = |pending: &mut Vec<Value>, contents: &mut Vec<Value>| {
        if !pending.is_empty() {
            let parts = std::mem::take(pending);
            contents.push(json!({ "role": "user", "parts": parts }));
        }
    };

    for msg in messages {
        match msg {
            ChatMessage::System(content) => {
                if !content.is_empty() {
                    system_parts.push(content.as_str());
                }
            }
            ChatMessage::User(content) => {
                flush_responses(&mut pending_responses, &mut contents);
                contents.push(json!({ "role": "user", "parts": [{ "text": content }] }));
            }
            ChatMessage::Assistant { text, tool_calls } => {
                flush_responses(&mut pending_responses, &mut contents);
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(json!({ "text": text }));
                }
                for tc in tool_calls {
                    parts.push(json!({
                        "functionCall": {
                            "name": tc.name,
                            "args": tc.arguments,
                        }
                    }));
                }
                if !parts.is_empty() {
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            ChatMessage::ToolResult { tool_name, content, is_error, .. } => {
                pending_responses.push(json!({
                    "functionResponse": {
                        "name": tool_name,
                        "response": {
                            "ok": !is_error,
                            "result": content,
                        }
                    }
                }));
            }
        }
    }
    flush_responses(&mut pending_responses, &mut contents);

    (system_parts.join("\n\n"), contents)
}

/// Removes JSON Schema keywords that Gemini's `functionDeclarations` rejects.
fn sanitize_gemini_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if matches!(k.as_str(), "$schema" | "additionalProperties" | "default") {
                    continue;
                }
                out.insert(k.clone(), sanitize_gemini_schema(v));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

fn validate_credential_destination(kind: ProviderKind, base: &str) -> Result<()> {
    let url = reqwest::Url::parse(base)?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        bail!("Provider credentials require HTTPS without embedded credentials");
    }
    if let Some(expected) = kind.default_base_url()
        && url.origin() != reqwest::Url::parse(expected)?.origin()
    {
        bail!("Use a custom provider and separate credentials for a different origin");
    }
    Ok(())
}

async fn send_cancellable(builder: reqwest::RequestBuilder, cancel: &CancelSignal) -> Result<reqwest::Response> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => bail!("cancelled"),
        res = builder.send() => res.context("failed to contact AI provider"),
    }
}

async fn check_http_status(
    response: reqwest::Response,
    api_key: Option<&str>,
    cancel: &CancelSignal,
) -> Result<reqwest::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = tokio::select! {
        () = cancel.cancelled() => bail!("cancelled"),
        chunk = stream.next() => chunk,
    } {
        let chunk = chunk?;
        if bytes.len() + chunk.len() > 64 * 1024 {
            bail!("provider returned HTTP {} (oversized error body)", status.as_u16());
        }
        bytes.extend_from_slice(&chunk);
    }
    let raw_body = String::from_utf8_lossy(&bytes).into_owned();
    let snippet = error_preview(raw_body, api_key);
    bail!("provider returned HTTP {}: {}", status.as_u16(), snippet.trim());
}

fn error_preview(raw_body: String, api_key: Option<&str>) -> String {
    let mut snippet = raw_body;
    if let Some(key) = api_key
        && !key.is_empty()
    {
        snippet = snippet.replace(key, "[REDACTED]");
    }
    snippet.chars().take(512).collect()
}

/// Parses an HTTP Server-Sent Events stream incrementally while respecting [`CancelSignal`].
/// Calls `on_event(event_name, data)` for each dispatched SSE event. Returning `Ok(false)` stops cleanly.
async fn read_sse_events<F>(response: reqwest::Response, cancel: &CancelSignal, mut on_event: F) -> Result<()>
where
    F: FnMut(Option<&str>, &str) -> Result<bool>,
{
    let mut stream = response.bytes_stream();
    let mut remaining = 8 * 1024 * 1024usize;
    let mut buffer: Vec<u8> = Vec::with_capacity(4096);
    let mut current_event: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();

    loop {
        let next_chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => bail!("cancelled"),
            chunk = stream.next() => chunk,
        };

        match next_chunk {
            Some(Ok(bytes)) => {
                remaining = remaining.checked_sub(bytes.len()).context("provider stream exceeds 8 MiB")?;
                buffer.extend_from_slice(&bytes);
                while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
                    let mut line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
                    if line_bytes.ends_with(b"\n") {
                        line_bytes.pop();
                    }
                    if line_bytes.ends_with(b"\r") {
                        line_bytes.pop();
                    }
                    let line = String::from_utf8_lossy(&line_bytes);
                    if line.is_empty() {
                        if !data_lines.is_empty() {
                            let joined = data_lines.join("\n");
                            data_lines.clear();
                            let ev = current_event.take();
                            if !on_event(ev.as_deref(), &joined)? {
                                return Ok(());
                            }
                        } else {
                            current_event = None;
                        }
                    } else if line.starts_with(':') {
                        // SSE comment / keep-alive ping.
                    } else if let Some(rest) = line.strip_prefix("event:") {
                        current_event = Some(rest.trim().to_owned());
                    } else if let Some(rest) = line.strip_prefix("data:") {
                        let val = rest.strip_prefix(' ').unwrap_or(rest);
                        data_lines.push(val.to_owned());
                    }
                }
            }
            Some(Err(err)) => return Err(err).context("error reading SSE stream"),
            None => {
                // Flush trailing event if the server closed without a final blank line.
                if !buffer.is_empty() {
                    let line = String::from_utf8_lossy(&buffer);
                    if let Some(rest) = line.strip_prefix("data:") {
                        let val = rest.strip_prefix(' ').unwrap_or(rest);
                        data_lines.push(val.to_owned());
                    }
                }
                if !data_lines.is_empty() {
                    let joined = data_lines.join("\n");
                    let ev = current_event.take();
                    let _ = on_event(ev.as_deref(), &joined)?;
                }
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    struct CapturedRequest {
        request_line: String,
        headers: String,
        body: String,
    }

    #[test]
    fn credentials_stay_on_the_provider_https_origin() {
        assert!(validate_credential_destination(ProviderKind::OpenAi, "https://api.openai.com/v1").is_ok());
        assert!(validate_credential_destination(ProviderKind::OpenAi, "https://other.example").is_err());
        assert!(validate_credential_destination(ProviderKind::Custom, "http://gateway.example").is_err());
        assert!(validate_credential_destination(ProviderKind::Custom, "https://gateway.example").is_ok());
    }

    #[test]
    fn redacts_before_preview_boundary() {
        let key = "synthetic-secret";
        let body = format!("{}{key}", "a".repeat(500));
        assert!(error_preview(body, Some(key)).ends_with("[REDACTED]"));
    }

    async fn spawn_mock_sse_server(
        sse_chunks: Vec<String>,
        delay_per_chunk_ms: u64,
    ) -> (String, oneshot::Receiver<CapturedRequest>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = oneshot::channel();

        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            let header_end;
            loop {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    return;
                }
                raw.extend_from_slice(&buf[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos + 4;
                    break;
                }
            }
            let head_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
            let content_length = head_str
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") { v.trim().parse::<usize>().ok() } else { None }
                })
                .unwrap_or(0);
            while raw.len() - header_end < content_length {
                let n = socket.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            let request_line = head_str.lines().next().unwrap_or("").to_owned();
            let body = String::from_utf8_lossy(&raw[header_end..]).to_string();
            let _ = tx.send(CapturedRequest { request_line, headers: head_str, body });

            let response_head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(response_head.as_bytes()).await;
            for chunk in sse_chunks {
                if delay_per_chunk_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_per_chunk_ms)).await;
                }
                if socket.write_all(chunk.as_bytes()).await.is_err() {
                    break;
                }
                let _ = socket.flush().await;
            }
        });

        (format!("http://{addr}"), rx)
    }

    #[tokio::test]
    async fn openai_streams_text_deltas_and_tool_calls() {
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Checking \"}}]}\n\n".into(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"status.\"}}]}\n\n".into(),
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_abc\",\"type\":\"function\",\"function\":{\"name\":\"helios_status\",\"arguments\":\"{\\\"ver\"}}]}}]}\n\n".into(),
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"bose\\\":true}\"}}]}}]}\n\n".into(),
            "data: [DONE]\n\n".into(),
        ];
        let (base_url, captured_rx) = spawn_mock_sse_server(chunks, 0).await;

        let client = ProviderClient::new().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            provider_model: "openai:gpt-4.1-mini".into(),
            base_url: Some(base_url),
            api_key: Some("sk-secret-test".into()),
            messages: vec![ChatMessage::User("status?".into())],
            tools: vec![ToolSpec {
                name: "helios_status".into(),
                description: "Get status".into(),
                parameters: json!({"type":"object","properties":{}}),
            }],
            max_tokens: 512,
        };

        // Ensure Debug never leaks the API key.
        assert!(!format!("{req:?}").contains("sk-secret-test"));

        let turn = client
            .stream_openai_compatible(
                req.base_url.as_deref().unwrap(),
                &parse_provider_model(&req.provider_model).unwrap().model,
                req.api_key.as_deref(),
                &req,
                tx,
                CancelSignal::new(),
            )
            .await
            .unwrap();
        let mut streamed = Vec::new();
        while let Ok(delta) = rx.try_recv() {
            streamed.push(delta);
        }

        assert_eq!(streamed, vec!["Checking ", "status."]);
        assert_eq!(turn.text, "Checking status.");
        assert_eq!(
            turn.tool_calls,
            vec![ToolCallRequest {
                id: "call_abc".into(),
                name: "helios_status".into(),
                arguments: json!({"verbose": true}),
            }]
        );

        let captured = captured_rx.await.unwrap();
        assert!(captured.request_line.starts_with("POST /chat/completions "));
        assert!(captured.headers.to_ascii_lowercase().contains("authorization: bearer sk-secret-test"));
        assert!(captured.body.contains("gpt-4.1-mini"));
    }

    #[tokio::test]
    async fn ollama_works_without_api_key() {
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"Local hello\"}}]}\n\n".into(),
            "data: [DONE]\n\n".into(),
        ];
        let (base_url, captured_rx) = spawn_mock_sse_server(chunks, 0).await;

        let client = ProviderClient::new().unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            provider_model: "ollama:llama3.2".into(),
            base_url: Some(base_url),
            api_key: None,
            messages: vec![ChatMessage::User("hi".into())],
            tools: vec![],
            max_tokens: 256,
        };

        let turn = client.stream_turn(&req, tx, CancelSignal::new()).await.unwrap();
        assert_eq!(turn.text, "Local hello");
        let captured = captured_rx.await.unwrap();
        assert!(!captured.headers.to_ascii_lowercase().contains("authorization:"));
    }

    #[tokio::test]
    async fn anthropic_streams_text_and_tool_use() {
        let chunks = vec![
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n".into(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Let me \"}}\n\n".into(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"retile.\"}}\n\n".into(),
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n".into(),
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_01\",\"name\":\"helios_set_tiling_layout\",\"input\":{}}}\n\n".into(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"layout\\\":\"}}\n\n".into(),
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"code\\\"}\"}}\n\n".into(),
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n".into(),
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
        ];
        let (base_url, captured_rx) = spawn_mock_sse_server(chunks, 0).await;

        let client = ProviderClient::new().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            provider_model: "anthropic:claude-sonnet-4-5".into(),
            base_url: Some(base_url),
            api_key: Some("sk-ant-test".into()),
            messages: vec![ChatMessage::System("Be helpful.".into()), ChatMessage::User("Tile code".into())],
            tools: vec![ToolSpec {
                name: "helios_set_tiling_layout".into(),
                description: "Set tiling layout".into(),
                parameters: json!({"type":"object","properties":{"layout":{"type":"string"}}}),
            }],
            max_tokens: 1024,
        };

        let turn = client
            .stream_anthropic(
                req.base_url.as_deref().unwrap(),
                &parse_provider_model(&req.provider_model).unwrap().model,
                req.api_key.as_deref().unwrap(),
                &req,
                tx,
                CancelSignal::new(),
            )
            .await
            .unwrap();
        let mut streamed = Vec::new();
        while let Ok(d) = rx.try_recv() {
            streamed.push(d);
        }

        assert_eq!(streamed, vec!["Let me ", "retile."]);
        assert_eq!(turn.text, "Let me retile.");
        assert_eq!(
            turn.tool_calls,
            vec![ToolCallRequest {
                id: "toolu_01".into(),
                name: "helios_set_tiling_layout".into(),
                arguments: json!({"layout": "code"}),
            }]
        );

        let captured = captured_rx.await.unwrap();
        assert!(captured.request_line.starts_with("POST /v1/messages "));
        let headers_lower = captured.headers.to_ascii_lowercase();
        assert!(headers_lower.contains("x-api-key: sk-ant-test"));
        assert!(headers_lower.contains("anthropic-version: 2023-06-01"));
    }

    #[tokio::test]
    async fn gemini_streams_text_and_function_calls_using_header_key_only() {
        let chunks = vec![
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Switching \"}]}}]}\n\n".into(),
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"theme.\"},{\"functionCall\":{\"name\":\"helios_set_theme\",\"args\":{\"name\":\"Ink\"}}}]}}]}\n\n".into(),
        ];
        let (base_url, captured_rx) = spawn_mock_sse_server(chunks, 0).await;

        let client = ProviderClient::new().unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let req = TurnRequest {
            provider_model: "gemini:gemini-2.5-flash".into(),
            base_url: Some(base_url),
            api_key: Some("AIza-test-header-key".into()),
            messages: vec![ChatMessage::User("switch to ink theme".into())],
            tools: vec![ToolSpec {
                name: "helios_set_theme".into(),
                description: "Set theme".into(),
                parameters: json!({"type":"object","properties":{"name":{"type":"string"}}}),
            }],
            max_tokens: 512,
        };

        let turn = client
            .stream_gemini(
                req.base_url.as_deref().unwrap(),
                &parse_provider_model(&req.provider_model).unwrap().model,
                req.api_key.as_deref().unwrap(),
                &req,
                tx,
                CancelSignal::new(),
            )
            .await
            .unwrap();
        let mut streamed = Vec::new();
        while let Ok(d) = rx.try_recv() {
            streamed.push(d);
        }

        assert_eq!(streamed, vec!["Switching ", "theme."]);
        assert_eq!(turn.text, "Switching theme.");
        assert_eq!(
            turn.tool_calls,
            vec![ToolCallRequest {
                id: "gemini_call_1".into(),
                name: "helios_set_theme".into(),
                arguments: json!({"name": "Ink"}),
            }]
        );

        let captured = captured_rx.await.unwrap();
        assert!(
            captured.request_line.starts_with("POST /v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse ")
        );
        // Critical security check: API key must be in x-goog-api-key header, NEVER in URL query string.
        assert!(!captured.request_line.contains("AIza-test-header-key"));
        assert!(!captured.request_line.contains("key="));
        assert!(captured.headers.to_ascii_lowercase().contains("x-goog-api-key: aiza-test-header-key"));
    }

    #[tokio::test]
    async fn cancellation_stops_in_flight_stream() {
        let chunks = vec![
            "data: {\"choices\":[{\"delta\":{\"content\":\"One \"}}]}\n\n".into(),
            "data: {\"choices\":[{\"delta\":{\"content\":\"Two\"}}]}\n\n".into(),
            "data: [DONE]\n\n".into(),
        ];
        let (base_url, _rx) = spawn_mock_sse_server(chunks, 150).await;

        let client = ProviderClient::new().unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let cancel = CancelSignal::new();
        let cancel_trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            cancel_trigger.cancel();
        });

        let req = TurnRequest {
            provider_model: "ollama:llama3.2".into(),
            base_url: Some(base_url),
            api_key: None,
            messages: vec![ChatMessage::User("slow".into())],
            tools: vec![],
            max_tokens: 128,
        };

        let err = client.stream_turn(&req, tx, cancel).await.unwrap_err();
        assert!(err.to_string().contains("cancelled"));
    }
}
