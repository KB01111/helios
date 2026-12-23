//! The desktop shell protocol: `helios-gpui-shell` (the always-on desktop, pipe server) and the WinUI 3 hub
//! (Settings and configuration, on demand, pipe client).
//!
//! Same framing as the Core protocol: a little-endian `u32` length, then one UTF-8 JSON object, at most
//! [`MAX_SHELL_FRAME_BYTES`]. Project edits are acknowledged; state the other side needs on
//! connect (the mode, the running windows) is sent again after `hello`. Blocking `std::io` on purpose: the shell
//! runs it on a dedicated thread next to GPUI's own loop, with no async runtime.
//!
//! `Helios.Plugin.Client/ShellLink.cs` mirrors these types; the tests below pin the JSON shape for both sides.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};

pub const SHELL_PROTOCOL_VERSION: u32 = 1;
pub const MAX_SHELL_FRAME_BYTES: usize = 64 * 1024;
/// Pipe name prefix. The full name adds the user's SID (`\\.\pipe\helios-shell-ipc-S-1-5-21-…`), so two users
/// signed in to one PC each get their own shell, as with Helios Core.
pub const SHELL_PIPE_PREFIX: &str = r"\\.\pipe\helios-shell-ipc";

pub fn shell_pipe_name(user_sid: &str) -> String {
    format!("{SHELL_PIPE_PREFIX}-{user_sid}")
}

/// The top-bar workspace modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellMode {
    Work,
    Play,
    Games,
}

/// One application window the dock shows as running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningApp {
    /// Full path of the executable, the dock's grouping key.
    pub path: String,
    pub title: String,
    pub windows: u32,
    pub focused: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum OperatorAction {
    Status,
    Workspaces,
    Switch { id: Option<String> },
    Create { name: String },
    Rename { id: String, name: String },
    Delete { id: String },
    Toggle,
    Retile,
    Layout { name: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ShellMessage {
    /// Optional v1 extension. One request per CLI session. Replies are never broadcast.
    Operator {
        action: OperatorAction,
    },
    OperatorResult {
        result: serde_json::Value,
        error: Option<String>,
    },
    WorkspaceEdit {
        request_id: u64,
        operation: String,
        id: Option<String>,
        name: Option<String>,
    },
    WorkspaceEditResult {
        request_id: u64,
        id: Option<String>,
        error: Option<String>,
    },
    /// First message from each side. A peer with another protocol version is disconnected.
    Hello {
        protocol: u32,
        client: String,
    },
    /// Shell → hub after `hello`, and on every change; hub → shell to switch.
    Mode {
        mode: ShellMode,
    },
    /// Shell → hub: show Settings, at `page` when given (for example `desktop` or `appearance`).
    OpenSettings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<String>,
    },
    /// Either way: theme.json changed. The file watcher normally catches it; this is for writes it may coalesce.
    ThemeChanged,
    /// Shell → hub: update the workspace's project folder. Older shells also accepted these from the hub.
    PinFolder {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
    },
    UnpinFolder {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<u64>,
    },
    /// Hub → shell: applied if there is no error. Retryable failures leave the edit queued.
    ProjectEditResult {
        request_id: u64,
        error: Option<String>,
        #[serde(default)]
        retryable: bool,
    },
    /// Hub or secondary shell instance → shell: bring the shell forward and optionally switch presentation mode.
    Show {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        windowed: Option<bool>,
    },
    /// Hub → shell: launch a file, folder, URL or `shell:AppsFolder\…` target from the shell.
    Launch {
        target: String,
    },
    DisplayOff,
    Lock,
    /// Shell → hub: the dock's running applications, after `hello` and when the set changes.
    RunningApps {
        apps: Vec<RunningApp>,
    },
    /// Hub → shell: the hub is closing (its process exits after this).
    HubClosing,
    /// Shell → hub after `hello` and whenever it changes: what Helios Desktop's tiler is doing. `revision` grows with
    /// every state one shell sends, so the hub keeps the newest of a connection even if an older one arrives late.
    Tiling {
        revision: u64,
        active: bool,
        #[serde(default)]
        paused: bool,
        #[serde(default)]
        windows: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum ShellFrameError {
    #[error("pipe error: {0}")]
    Io(#[from] std::io::Error),
    #[error("empty frame")]
    Empty,
    #[error("frame of {0} bytes exceeds the {MAX_SHELL_FRAME_BYTES}-byte limit")]
    TooLarge(usize),
    #[error("invalid message: {0}")]
    Json(#[from] serde_json::Error),
}

pub fn encode_shell(message: &ShellMessage) -> Result<Vec<u8>, ShellFrameError> {
    let body = serde_json::to_vec(message)?;
    if body.len() > MAX_SHELL_FRAME_BYTES {
        return Err(ShellFrameError::TooLarge(body.len()));
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

pub fn write_shell<W: Write>(writer: &mut W, message: &ShellMessage) -> Result<(), ShellFrameError> {
    writer.write_all(&encode_shell(message)?)?;
    writer.flush()?;
    Ok(())
}

/// Reads one message. `Ok(None)` is a clean end of stream. After `TooLarge` or `Empty` the stream cannot be
/// resynchronized and the caller must disconnect; a `Json` error leaves the stream aligned on the next frame.
pub fn read_shell<R: Read>(reader: &mut R) -> Result<Option<ShellMessage>, ShellFrameError> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 {
        return Err(ShellFrameError::Empty);
    }
    if length > MAX_SHELL_FRAME_BYTES {
        return Err(ShellFrameError::TooLarge(length));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

/// Async form of [`write_shell`], for a pipe owned by a Tokio runtime (reads and writes on one pipe at once).
pub async fn write_shell_async<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    message: &ShellMessage,
) -> Result<(), ShellFrameError> {
    use tokio::io::AsyncWriteExt;
    writer.write_all(&encode_shell(message)?).await?;
    writer.flush().await?;
    Ok(())
}

/// Async form of [`read_shell`], with the same end-of-stream and error rules.
pub async fn read_shell_async<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<ShellMessage>, ShellFrameError> {
    use tokio::io::AsyncReadExt;
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 {
        return Err(ShellFrameError::Empty);
    }
    if length > MAX_SHELL_FRAME_BYTES {
        return Err(ShellFrameError::TooLarge(length));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn async_and_blocking_codecs_agree() {
        let message = ShellMessage::OpenSettings { page: Some("appearance".into()) };
        let mut stream = Vec::new();
        write_shell_async(&mut stream, &message).await.unwrap();
        assert_eq!(stream, encode_shell(&message).unwrap());
        let mut reader = stream.as_slice();
        assert_eq!(read_shell_async(&mut reader).await.unwrap(), Some(message));
        assert!(read_shell_async(&mut reader).await.unwrap().is_none());
    }

    fn shape(message: &ShellMessage) -> serde_json::Value {
        serde_json::to_value(message).unwrap()
    }

    #[test]
    fn pins_the_json_shape_shared_with_csharp() {
        assert_eq!(
            shape(&ShellMessage::Hello { protocol: 1, client: "helios-hub".into() }),
            json!({ "type": "hello", "protocol": 1, "client": "helios-hub" })
        );
        assert_eq!(shape(&ShellMessage::Mode { mode: ShellMode::Games }), json!({ "type": "mode", "mode": "games" }));
        assert_eq!(shape(&ShellMessage::OpenSettings { page: None }), json!({ "type": "open_settings" }));
        assert_eq!(
            shape(&ShellMessage::OpenSettings { page: Some("desktop".into()) }),
            json!({ "type": "open_settings", "page": "desktop" })
        );
        assert_eq!(shape(&ShellMessage::ThemeChanged), json!({ "type": "theme_changed" }));
        assert_eq!(shape(&ShellMessage::Show { windowed: None }), json!({ "type": "show" }));
        assert_eq!(shape(&ShellMessage::Show { windowed: Some(true) }), json!({ "type": "show", "windowed": true }));
        assert_eq!(shape(&ShellMessage::HubClosing), json!({ "type": "hub_closing" }));
        assert_eq!(
            shape(&ShellMessage::PinFolder { path: r"C:\src".into(), request_id: Some(7) }),
            json!({ "type": "pin_folder", "path": r"C:\src", "request_id": 7 })
        );
        assert_eq!(
            serde_json::from_value::<ShellMessage>(
                json!({ "type": "project_edit_result", "request_id": 7, "error": "busy", "retryable": true })
            )
            .unwrap(),
            ShellMessage::ProjectEditResult { request_id: 7, error: Some("busy".into()), retryable: true }
        );
        assert_eq!(
            serde_json::from_value::<ShellMessage>(json!({ "type": "unpin_folder", "path": r"C:\src" })).unwrap(),
            ShellMessage::UnpinFolder { path: r"C:\src".into(), request_id: None }
        );
        assert_eq!(
            shape(&ShellMessage::Tiling {
                revision: 3,
                active: true,
                paused: false,
                windows: 2,
                workspace: Some("code".into())
            }),
            json!({ "type": "tiling", "revision": 3, "active": true, "paused": false, "windows": 2, "workspace": "code" })
        );
        assert_eq!(
            serde_json::from_value::<ShellMessage>(json!({ "type": "tiling", "revision": 1, "active": false }))
                .unwrap(),
            ShellMessage::Tiling { revision: 1, active: false, paused: false, windows: 0, workspace: None }
        );
        assert!(
            serde_json::from_value::<ShellMessage>(json!({ "type": "tiling", "revision": "x", "active": true }))
                .is_err(),
            "a malformed tiling frame is a JSON error, which the reader skips"
        );
        assert_eq!(
            shape(&ShellMessage::RunningApps {
                apps: vec![RunningApp { path: "C:\\a.exe".into(), title: "A".into(), windows: 2, focused: true }]
            }),
            json!({ "type": "running_apps", "apps": [{ "path": "C:\\a.exe", "title": "A", "windows": 2, "focused": true }] })
        );
    }

    #[test]
    fn round_trips_frames() {
        let messages = [
            ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-gpui-shell".into() },
            ShellMessage::PinFolder { path: "C:\\src\\helios".into(), request_id: None },
            ShellMessage::Launch { target: "shell:AppsFolder\\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into() },
            ShellMessage::DisplayOff,
        ];
        let mut stream = Vec::new();
        for message in &messages {
            write_shell(&mut stream, message).unwrap();
        }
        let mut reader = stream.as_slice();
        for message in &messages {
            assert_eq!(read_shell(&mut reader).unwrap().as_ref(), Some(message));
        }
        assert!(read_shell(&mut reader).unwrap().is_none());
    }

    #[test]
    fn refuses_oversized_and_empty_frames_before_allocating() {
        let mut huge = ((MAX_SHELL_FRAME_BYTES + 1) as u32).to_le_bytes().to_vec();
        huge.extend_from_slice(b"{}");
        assert!(matches!(read_shell(&mut huge.as_slice()), Err(ShellFrameError::TooLarge(_))));
        assert!(matches!(read_shell(&mut [0u8, 0, 0, 0].as_slice()), Err(ShellFrameError::Empty)));
        let unknown = encode_body(br#"{"type":"format_disk"}"#);
        assert!(matches!(read_shell(&mut unknown.as_slice()), Err(ShellFrameError::Json(_))));
    }

    #[test]
    fn truncated_and_corrupted_streams_fail_cleanly() {
        let mut stream = Vec::new();
        write_shell(&mut stream, &ShellMessage::PinFolder { path: "C:\\src\\helios".into(), request_id: Some(7) })
            .unwrap();
        // A stream cut inside a frame body is an error, never a clean end and never a panic. A cut inside the 4-byte
        // header reads as end of stream (no length was received, so there is no frame to lose).
        for cut in 0..stream.len() {
            let result = read_shell(&mut &stream[..cut]);
            if cut < 4 {
                assert!(matches!(result, Ok(None)), "cut {cut}");
            } else {
                assert!(result.is_err(), "cut {cut} decoded {result:?}");
            }
        }
        // Random corruption of the body: the decoder returns something or an error, and never panics or allocates
        // past the cap. A small xorshift keeps the test deterministic without a dependency.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2000 {
            let mut frame = stream.clone();
            let flips = 1 + (next() % 4) as usize;
            for _ in 0..flips {
                let at = (next() as usize) % frame.len();
                frame[at] = next() as u8;
            }
            let _ = read_shell(&mut frame.as_slice());
        }
    }

    #[test]
    fn names_the_pipe_per_user() {
        assert_eq!(shell_pipe_name("S-1-5-21-1"), r"\\.\pipe\helios-shell-ipc-S-1-5-21-1");
    }

    fn encode_body(body: &[u8]) -> Vec<u8> {
        let mut frame = (body.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(body);
        frame
    }
}
