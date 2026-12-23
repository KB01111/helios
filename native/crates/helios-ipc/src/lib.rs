//! The Helios Core wire protocol.
//!
//! Each frame is a little-endian `u32` byte length followed by one UTF-8 JSON object. Frames larger than
//! [`MAX_FRAME_BYTES`] are rejected before any allocation, so a misbehaving peer cannot exhaust memory.
//! A connection starts with a `hello` request that negotiates [`PROTOCOL_VERSION`]; every other call is refused
//! until it succeeds.
//!
//! The C# client in `src/Helios.Plugin.Client` mirrors these types. `tests/protocol.rs` pins the JSON shape so a
//! change on either side fails a test instead of a running shell.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub mod ai;
pub mod shell;
mod widget;
pub use widget::{Emphasis, Node, NodeKind, Widget, WidgetError};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
/// Upper bound for a request's own timeout. Longer work must report progress through events instead.
pub const MAX_TIMEOUT_MS: u32 = 30_000;
pub const DEFAULT_TIMEOUT_MS: u32 = 5_000;

/// One message on the pipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Frame {
    Request(Request),
    Response(Response),
    Event(Event),
    /// Asks the server to stop waiting for request `id`. The server answers it with a `cancelled` error.
    Cancel {
        id: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u32>,
    pub call: Call,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Call {
    Hello {
        protocol: u32,
        client: String,
    },
    Health,
    Shutdown,
    ListPlugins,
    /// Enables or disables a plugin. Enabling records the capabilities the user granted.
    SetPluginEnabled {
        plugin: String,
        enabled: bool,
        #[serde(default)]
        granted: Vec<String>,
    },
    ListCommands,
    Invoke {
        plugin: String,
        command: String,
        #[serde(default)]
        args: Value,
    },
    Render {
        plugin: String,
        surface: String,
    },
    SetPolicy {
        state: ResourceState,
    },
    Subscribe {
        topics: Vec<String>,
    },
    /// Forwards a request to the built-in `helios.ai` native plugin.
    Ai {
        request: ai::AiRequest,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Value),
    Error(ErrorBody),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidRequest,
    UnsupportedVersion,
    HandshakeRequired,
    NotFound,
    PermissionDenied,
    Disabled,
    Suspended,
    PluginFailed,
    BudgetExceeded,
    Timeout,
    Cancelled,
    Busy,
    ShuttingDown,
    Internal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub topic: String,
    pub payload: Value,
}

/// The shell's session state. Mirrors `Helios.Library.SessionState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceState {
    Startup,
    Foreground,
    Productivity,
    Game,
    Overlay,
    Idle,
    Suspended,
    Recovery,
}

impl ResourceState {
    /// Plugins that asked to be suspended during games stop receiving calls in these states.
    pub fn suspends_gaming_plugins(self) -> bool {
        matches!(self, ResourceState::Game | ResourceState::Suspended)
    }
}

// ---- Results ----

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HelloResult {
    pub protocol: u32,
    pub server: String,
    pub safe_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthResult {
    pub uptime_ms: u64,
    pub plugins_running: u32,
    pub policy: ResourceState,
    pub safe_mode: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    /// Enabled, not instantiated yet (loads on first use).
    Ready,
    Running,
    Suspended,
    Disabled,
    /// Needs the user to grant requested permissions before it can be enabled.
    NeedsConsent,
    /// Crashed or exceeded its budget too often; stays off until the user re-enables it.
    Faulted,
    /// The manifest or module is invalid, or the build cannot run it.
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub runtime: String,
    pub bundled: bool,
    pub state: PluginState,
    pub requested: Vec<String>,
    pub granted: Vec<String>,
    pub surfaces: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub stats: PluginStats,
}

/// Resource accounting for one plugin since Helios Core started.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginStats {
    pub calls: u64,
    pub failures: u64,
    pub fuel_consumed: u64,
    pub peak_memory_bytes: u64,
    pub total_call_micros: u64,
    pub instantiations: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandInfo {
    pub plugin: String,
    pub id: String,
    pub title: String,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InvokeResult {
    pub message: String,
}

// ---- Validation ----

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProtocolError {
    #[error("frame of {0} bytes exceeds the {MAX_FRAME_BYTES} byte limit")]
    FrameTooLarge(usize),
    #[error("empty frame")]
    EmptyFrame,
    #[error("malformed frame: {0}")]
    Malformed(String),
    #[error("invalid request: {0}")]
    Invalid(String),
}

const MAX_TEXT: usize = 256;

/// A plugin or command id: lowercase ASCII letters, digits, `.`, `_` and `-`, starting with a letter or digit.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().next().is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

pub const SURFACES: [&str; 4] = ["dynamic_bar", "control_center", "workspace", "island"];

impl Request {
    /// Checks everything the server relies on before dispatching. Values are never trusted past this point.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        let invalid = |message: &str| Err(ProtocolError::Invalid(message.to_owned()));
        if self.id == 0 {
            return invalid("id must be non-zero");
        }
        if self.timeout_ms.is_some_and(|timeout| timeout == 0 || timeout > MAX_TIMEOUT_MS) {
            return invalid("timeout_ms must be between 1 and 30000");
        }
        match &self.call {
            Call::Hello { client, .. } if client.is_empty() || client.len() > MAX_TEXT => invalid("client name"),
            Call::SetPluginEnabled { plugin, granted, .. } => {
                if !is_valid_id(plugin) {
                    return invalid("plugin id");
                }
                if granted.len() > 16 || granted.iter().any(|key| key.len() > 32) {
                    return invalid("granted capabilities");
                }
                Ok(())
            }
            Call::Invoke { plugin, command, .. } if !is_valid_id(plugin) || !is_valid_id(command) => {
                invalid("plugin or command id")
            }
            Call::Render { plugin, surface } if !is_valid_id(plugin) || !SURFACES.contains(&surface.as_str()) => {
                invalid("plugin id or surface")
            }
            Call::Subscribe { topics } if topics.len() > 16 || topics.iter().any(|t| t.is_empty() || t.len() > 64) => {
                invalid("topics")
            }
            Call::Ai { request } => request.validate(),
            _ => Ok(()),
        }
    }

    pub fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(u64::from(self.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS)))
    }
}

impl Response {
    pub fn ok(id: u64, value: impl Serialize) -> Self {
        let outcome = match serde_json::to_value(value) {
            Ok(value) => Outcome::Ok(value),
            Err(error) => Outcome::Error(ErrorBody { code: ErrorCode::Internal, message: error.to_string() }),
        };
        Self { id, outcome }
    }

    pub fn error(id: u64, code: ErrorCode, message: impl Into<String>) -> Self {
        Self { id, outcome: Outcome::Error(ErrorBody { code, message: message.into() }) }
    }
}

// ---- Framing ----

pub fn encode(frame: &Frame) -> Result<Vec<u8>, ProtocolError> {
    let body = serde_json::to_vec(frame).map_err(|error| ProtocolError::Malformed(error.to_string()))?;
    if body.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge(body.len()));
    }
    let mut bytes = Vec::with_capacity(4 + body.len());
    bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&body);
    Ok(bytes)
}

pub fn decode(body: &[u8]) -> Result<Frame, ProtocolError> {
    serde_json::from_slice(body).map_err(|error| ProtocolError::Malformed(error.to_string()))
}

/// Reads one frame. Returns `Ok(None)` when the peer closed the connection cleanly between frames.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<Option<Result<Frame, ProtocolError>>> {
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
        // The stream cannot be resynchronized safely; the caller closes the connection.
        return Ok(Some(Err(ProtocolError::FrameTooLarge(length))));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(decode(&body)))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, frame: &Frame) -> std::io::Result<()> {
    let bytes = encode(frame).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(call: Call) -> Request {
        Request { id: 1, timeout_ms: None, call }
    }

    #[test]
    fn request_json_shape_is_stable() {
        let frame = Frame::Request(Request {
            id: 7,
            timeout_ms: Some(250),
            call: Call::Invoke { plugin: "helios.focus".into(), command: "start".into(), args: json!({"minutes": 25}) },
        });
        let value = serde_json::to_value(&frame).unwrap();
        assert_eq!(
            value,
            json!({
                "kind": "request", "id": 7, "timeout_ms": 250,
                "call": { "method": "invoke", "params": { "plugin": "helios.focus", "command": "start", "args": { "minutes": 25 } } }
            })
        );
    }

    #[test]
    fn unit_calls_have_no_params() {
        let value = serde_json::to_value(Frame::Request(request(Call::Health))).unwrap();
        assert_eq!(value, json!({ "kind": "request", "id": 1, "call": { "method": "health" } }));
    }

    #[test]
    fn response_json_shape_is_stable() {
        let ok =
            serde_json::to_value(Frame::Response(Response::ok(3, InvokeResult { message: "Done".into() }))).unwrap();
        assert_eq!(ok, json!({ "kind": "response", "id": 3, "ok": { "message": "Done" } }));
        let error =
            serde_json::to_value(Frame::Response(Response::error(4, ErrorCode::BudgetExceeded, "slow"))).unwrap();
        assert_eq!(
            error,
            json!({ "kind": "response", "id": 4, "error": { "code": "budget_exceeded", "message": "slow" } })
        );
    }

    #[test]
    fn validation_rejects_bad_ids_and_timeouts() {
        assert!(Request { id: 0, ..request(Call::Health) }.validate().is_err());
        assert!(Request { timeout_ms: Some(0), ..request(Call::Health) }.validate().is_err());
        assert!(Request { timeout_ms: Some(60_000), ..request(Call::Health) }.validate().is_err());
        let invoke = |plugin: &str, command: &str| {
            request(Call::Invoke { plugin: plugin.into(), command: command.into(), args: Value::Null })
        };
        assert!(invoke("helios.focus", "start").validate().is_ok());
        assert!(invoke("../evil", "start").validate().is_err());
        assert!(invoke("Helios", "start").validate().is_err());
        assert!(invoke("helios.focus", "").validate().is_err());
        let render = |surface: &str| request(Call::Render { plugin: "helios.focus".into(), surface: surface.into() });
        assert!(render("island").validate().is_ok());
        assert!(render("desktop").validate().is_err());
    }

    #[tokio::test]
    async fn frames_round_trip_through_a_stream() {
        let frame = Frame::Event(Event { topic: "plugin.state".into(), payload: json!({ "id": "helios.focus" }) });
        let (mut client, mut server) = tokio::io::duplex(1024);
        write_frame(&mut client, &frame).await.unwrap();
        drop(client);
        assert_eq!(read_frame(&mut server).await.unwrap().unwrap().unwrap(), frame);
        assert!(read_frame(&mut server).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn oversized_frames_are_rejected_without_reading_the_body() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes()).await.unwrap();
        let result = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(result, Err(ProtocolError::FrameTooLarge(MAX_FRAME_BYTES + 1)));
    }

    #[tokio::test]
    async fn garbage_is_malformed_not_a_panic() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&3u32.to_le_bytes()).await.unwrap();
        client.write_all(b"{x}").await.unwrap();
        assert!(matches!(read_frame(&mut server).await.unwrap().unwrap(), Err(ProtocolError::Malformed(_))));
    }

    #[test]
    fn ids_are_restricted() {
        assert!(is_valid_id("helios.music"));
        assert!(is_valid_id("a-b_c.1"));
        assert!(!is_valid_id(""));
        assert!(!is_valid_id(".hidden"));
        assert!(!is_valid_id("UPPER"));
        assert!(!is_valid_id(&"a".repeat(65)));
    }
}
