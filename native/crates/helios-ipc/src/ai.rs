//! Versioned IPC types and stdio worker framing for the `helios.ai` native plugin.
//!
//! Shell and CLI clients send [`crate::Call::Ai`] requests to `helios-core` over the existing named pipe and
//! subscribe to [`AI_EVENT_TOPIC`] for streaming [`AiEvent`] updates. `helios-core` forwards active requests to
//! the supervised `helios-ai.exe` worker over length-prefixed JSON on stdin/stdout using [`AiWorkerRequest`]
//! and [`AiWorkerMessage`].

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::{ErrorBody, ErrorCode, MAX_FRAME_BYTES, Outcome, ProtocolError};

/// Built-in native plugin id registered in `helios-core`.
pub const AI_PLUGIN_ID: &str = "helios.ai";
/// Event topic published by `helios-core` for streaming [`AiEvent`] payloads.
pub const AI_EVENT_TOPIC: &str = "ai.event";
/// Version of the `helios.ai` request/event contract.
pub const AI_PROTOCOL_VERSION: u32 = 1;

/// Maximum UTF-8 byte length accepted for a single user prompt.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;
/// Maximum byte length accepted for session, run, or approval identifiers.
pub const MAX_AI_ID_BYTES: usize = 128;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiMode {
    #[default]
    Auto,
    Chat,
    Act,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    ReadOnly,
    Mutating,
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepTier {
    Instant,
    Native,
    Mcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AiRequest {
    GetStatus,
    SetEnabled {
        enabled: bool,
    },
    StartRun {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        prompt: String,
        #[serde(default)]
        mode: AiMode,
    },
    StopRun {
        run_id: String,
    },
    ResolveApproval {
        approval_id: String,
        decision: ApprovalDecision,
    },
    GetConfig,
    UpdateConfig {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_model: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_url: Option<String>,
    },
    SetApiKey {
        provider: String,
        key: String,
    },
    ClearApiKey {
        provider: String,
    },
    ListTools,
    ReloadMcp,
    ListSessions,
    GetSession {
        session_id: String,
    },
    ClearHistory,
}

impl AiRequest {
    /// Validates request parameters before forwarding to the worker.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let invalid = |msg: &str| Err(ProtocolError::Invalid(msg.to_owned()));
        match self {
            AiRequest::StartRun { session_id, prompt, .. } => {
                if prompt.trim().is_empty() {
                    return invalid("ai prompt must not be empty");
                }
                if prompt.len() > MAX_PROMPT_BYTES {
                    return invalid("ai prompt exceeds maximum length");
                }
                if let Some(id) = session_id
                    && !is_valid_ai_id(id)
                {
                    return invalid("ai session_id");
                }
                Ok(())
            }
            AiRequest::StopRun { run_id } => {
                if !is_valid_ai_id(run_id) {
                    return invalid("ai run_id");
                }
                Ok(())
            }
            AiRequest::ResolveApproval { approval_id, .. } => {
                if !is_valid_ai_id(approval_id) {
                    return invalid("ai approval_id");
                }
                Ok(())
            }
            AiRequest::UpdateConfig { provider_model, base_url } => {
                if let Some(pm) = provider_model
                    && (pm.trim().is_empty() || pm.len() > 256)
                {
                    return invalid("ai provider_model");
                }
                if let Some(url) = base_url
                    && url.len() > 512
                {
                    return invalid("ai base_url");
                }
                Ok(())
            }
            AiRequest::SetApiKey { provider, key } => {
                if !is_valid_provider(provider) {
                    return invalid("ai provider");
                }
                if key.trim().is_empty() || key.len() > 4096 {
                    return invalid("ai api key");
                }
                Ok(())
            }
            AiRequest::ClearApiKey { provider } => {
                if !is_valid_provider(provider) {
                    return invalid("ai provider");
                }
                Ok(())
            }
            AiRequest::GetSession { session_id } => {
                if !is_valid_ai_id(session_id) {
                    return invalid("ai session_id");
                }
                Ok(())
            }
            AiRequest::GetStatus
            | AiRequest::SetEnabled { .. }
            | AiRequest::GetConfig
            | AiRequest::ListTools
            | AiRequest::ReloadMcp
            | AiRequest::ListSessions
            | AiRequest::ClearHistory => Ok(()),
        }
    }
}

fn is_valid_ai_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_AI_ID_BYTES && !id.bytes().any(|b| b.is_ascii_control())
}

fn is_valid_provider(provider: &str) -> bool {
    !provider.is_empty()
        && provider.len() <= 64
        && provider.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && provider.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum AiEvent {
    RunStarted {
        run_id: String,
        session_id: String,
    },
    TokenDelta {
        run_id: String,
        text: String,
    },
    StepStarted {
        run_id: String,
        step_id: String,
        tier: StepTier,
        tool_name: String,
        summary: String,
    },
    StepFinished {
        run_id: String,
        step_id: String,
        ok: bool,
        summary: String,
        duration_ms: u64,
    },
    ApprovalRequired {
        run_id: String,
        approval_id: String,
        risk: RiskLevel,
        tool_name: String,
        title: String,
        preview: String,
    },
    RunFinished {
        run_id: String,
        status: RunStatus,
        final_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
}

// ---- Response Payloads ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiStatus {
    pub enabled: bool,
    pub running: bool,
    pub safe_mode: bool,
    pub binary_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_model: Option<String>,
    #[serde(default)]
    pub mcp_servers: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiStartRunResult {
    pub run_id: String,
    pub session_id: String,
}

/// Public view of AI configuration. Never contains raw API keys.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiConfigView {
    pub provider_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub max_steps: u32,
    #[serde(default)]
    pub configured_providers: Vec<String>,
    pub mcp_config_path: String,
    #[serde(default)]
    pub mcp_server_count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiToolInfo {
    pub name: String,
    pub tier: StepTier,
    pub risk: RiskLevel,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at_ms: u64,
    pub message_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSessionMessage {
    pub role: String,
    pub content: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiSessionDetail {
    pub id: String,
    pub title: String,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub messages: Vec<AiSessionMessage>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiMcpReloadResult {
    pub server_count: u32,
    pub tool_count: u32,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// ---- Worker Stdio Wire Framing ----

/// Request sent from `helios-core` to `helios-ai.exe` over stdin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiWorkerRequest {
    pub id: u64,
    pub request: AiRequest,
}

/// Message sent from `helios-ai.exe` to `helios-core` over stdout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AiWorkerMessage {
    Response {
        id: u64,
        #[serde(flatten)]
        outcome: Outcome,
    },
    Event(AiEvent),
}

impl AiWorkerMessage {
    pub fn ok(id: u64, value: impl Serialize) -> Self {
        let outcome = match serde_json::to_value(value) {
            Ok(value) => Outcome::Ok(value),
            Err(error) => Outcome::Error(ErrorBody { code: ErrorCode::Internal, message: error.to_string() }),
        };
        Self::Response { id, outcome }
    }

    pub fn error(id: u64, code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Response { id, outcome: Outcome::Error(ErrorBody { code, message: message.into() }) }
    }
}

fn encode_json<T: Serialize>(value: &T) -> Result<Vec<u8>, ProtocolError> {
    let body = serde_json::to_vec(value).map_err(|error| ProtocolError::Malformed(error.to_string()))?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    let mut bytes = Vec::with_capacity(4 + body.len());
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

async fn read_json<R: AsyncRead + Unpin, T: for<'de> Deserialize<'de>>(
    reader: &mut R,
) -> std::io::Result<Option<Result<T, ProtocolError>>> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 {
        return Ok(Some(Err(ProtocolError::EmptyFrame)));
    }
    if length > MAX_FRAME_BYTES {
        return Ok(Some(Err(ProtocolError::FrameTooLarge(length))));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body).map_err(|error| ProtocolError::Malformed(error.to_string()))))
}

async fn write_json<W: AsyncWrite + Unpin, T: Serialize>(writer: &mut W, value: &T) -> std::io::Result<()> {
    let bytes = encode_json(value).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

pub async fn read_worker_request<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Result<AiWorkerRequest, ProtocolError>>> {
    read_json(reader).await
}

pub async fn write_worker_request<W: AsyncWrite + Unpin>(
    writer: &mut W,
    request: &AiWorkerRequest,
) -> std::io::Result<()> {
    write_json(writer, request).await
}

pub async fn read_worker_message<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Result<AiWorkerMessage, ProtocolError>>> {
    read_json(reader).await
}

pub async fn write_worker_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &AiWorkerMessage,
) -> std::io::Result<()> {
    write_json(writer, message).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Call, Frame, Request};
    use serde_json::json;

    #[test]
    fn pins_ai_request_json_shapes() {
        let cases: Vec<(AiRequest, serde_json::Value)> = vec![
            (AiRequest::GetStatus, json!({ "action": "get_status" })),
            (AiRequest::SetEnabled { enabled: true }, json!({ "action": "set_enabled", "enabled": true })),
            (
                AiRequest::StartRun { session_id: None, prompt: "switch to work".into(), mode: AiMode::Auto },
                json!({ "action": "start_run", "prompt": "switch to work", "mode": "auto" }),
            ),
            (
                AiRequest::StartRun { session_id: Some("sess-1".into()), prompt: "explain".into(), mode: AiMode::Chat },
                json!({ "action": "start_run", "session_id": "sess-1", "prompt": "explain", "mode": "chat" }),
            ),
            (AiRequest::StopRun { run_id: "run-7".into() }, json!({ "action": "stop_run", "run_id": "run-7" })),
            (
                AiRequest::ResolveApproval { approval_id: "appr-9".into(), decision: ApprovalDecision::AllowOnce },
                json!({ "action": "resolve_approval", "approval_id": "appr-9", "decision": "allow_once" }),
            ),
            (
                AiRequest::ResolveApproval { approval_id: "appr-9".into(), decision: ApprovalDecision::Deny },
                json!({ "action": "resolve_approval", "approval_id": "appr-9", "decision": "deny" }),
            ),
            (AiRequest::GetConfig, json!({ "action": "get_config" })),
            (
                AiRequest::UpdateConfig {
                    provider_model: Some("openai:gpt-4.1-mini".into()),
                    base_url: Some("https://api.openai.com/v1".into()),
                },
                json!({
                    "action": "update_config",
                    "provider_model": "openai:gpt-4.1-mini",
                    "base_url": "https://api.openai.com/v1"
                }),
            ),
            (
                AiRequest::SetApiKey { provider: "openai".into(), key: "sk-test".into() },
                json!({ "action": "set_api_key", "provider": "openai", "key": "sk-test" }),
            ),
            (
                AiRequest::ClearApiKey { provider: "openai".into() },
                json!({ "action": "clear_api_key", "provider": "openai" }),
            ),
            (AiRequest::ListTools, json!({ "action": "list_tools" })),
            (AiRequest::ReloadMcp, json!({ "action": "reload_mcp" })),
            (AiRequest::ListSessions, json!({ "action": "list_sessions" })),
            (
                AiRequest::GetSession { session_id: "sess-1".into() },
                json!({ "action": "get_session", "session_id": "sess-1" }),
            ),
            (AiRequest::ClearHistory, json!({ "action": "clear_history" })),
        ];

        for (req, expected) in cases {
            let value = serde_json::to_value(&req).unwrap();
            assert_eq!(value, expected);
            let round_trip: AiRequest = serde_json::from_value(value).unwrap();
            assert_eq!(round_trip, req);
        }

        // Verify StartRun defaults mode to Auto when omitted.
        let parsed: AiRequest = serde_json::from_value(json!({ "action": "start_run", "prompt": "hi" })).unwrap();
        assert_eq!(parsed, AiRequest::StartRun { session_id: None, prompt: "hi".into(), mode: AiMode::Auto });
    }

    #[test]
    fn pins_call_ai_frame_shape() {
        let frame = Frame::Request(Request {
            id: 42,
            timeout_ms: Some(5000),
            call: Call::Ai {
                request: AiRequest::StartRun { session_id: None, prompt: "tile code".into(), mode: AiMode::Act },
            },
        });
        let value = serde_json::to_value(&frame).unwrap();
        assert_eq!(
            value,
            json!({
                "kind": "request",
                "id": 42,
                "timeout_ms": 5000,
                "call": {
                    "method": "ai",
                    "params": {
                        "request": {
                            "action": "start_run",
                            "prompt": "tile code",
                            "mode": "act"
                        }
                    }
                }
            })
        );
        let decoded: Frame = serde_json::from_value(value).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn pins_ai_event_json_shapes() {
        let cases: Vec<(AiEvent, serde_json::Value)> = vec![
            (
                AiEvent::RunStarted { run_id: "r1".into(), session_id: "s1".into() },
                json!({ "event": "run_started", "run_id": "r1", "session_id": "s1" }),
            ),
            (
                AiEvent::TokenDelta { run_id: "r1".into(), text: "Hello".into() },
                json!({ "event": "token_delta", "run_id": "r1", "text": "Hello" }),
            ),
            (
                AiEvent::StepStarted {
                    run_id: "r1".into(),
                    step_id: "st1".into(),
                    tier: StepTier::Native,
                    tool_name: "helios_status".into(),
                    summary: "Checking status".into(),
                },
                json!({
                    "event": "step_started",
                    "run_id": "r1",
                    "step_id": "st1",
                    "tier": "native",
                    "tool_name": "helios_status",
                    "summary": "Checking status"
                }),
            ),
            (
                AiEvent::StepFinished {
                    run_id: "r1".into(),
                    step_id: "st1".into(),
                    ok: true,
                    summary: "OK".into(),
                    duration_ms: 12,
                },
                json!({
                    "event": "step_finished",
                    "run_id": "r1",
                    "step_id": "st1",
                    "ok": true,
                    "summary": "OK",
                    "duration_ms": 12
                }),
            ),
            (
                AiEvent::ApprovalRequired {
                    run_id: "r1".into(),
                    approval_id: "a1".into(),
                    risk: RiskLevel::Destructive,
                    tool_name: "shell_run".into(),
                    title: "Run shell command".into(),
                    preview: "git clean -fd".into(),
                },
                json!({
                    "event": "approval_required",
                    "run_id": "r1",
                    "approval_id": "a1",
                    "risk": "destructive",
                    "tool_name": "shell_run",
                    "title": "Run shell command",
                    "preview": "git clean -fd"
                }),
            ),
            (
                AiEvent::RunFinished {
                    run_id: "r1".into(),
                    status: RunStatus::Completed,
                    final_text: "Done".into(),
                    error: None,
                },
                json!({
                    "event": "run_finished",
                    "run_id": "r1",
                    "status": "completed",
                    "final_text": "Done"
                }),
            ),
            (
                AiEvent::RunFinished {
                    run_id: "r1".into(),
                    status: RunStatus::Failed,
                    final_text: String::new(),
                    error: Some("provider timeout".into()),
                },
                json!({
                    "event": "run_finished",
                    "run_id": "r1",
                    "status": "failed",
                    "final_text": "",
                    "error": "provider timeout"
                }),
            ),
        ];

        for (event, expected) in cases {
            let value = serde_json::to_value(&event).unwrap();
            assert_eq!(value, expected);
            let round_trip: AiEvent = serde_json::from_value(value).unwrap();
            assert_eq!(round_trip, event);
        }
    }

    #[test]
    fn response_payload_structs_round_trip() {
        let status = AiStatus {
            enabled: true,
            running: true,
            safe_mode: false,
            binary_available: true,
            active_run_id: Some("r1".into()),
            provider_model: Some("openai:gpt-4.1-mini".into()),
            mcp_servers: 2,
            error: None,
        };
        assert_eq!(serde_json::from_value::<AiStatus>(serde_json::to_value(&status).unwrap()).unwrap(), status);

        let start = AiStartRunResult { run_id: "r1".into(), session_id: "s1".into() };
        assert_eq!(serde_json::from_value::<AiStartRunResult>(serde_json::to_value(&start).unwrap()).unwrap(), start);

        let cfg = AiConfigView {
            provider_model: "anthropic:claude-sonnet-4-5".into(),
            base_url: None,
            max_steps: 10,
            configured_providers: vec!["anthropic".into()],
            mcp_config_path: r"C:\Users\me\AppData\Local\Helios\ai\mcp.json".into(),
            mcp_server_count: 1,
        };
        assert_eq!(serde_json::from_value::<AiConfigView>(serde_json::to_value(&cfg).unwrap()).unwrap(), cfg);

        let tool = AiToolInfo {
            name: "mcp.github.list_issues".into(),
            tier: StepTier::Mcp,
            risk: RiskLevel::ReadOnly,
            description: "List issues".into(),
        };
        assert_eq!(serde_json::from_value::<AiToolInfo>(serde_json::to_value(&tool).unwrap()).unwrap(), tool);

        let summary = AiSessionSummary {
            id: "s1".into(),
            title: "Switch workspace".into(),
            updated_at_ms: 1_700_000_000_000,
            message_count: 2,
        };
        assert_eq!(
            serde_json::from_value::<AiSessionSummary>(serde_json::to_value(&summary).unwrap()).unwrap(),
            summary
        );

        let detail = AiSessionDetail {
            id: "s1".into(),
            title: "Switch workspace".into(),
            updated_at_ms: 1_700_000_000_000,
            messages: vec![AiSessionMessage {
                role: "user".into(),
                content: "switch to work".into(),
                timestamp_ms: 1_700_000_000_000,
            }],
        };
        assert_eq!(serde_json::from_value::<AiSessionDetail>(serde_json::to_value(&detail).unwrap()).unwrap(), detail);

        let reload = AiMcpReloadResult { server_count: 1, tool_count: 5, warnings: vec!["slow server".into()] };
        assert_eq!(
            serde_json::from_value::<AiMcpReloadResult>(serde_json::to_value(&reload).unwrap()).unwrap(),
            reload
        );
    }

    #[test]
    fn validates_ai_requests() {
        let wrap = |request| Request { id: 1, timeout_ms: None, call: Call::Ai { request } };

        assert!(wrap(AiRequest::GetStatus).validate().is_ok());
        assert!(
            wrap(AiRequest::StartRun { session_id: None, prompt: "   ".into(), mode: AiMode::Auto })
                .validate()
                .is_err()
        );
        assert!(
            wrap(AiRequest::StartRun {
                session_id: None,
                prompt: "a".repeat(MAX_PROMPT_BYTES + 1),
                mode: AiMode::Auto,
            })
            .validate()
            .is_err()
        );
        assert!(
            wrap(AiRequest::StartRun {
                session_id: Some("bad\nid".into()),
                prompt: "hello".into(),
                mode: AiMode::Auto,
            })
            .validate()
            .is_err()
        );
        assert!(wrap(AiRequest::StopRun { run_id: String::new() }).validate().is_err());
        assert!(
            wrap(AiRequest::ResolveApproval { approval_id: String::new(), decision: ApprovalDecision::Deny })
                .validate()
                .is_err()
        );
        assert!(wrap(AiRequest::SetApiKey { provider: "OpenAI".into(), key: "sk-1".into() }).validate().is_err());
        assert!(wrap(AiRequest::SetApiKey { provider: "openai".into(), key: "  ".into() }).validate().is_err());
        assert!(wrap(AiRequest::SetApiKey { provider: "openai".into(), key: "sk-1".into() }).validate().is_ok());
        assert!(wrap(AiRequest::ClearApiKey { provider: "../bad".into() }).validate().is_err());
        assert!(wrap(AiRequest::GetSession { session_id: "sess-1".into() }).validate().is_ok());
    }

    #[tokio::test]
    async fn worker_frames_round_trip() {
        let req = AiWorkerRequest {
            id: 9,
            request: AiRequest::StartRun { session_id: Some("s1".into()), prompt: "status".into(), mode: AiMode::Auto },
        };
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        write_worker_request(&mut tx, &req).await.unwrap();
        drop(tx);
        assert_eq!(read_worker_request(&mut rx).await.unwrap().unwrap().unwrap(), req);
        assert!(read_worker_request(&mut rx).await.unwrap().is_none());

        let messages = vec![
            AiWorkerMessage::ok(9, AiStartRunResult { run_id: "r1".into(), session_id: "s1".into() }),
            AiWorkerMessage::error(10, ErrorCode::PluginFailed, "boom"),
            AiWorkerMessage::Event(AiEvent::RunStarted { run_id: "r1".into(), session_id: "s1".into() }),
            AiWorkerMessage::Event(AiEvent::TokenDelta { run_id: "r1".into(), text: "hi".into() }),
            AiWorkerMessage::Event(AiEvent::StepStarted {
                run_id: "r1".into(),
                step_id: "st1".into(),
                tier: StepTier::Instant,
                tool_name: "switch_workspace".into(),
                summary: "Switching to work".into(),
            }),
            AiWorkerMessage::Event(AiEvent::StepFinished {
                run_id: "r1".into(),
                step_id: "st1".into(),
                ok: true,
                summary: "Switched".into(),
                duration_ms: 2,
            }),
            AiWorkerMessage::Event(AiEvent::ApprovalRequired {
                run_id: "r1".into(),
                approval_id: "ap1".into(),
                risk: RiskLevel::Mutating,
                tool_name: "clipboard_set".into(),
                title: "Write clipboard".into(),
                preview: "hello".into(),
            }),
            AiWorkerMessage::Event(AiEvent::RunFinished {
                run_id: "r1".into(),
                status: RunStatus::Completed,
                final_text: "Switched to work.".into(),
                error: None,
            }),
        ];

        let (mut tx, mut rx) = tokio::io::duplex(8192);
        for msg in &messages {
            write_worker_message(&mut tx, msg).await.unwrap();
        }
        drop(tx);
        for expected in &messages {
            let actual = read_worker_message(&mut rx).await.unwrap().unwrap().unwrap();
            assert_eq!(&actual, expected);
        }
        assert!(read_worker_message(&mut rx).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn worker_frames_reject_oversized_and_empty() {
        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_all(&0u32.to_le_bytes()).await.unwrap();
        assert_eq!(read_worker_message(&mut rx).await.unwrap().unwrap(), Err(ProtocolError::EmptyFrame));

        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_all(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes()).await.unwrap();
        assert_eq!(
            read_worker_request(&mut rx).await.unwrap().unwrap(),
            Err(ProtocolError::FrameTooLarge(MAX_FRAME_BYTES + 1))
        );
    }
}
