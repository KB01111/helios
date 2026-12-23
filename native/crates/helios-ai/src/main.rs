//! `helios-ai.exe` supervised native AI worker binary.
//!
//! When invoked with `--worker`, communicates exclusively via length-prefixed JSON
//! frames (`AiWorkerRequest` on stdin, `AiWorkerMessage` on stdout) with `helios-core`.
//!
//! Security & framing invariant:
//! - NEVER write non-framed output (logs, prints, panics) to stdout in `--worker` mode.
//! - All diagnostics are routed to `%LOCALAPPDATA%\Helios\ai\helios-ai.log` (or stderr).

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use helios_ai::config;
use helios_ai::runner::AgentRuntime;
use helios_ipc::ai::{AiRequest, AiWorkerMessage, AiWorkerRequest};
use helios_ipc::{ErrorCode, MAX_FRAME_BYTES, ProtocolError};
use serde_json::json;
use tokio::sync::mpsc;
use tracing::{error, info, warn};

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));

    if let Ok(log_file_path) = config::log_path() {
        if let Some(parent) = log_file_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_file_path) {
            let writer = SharedFileWriter(Arc::new(Mutex::new(file)));
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .try_init();
            return;
        }
    }

    let _ = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::io::stderr).try_init();
}

#[derive(Clone)]
struct SharedFileWriter(Arc<Mutex<std::fs::File>>);

impl Write for SharedFileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self.0.lock().map_err(|_| std::io::Error::other("log mutex poisoned"))?;
        guard.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut guard = self.0.lock().map_err(|_| std::io::Error::other("log mutex poisoned"))?;
        guard.flush()
    }
}

/// Reads one length-prefixed JSON `AiWorkerRequest` from a blocking reader (wire-identical
/// to `helios_ipc::ai::read_worker_request`).
fn read_worker_request_sync<R: Read>(
    reader: &mut R,
) -> std::io::Result<Option<Result<AiWorkerRequest, ProtocolError>>> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 {
        return Ok(Some(Err(ProtocolError::EmptyFrame)));
    }
    if length > MAX_FRAME_BYTES {
        return Ok(Some(Err(ProtocolError::FrameTooLarge(length))));
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body).map_err(|e| ProtocolError::Malformed(e.to_string()))))
}

/// Writes one length-prefixed JSON `AiWorkerMessage` to a blocking writer (wire-identical
/// to `helios_ipc::ai::write_worker_message`).
fn write_worker_message_sync<W: Write>(writer: &mut W, message: &AiWorkerMessage) -> std::io::Result<()> {
    let mut body = serde_json::to_vec(message).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    // Reserve room for Core's outer IPC envelope too.
    let envelope = 256;
    if body.len() + envelope > MAX_FRAME_BYTES {
        use helios_ipc::ai::{AiEvent, RunStatus};
        let reason = "AI result exceeds the IPC frame limit";
        let fallback = match message {
            AiWorkerMessage::Response { id, .. } => AiWorkerMessage::error(*id, ErrorCode::Internal, reason),
            AiWorkerMessage::Event(AiEvent::RunFinished { run_id, .. }) => {
                AiWorkerMessage::Event(AiEvent::RunFinished {
                    run_id: run_id.clone(),
                    status: RunStatus::Failed,
                    final_text: String::new(),
                    error: Some(reason.into()),
                })
            }
            AiWorkerMessage::Event(_) => {
                warn!("oversized AI event omitted");
                return Ok(());
            }
        };
        body = serde_json::to_vec(&fallback)?;
    }
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    writer.write_all(&frame)?;
    writer.flush()
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        eprintln!("helios-ai {}", env!("CARGO_PKG_VERSION"));
        return std::process::ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        eprintln!("Usage: helios-ai --worker");
        eprintln!("Supervised native AI worker process managed by helios-core.");
        return std::process::ExitCode::SUCCESS;
    }
    if !args.iter().any(|a| a == "--worker") {
        eprintln!("helios-ai must be started with --worker (supervised by helios-core)");
        return std::process::ExitCode::from(2);
    }

    init_logging();
    info!("helios-ai worker starting");

    if let Err(err) = run_worker().await {
        error!("helios-ai worker fatal error: {err:#}");
        return std::process::ExitCode::FAILURE;
    }

    info!("helios-ai worker exiting cleanly");
    std::process::ExitCode::SUCCESS
}

async fn run_worker() -> anyhow::Result<()> {
    let data_dir = config::data_dir()?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<AiWorkerMessage>();
    let (event_tx, mut event_rx) = mpsc::unbounded_channel();

    // Forward streaming AiEvents onto the serialized stdout writer channel.
    let out_tx_events = out_tx.clone();
    let forwarder = tokio::spawn(async move {
        while let Some(ev) = event_rx.recv().await {
            if out_tx_events.send(AiWorkerMessage::Event(ev)).is_err() {
                break;
            }
        }
    });

    // Dedicated serialized stdout frame writer — the ONLY writer to stdout.
    let writer_handle = tokio::task::spawn_blocking(move || {
        let stdout = std::io::stdout();
        let mut lock = stdout.lock();
        while let Some(msg) = out_rx.blocking_recv() {
            if let Err(err) = write_worker_message_sync(&mut lock, &msg) {
                warn!("stdout frame write failed: {err}");
                break;
            }
        }
    });

    let runtime = Arc::new(AgentRuntime::new(data_dir, event_tx)?);

    // Best-effort initial MCP server load in the background so worker responds immediately.
    let mcp_init_runtime = Arc::clone(&runtime);
    let init = tokio::spawn(async move {
        match mcp_init_runtime.reload_mcp().await {
            Ok(res) => {
                info!(
                    servers = res.server_count,
                    tools = res.tool_count,
                    warnings = res.warnings.len(),
                    "initial MCP load finished"
                );
            }
            Err(err) => {
                warn!("initial MCP load failed: {err:#}");
            }
        }
    });

    // Dedicated blocking stdin frame reader so stdio blocking never stalls Tokio workers.
    let (in_tx, mut in_rx) =
        mpsc::unbounded_channel::<std::io::Result<Option<Result<AiWorkerRequest, ProtocolError>>>>();
    std::thread::Builder::new().name("helios-ai-stdin".into()).spawn(move || {
        let stdin = std::io::stdin();
        let mut lock = stdin.lock();
        loop {
            let item = read_worker_request_sync(&mut lock);
            let stop = matches!(&item, Ok(None) | Ok(Some(Err(_))) | Err(_));
            if in_tx.send(item).is_err() || stop {
                break;
            }
        }
    })?;

    let mut requests = tokio::task::JoinSet::new();
    while let Some(frame_result) = in_rx.recv().await {
        match frame_result {
            Ok(Some(Ok(worker_req))) => {
                let rt = Arc::clone(&runtime);
                let tx = out_tx.clone();
                while requests.try_join_next().is_some() {}
                requests.spawn(async move {
                    let reply = dispatch_request(&rt, worker_req).await;
                    let _ = tx.send(reply);
                });
            }
            Ok(Some(Err(proto_err))) => {
                warn!("invalid worker request frame: {proto_err}");
                break;
            }
            Ok(None) => {
                // Parent helios-core closed stdin cleanly.
                break;
            }
            Err(io_err) => {
                warn!("stdin read error: {io_err}");
                break;
            }
        }
    }

    requests.shutdown().await;
    init.abort();
    if let Err(err) = init.await
        && !err.is_cancelled()
    {
        warn!("init task failed: {err}");
    }
    runtime.shutdown().await;
    forwarder.abort();
    if let Err(err) = forwarder.await
        && !err.is_cancelled()
    {
        warn!("forwarder task failed: {err}");
    }
    drop(out_tx);
    let _ = writer_handle.await;
    Ok(())
}

async fn dispatch_request(runtime: &Arc<AgentRuntime>, req: AiWorkerRequest) -> AiWorkerMessage {
    let id = req.id;
    match req.request {
        AiRequest::GetStatus => AiWorkerMessage::ok(id, runtime.status().await),
        AiRequest::SetEnabled { .. } => AiWorkerMessage::ok(id, runtime.status().await),
        AiRequest::StartRun { session_id, prompt, mode } => match runtime.start_run(session_id, prompt, mode).await {
            Ok(res) => AiWorkerMessage::ok(id, res),
            Err(err) => {
                let msg = format!("{err:#}");
                let code = if msg.contains("already active") { ErrorCode::Busy } else { ErrorCode::PluginFailed };
                AiWorkerMessage::error(id, code, msg)
            }
        },
        AiRequest::StopRun { run_id } => match runtime.stop_run(&run_id).await {
            Ok(()) => AiWorkerMessage::ok(id, json!({ "stopped": true, "run_id": run_id })),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::NotFound, format!("{err:#}")),
        },
        AiRequest::ResolveApproval { approval_id, decision } => {
            match runtime.resolve_approval(&approval_id, decision).await {
                Ok(()) => AiWorkerMessage::ok(id, json!({ "resolved": true })),
                Err(err) => AiWorkerMessage::error(id, ErrorCode::NotFound, format!("{err:#}")),
            }
        }
        AiRequest::GetConfig => AiWorkerMessage::ok(id, runtime.get_config().await),
        AiRequest::UpdateConfig { provider_model, base_url } => {
            match runtime.update_config(provider_model, base_url).await {
                Ok(view) => AiWorkerMessage::ok(id, view),
                Err(err) => AiWorkerMessage::error(id, ErrorCode::InvalidRequest, format!("{err:#}")),
            }
        }
        AiRequest::SetApiKey { provider, key } => match runtime.set_api_key(&provider, &key) {
            Ok(()) => AiWorkerMessage::ok(id, json!({ "configured": true, "provider": provider })),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::InvalidRequest, format!("{err:#}")),
        },
        AiRequest::ClearApiKey { provider } => match runtime.clear_api_key(&provider) {
            Ok(()) => AiWorkerMessage::ok(id, json!({ "cleared": true, "provider": provider })),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::InvalidRequest, format!("{err:#}")),
        },
        AiRequest::ListTools => AiWorkerMessage::ok(id, runtime.list_tools().await),
        AiRequest::ReloadMcp => match runtime.reload_mcp().await {
            Ok(res) => AiWorkerMessage::ok(id, res),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::PluginFailed, format!("{err:#}")),
        },
        AiRequest::ListSessions => match runtime.list_sessions() {
            Ok(list) => AiWorkerMessage::ok(id, list),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::Internal, format!("{err:#}")),
        },
        AiRequest::GetSession { session_id } => match runtime.get_session(&session_id) {
            Ok(Some(detail)) => AiWorkerMessage::ok(id, detail),
            Ok(None) => AiWorkerMessage::error(id, ErrorCode::NotFound, format!("session '{session_id}' not found")),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::Internal, format!("{err:#}")),
        },
        AiRequest::ClearHistory => match runtime.clear_history().await {
            Ok(()) => AiWorkerMessage::ok(id, json!({ "cleared": true })),
            Err(err) => AiWorkerMessage::error(id, ErrorCode::Internal, format!("{err:#}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helios_ipc::ai::{AiMode, read_worker_message, write_worker_request};

    #[tokio::test]
    async fn oversized_reply_does_not_break_next_frame() {
        let mut wire = Vec::new();
        write_worker_message_sync(&mut wire, &AiWorkerMessage::ok(1, "x".repeat(MAX_FRAME_BYTES))).unwrap();
        let next = AiWorkerMessage::ok(2, true);
        write_worker_message_sync(&mut wire, &next).unwrap();
        let mut reader = wire.as_slice();
        assert!(matches!(
            read_worker_message(&mut reader).await.unwrap().unwrap().unwrap(),
            AiWorkerMessage::Response { id: 1, outcome: helios_ipc::Outcome::Error(_) }
        ));
        assert_eq!(read_worker_message(&mut reader).await.unwrap().unwrap().unwrap(), next);
    }

    #[tokio::test]
    async fn sync_and_async_worker_codecs_are_wire_compatible() {
        let req = AiWorkerRequest {
            id: 7,
            request: AiRequest::StartRun { session_id: None, prompt: "helios status".into(), mode: AiMode::Auto },
        };
        let mut wire = Vec::new();
        write_worker_request(&mut wire, &req).await.unwrap();
        let decoded = read_worker_request_sync(&mut wire.as_slice()).unwrap().unwrap().unwrap();
        assert_eq!(decoded, req);

        let msg = AiWorkerMessage::ok(7, json!({ "ok": true }));
        let mut out_wire = Vec::new();
        write_worker_message_sync(&mut out_wire, &msg).unwrap();
        let mut cursor = out_wire.as_slice();
        let decoded_msg = read_worker_message(&mut cursor).await.unwrap().unwrap().unwrap();
        assert_eq!(decoded_msg, msg);
    }
}
