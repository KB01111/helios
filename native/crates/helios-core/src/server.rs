//! The named pipe server.
//!
//! - One pipe per user, ACL'd to that user, remote clients rejected, and `first_pipe_instance` so a second
//!   process cannot squat on the name.
//! - Each connection must `hello` first and agree on the protocol version.
//! - Outgoing frames go through a bounded queue (backpressure). Ordinary plugin events that do not fit are dropped for that
//!   connection rather than blocking the server.
//! - At most [`MAX_IN_FLIGHT`] requests per connection; more are answered `busy`.
//! - Every request has a response deadline and can be cancelled. A committed AI lifecycle transition must finish
//!   even if the caller stops waiting. Plugin calls carry their own fuel and epoch budget.
//! - The server exits when told to, when its parent shell exits, or after a period without clients.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};

use helios_ipc::ai::{AI_PLUGIN_ID, AiRequest, AiStatus};
use helios_ipc::{
    Call, CommandInfo, ErrorCode, Event, Frame, HealthResult, HelloResult, InvokeResult, Outcome, PROTOCOL_VERSION,
    PluginInfo, ProtocolError, Request, ResourceState, Response,
};
use helios_plugin_host::PluginHost;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot};
use windows_sys::Win32::Foundation::{ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED};

use crate::ai_plugin::AiSupervisor;
use crate::registry::{Registry, SlotError, lock};
use crate::security::PipeSecurity;

pub const MAX_IN_FLIGHT: usize = 8;
const OUTGOING_QUEUE: usize = 64;
const MAX_CONNECTIONS: usize = 4;

fn disconnected_pipe(error: &std::io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| matches!(code as u32, ERROR_NO_DATA | ERROR_PIPE_NOT_CONNECTED))
}

pub struct Options {
    pub pipe_name: String,
    pub idle_exit: Option<Duration>,
    pub safe_mode: bool,
}

pub struct Shared {
    host: PluginHost,
    registry: Arc<RwLock<Registry>>,
    policy: StdMutex<ResourceState>,
    events: broadcast::Sender<Event>,
    shutdown: Notify,
    connections: AtomicUsize,
    connections_changed: Notify,
    started: Instant,
    safe_mode: bool,
    ai: AiSupervisor,
    ai_gate: Arc<tokio::sync::Mutex<()>>,
    ai_shutting_down: AtomicBool,
}

impl Shared {
    pub fn new(registry: Registry, safe_mode: bool) -> anyhow::Result<Arc<Shared>> {
        Self::new_with_ai_binary(registry, safe_mode, None)
    }

    pub fn new_with_ai_binary(
        registry: Registry,
        safe_mode: bool,
        ai_binary_override: Option<PathBuf>,
    ) -> anyhow::Result<Arc<Shared>> {
        let (events, _) = broadcast::channel(64);
        let registry = Arc::new(RwLock::new(registry));
        let ai_registry = registry.clone();
        let ai_events = events.clone();
        let ai = AiSupervisor::new(
            events.clone(),
            Arc::new(move |running, error| {
                let state = {
                    let reg = ai_registry.read().unwrap_or_else(|poisoned| poisoned.into_inner());
                    reg.get(AI_PLUGIN_ID).map(|slot| {
                        let mut slot = lock(&slot);
                        slot.set_native_running(running, error);
                        slot.state()
                    })
                };
                if let Some(state) = state {
                    let _ = ai_events.send(Event {
                        topic: "plugin.state".to_owned(),
                        payload: json!({ "id": AI_PLUGIN_ID, "state": state }),
                    });
                }
            }),
            ai_binary_override,
        );
        Ok(Arc::new(Shared {
            host: PluginHost::new().map_err(|error| anyhow::anyhow!("{error:#}"))?,
            registry,
            policy: StdMutex::new(ResourceState::Startup),
            events,
            shutdown: Notify::new(),
            connections: AtomicUsize::new(0),
            connections_changed: Notify::new(),
            started: Instant::now(),
            safe_mode,
            ai,
            ai_gate: Default::default(),
            ai_shutting_down: AtomicBool::new(false),
        }))
    }

    pub fn request_shutdown(&self) {
        self.shutdown.notify_waiters();
        self.shutdown.notify_one();
    }

    fn publish(&self, topic: &str, payload: Value) {
        // No subscribers is fine.
        let _ = self.events.send(Event { topic: topic.to_owned(), payload });
    }

    fn registry(&self) -> std::sync::RwLockReadGuard<'_, Registry> {
        self.registry.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_ai_enabled(&self) -> bool {
        self.registry().get(AI_PLUGIN_ID).is_some_and(|slot| lock(&slot).is_enabled())
    }

    fn set_ai_slot_running(&self, running: bool, error: Option<String>) {
        if let Some(slot) = self.registry().get(AI_PLUGIN_ID) {
            lock(&slot).set_native_running(running, error);
        }
    }

    async fn set_ai_enabled(
        self: &Arc<Self>,
        enabled: bool,
        granted: &[String],
    ) -> Result<PluginInfo, (ErrorCode, String)> {
        let gate = self.ai_gate.clone().lock_owned().await;
        if self.ai_shutting_down.load(Ordering::SeqCst) {
            return Err((ErrorCode::Cancelled, "Core is shutting down".to_owned()));
        }
        if enabled && self.safe_mode {
            return Err((ErrorCode::Disabled, "helios.ai cannot be enabled in safe mode".to_owned()));
        }
        let info = {
            let mut reg = self.registry.write().unwrap_or_else(|poisoned| poisoned.into_inner());
            reg.set_enabled(AI_PLUGIN_ID, enabled, granted).map_err(|message| (ErrorCode::InvalidRequest, message))?
        };
        // The setting has committed. Transfer the gate with no intervening
        // await so a cancelled response cannot abandon worker reconciliation.
        // Waiting callers still acquire the gate cancellably; holding the
        // owned guard in the task bounds detached work to one transition.
        let shared = self.clone();
        tokio::spawn(async move {
            let _gate = gate;
            if enabled {
                if shared.ai.binary_available()
                    && let Err(error) = shared.ai.ensure_started().await
                {
                    tracing::warn!(%error, "helios-ai failed to start on enable");
                    shared.set_ai_slot_running(false, Some(error));
                }
            } else {
                shared.ai.stop().await;
                shared.set_ai_slot_running(false, None);
            }
            let updated = shared.registry().get(AI_PLUGIN_ID).map(|slot| lock(&slot).info()).unwrap_or(info);
            shared.publish("plugin.state", json!({ "id": AI_PLUGIN_ID, "state": updated.state }));
            updated
        })
        .await
        .map_err(|error| (ErrorCode::Internal, format!("AI lifecycle task failed: {error}")))
    }

    async fn stop_ai_for_shutdown(&self) {
        // Finish a committed transition before stopping, and refuse a queued
        // request that acquires the gate during or after shutdown.
        self.ai_shutting_down.store(true, Ordering::SeqCst);
        let _gate = self.ai_gate.lock().await;
        self.ai.stop().await;
    }

    async fn ai_status(&self) -> AiStatus {
        let (enabled, slot_error) = {
            let reg = self.registry();
            match reg.get(AI_PLUGIN_ID) {
                Some(slot) => {
                    let slot = lock(&slot);
                    (slot.is_enabled(), slot.error().map(str::to_owned))
                }
                None => (false, Some("helios.ai plugin not registered".to_owned())),
            }
        };
        let binary_available = self.ai.binary_available();
        let running = self.ai.is_running();

        if !enabled || self.safe_mode || !running {
            return AiStatus {
                enabled,
                running: false,
                safe_mode: self.safe_mode,
                binary_available,
                active_run_id: None,
                provider_model: None,
                mcp_servers: 0,
                error: slot_error,
            };
        }

        match self.ai.forward_if_running(AiRequest::GetStatus).await {
            Some(Outcome::Ok(value)) => match serde_json::from_value::<AiStatus>(value) {
                Ok(mut status) => {
                    status.enabled = true;
                    status.running = self.ai.is_running();
                    status.safe_mode = self.safe_mode;
                    status.binary_available = binary_available;
                    status
                }
                Err(_) => AiStatus {
                    enabled: true,
                    running: self.ai.is_running(),
                    safe_mode: self.safe_mode,
                    binary_available,
                    active_run_id: None,
                    provider_model: None,
                    mcp_servers: 0,
                    error: slot_error,
                },
            },
            Some(Outcome::Error(err)) => AiStatus {
                enabled: true,
                running: self.ai.is_running(),
                safe_mode: self.safe_mode,
                binary_available,
                active_run_id: None,
                provider_model: None,
                mcp_servers: 0,
                error: Some(err.message),
            },
            None => AiStatus {
                enabled: true,
                running: false,
                safe_mode: self.safe_mode,
                binary_available,
                active_run_id: None,
                provider_model: None,
                mcp_servers: 0,
                error: slot_error,
            },
        }
    }
}

/// Serves until shutdown, parent exit or idle timeout.
pub async fn run(shared: Arc<Shared>, options: Options) -> anyhow::Result<()> {
    let security = PipeSecurity::current_user()?;
    let create = |first: bool| -> std::io::Result<NamedPipeServer> {
        let mut builder = ServerOptions::new();
        builder
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            // The Windows/Mio handle may survive a logical disconnect until
            // overlapped I/O has drained. Keep the four-client cap in the accept
            // loop, not in CreateNamedPipe's physical-instance count.
            .in_buffer_size(64 * 1024)
            .out_buffer_size(64 * 1024);
        // SAFETY: `security` outlives every pipe instance created here.
        unsafe { builder.create_with_security_attributes_raw(&options.pipe_name, security.as_raw()) }
    };
    let mut server = create(true).map_err(|error| {
        anyhow::anyhow!("cannot create {} (is another Helios Core running?): {error}", options.pipe_name)
    })?;
    tracing::info!(pipe = %options.pipe_name, safe_mode = options.safe_mode, "helios-core listening");

    loop {
        let idle = async {
            match options.idle_exit {
                Some(after) if shared.connections.load(Ordering::SeqCst) == 0 => tokio::time::sleep(after).await,
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            // Keep one listening instance reserved. At capacity, leave it pending until
            // a served client disconnects instead of trying to allocate a sixth instance.
            connected = server.connect(), if shared.connections.load(Ordering::SeqCst) < MAX_CONNECTIONS => {
                if let Err(error) = connected {
                    // A client may open and close the pending instance before
                    // ConnectNamedPipe observes it. Re-arm only that listener.
                    if disconnected_pipe(&error) {
                        if let Err(disconnect) = server.disconnect()
                            && !disconnected_pipe(&disconnect)
                        {
                            return Err(disconnect.into());
                        }
                        tracing::debug!(?error, "pending client disconnected before accept");
                        continue;
                    }
                    return Err(error.into());
                }
                let next = match create(false) {
                    Ok(next) => next,
                    Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                        // PIPE_BUSY: an old overlapped operation can temporarily
                        // retain an instance. Release only this incoming client;
                        // keep existing sessions and the singleton listener.
                        tracing::warn!(?error, "pipe capacity temporarily busy; re-arming listener");
                        if let Err(disconnect) = server.disconnect()
                            && !disconnected_pipe(&disconnect)
                        {
                            return Err(disconnect.into());
                        }
                        tokio::select! {
                            () = tokio::time::sleep(Duration::from_millis(25)) => {}
                            () = shared.shutdown.notified() => break,
                        }
                        continue;
                    }
                    Err(error) => {
                        tracing::error!(?error, "could not allocate next named pipe listener");
                        return Err(error.into());
                    }
                };
                let client = std::mem::replace(&mut server, next);
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let shared = shared.clone();
                tokio::spawn(async move {
                    if let Err(error) = serve(client, shared.clone()).await {
                        tracing::debug!("connection ended: {error}");
                    }
                    shared.connections.fetch_sub(1, Ordering::SeqCst);
                    shared.connections_changed.notify_one();
                });
            }
            () = idle => {
                tracing::info!("no clients; exiting");
                break;
            }
            () = shared.shutdown.notified() => {
                tracing::info!("shutdown requested");
                break;
            }
            () = shared.connections_changed.notified() => {}
        }
    }
    shared.stop_ai_for_shutdown().await;
    Ok(())
}

async fn serve(pipe: NamedPipeServer, shared: Arc<Shared>) -> std::io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (outgoing, mut queue) = mpsc::channel::<Frame>(OUTGOING_QUEUE);

    let writer_task = tokio::spawn(async move {
        while let Some(frame) = queue.recv().await {
            if !matches!(
                tokio::time::timeout(Duration::from_secs(5), helios_ipc::write_frame(&mut writer, &frame)).await,
                Ok(Ok(()))
            ) {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });

    let in_flight: Arc<StdMutex<HashMap<u64, oneshot::Sender<()>>>> = Arc::default();
    let permits = Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let topics: Arc<StdMutex<Vec<String>>> = Arc::default();
    let mut handshake = false;

    // Forward subscribed events. Slow readers lose events instead of stalling the server.
    let event_task = {
        let mut events = shared.events.subscribe();
        let outgoing = outgoing.clone();
        let topics = topics.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) if event.topic == helios_ipc::ai::AI_EVENT_TOPIC => continue,
                    Ok(event) => {
                        let wanted = topics.lock().unwrap().iter().any(|topic| event.topic.starts_with(topic.as_str()));
                        if wanted && outgoing.try_send(Frame::Event(event)).is_err() {
                            tracing::debug!("event dropped for a slow client");
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    };

    let result = loop {
        let incoming = tokio::select! {
            _ = outgoing.closed() => break Ok(()),
            frame = helios_ipc::read_frame(&mut reader) => frame,
        };
        let frame = match incoming {
            Ok(None) => break Ok(()),
            Ok(Some(Ok(frame))) => frame,
            Ok(Some(Err(error @ (ProtocolError::FrameTooLarge(_) | ProtocolError::EmptyFrame)))) => {
                // The stream cannot be resynchronized; report and drop the connection.
                let _ = outgoing
                    .send(Frame::Response(Response::error(0, ErrorCode::InvalidRequest, error.to_string())))
                    .await;
                break Ok(());
            }
            Ok(Some(Err(error))) => {
                let _ = outgoing
                    .send(Frame::Response(Response::error(0, ErrorCode::InvalidRequest, error.to_string())))
                    .await;
                continue;
            }
            Err(error) => break Err(error),
        };

        match frame {
            Frame::Request(request) => {
                if let Err(error) = request.validate() {
                    let _ = outgoing
                        .send(Frame::Response(Response::error(
                            request.id,
                            ErrorCode::InvalidRequest,
                            error.to_string(),
                        )))
                        .await;
                    continue;
                }
                if let Call::Hello { protocol, client } = &request.call {
                    let response = if *protocol == PROTOCOL_VERSION {
                        handshake = true;
                        tracing::info!(%client, "client connected");
                        Response::ok(
                            request.id,
                            HelloResult {
                                protocol: PROTOCOL_VERSION,
                                server: format!("helios-core {}", env!("CARGO_PKG_VERSION")),
                                safe_mode: shared.safe_mode,
                            },
                        )
                    } else {
                        Response::error(
                            request.id,
                            ErrorCode::UnsupportedVersion,
                            format!(
                                "this Helios Core speaks protocol {PROTOCOL_VERSION}, the client asked for {protocol}"
                            ),
                        )
                    };
                    let _ = outgoing.send(Frame::Response(response)).await;
                    continue;
                }
                if !handshake {
                    let _ = outgoing
                        .send(Frame::Response(Response::error(
                            request.id,
                            ErrorCode::HandshakeRequired,
                            "send hello first",
                        )))
                        .await;
                    continue;
                }
                if let Call::Subscribe { topics: wanted } = &request.call {
                    shared.ai.subscribe(
                        &outgoing,
                        wanted.iter().any(|t| helios_ipc::ai::AI_EVENT_TOPIC.starts_with(t)),
                        writer_task.abort_handle(),
                    );
                    *topics.lock().unwrap() = wanted.clone();
                    let _ = outgoing.send(Frame::Response(Response::ok(request.id, Value::Null))).await;
                    continue;
                }
                let Ok(permit) = permits.clone().try_acquire_owned() else {
                    let _ = outgoing
                        .send(Frame::Response(Response::error(
                            request.id,
                            ErrorCode::Busy,
                            "too many requests in flight",
                        )))
                        .await;
                    continue;
                };
                let (cancel, cancelled) = oneshot::channel();
                in_flight.lock().unwrap().insert(request.id, cancel);
                let (shared, outgoing, in_flight) = (shared.clone(), outgoing.clone(), in_flight.clone());
                tokio::spawn(async move {
                    let id = request.id;
                    let deadline = request.timeout();
                    let response = tokio::select! {
                        response = dispatch(shared, request) => response,
                        () = tokio::time::sleep(deadline) => Response::error(id, ErrorCode::Timeout, format!("no answer within {} ms", deadline.as_millis())),
                        _ = cancelled => Response::error(id, ErrorCode::Cancelled, "cancelled"),
                    };
                    in_flight.lock().unwrap().remove(&id);
                    // Hold the permit until the response is queued, bounding pending tasks
                    // even when a client stops reading.
                    let _ = outgoing.send(Frame::Response(response)).await;
                    drop(permit);
                });
            }
            Frame::Cancel { id } => {
                if let Some(cancel) = in_flight.lock().unwrap().remove(&id) {
                    let _ = cancel.send(());
                }
            }
            Frame::Response(_) | Frame::Event(_) => {
                let _ = outgoing
                    .send(Frame::Response(Response::error(
                        0,
                        ErrorCode::InvalidRequest,
                        "clients send requests and cancels only",
                    )))
                    .await;
            }
        }
    };

    shared.ai.subscribe(&outgoing, false, writer_task.abort_handle());
    event_task.abort();
    // Disconnected clients must not retain response senders or logical slots
    // until every outstanding request reaches its normal deadline.
    for (_, cancel) in in_flight.lock().unwrap().drain() {
        let _ = cancel.send(());
    }
    drop(outgoing);
    let _ = writer_task.await;
    result
}

async fn dispatch(shared: Arc<Shared>, request: Request) -> Response {
    let id = request.id;
    match request.call {
        Call::Hello { .. } | Call::Subscribe { .. } => {
            Response::error(id, ErrorCode::InvalidRequest, "handled earlier")
        }
        Call::Health => Response::ok(
            id,
            HealthResult {
                uptime_ms: shared.started.elapsed().as_millis() as u64,
                plugins_running: shared.registry().running(),
                policy: *shared.policy.lock().unwrap(),
                safe_mode: shared.safe_mode,
            },
        ),
        Call::Shutdown => {
            shared.request_shutdown();
            Response::ok(id, Value::Null)
        }
        Call::ListPlugins => Response::ok(id, shared.registry().infos()),
        Call::SetPluginEnabled { plugin, enabled, granted } => {
            if plugin == AI_PLUGIN_ID {
                match shared.set_ai_enabled(enabled, &granted).await {
                    Ok(info) => Response::ok(id, info),
                    Err((code, message)) => Response::error(id, code, message),
                }
            } else {
                let result = shared
                    .registry
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .set_enabled(&plugin, enabled, &granted);
                match result {
                    Ok(info) => {
                        shared.publish("plugin.state", json!({ "id": plugin, "state": info.state }));
                        Response::ok(id, info)
                    }
                    Err(message) => Response::error(id, ErrorCode::NotFound, message),
                }
            }
        }
        Call::SetPolicy { state } => {
            *shared.policy.lock().unwrap() = state;
            let changed = shared.registry().apply_policy(state);
            for plugin in changed {
                shared.publish("plugin.state", json!({ "id": plugin }));
            }
            shared.publish("policy.changed", json!({ "state": state }));
            Response::ok(id, Value::Null)
        }
        Call::ListCommands => {
            let shared = shared.clone();
            blocking(id, move || {
                let registry = shared.registry();
                let mut commands: Vec<CommandInfo> = Vec::new();
                for plugin in registry.ids() {
                    let slot = registry.get(plugin).expect("listed");
                    let mut slot = lock(&slot);
                    // Only enabled, healthy WASM plugins contribute; native plugins and failing ones are skipped.
                    if !slot.is_native()
                        && matches!(slot.state(), helios_ipc::PluginState::Ready | helios_ipc::PluginState::Running)
                        && let Ok(list) = slot.with_plugin(&shared.host, |plugin| plugin.commands())
                    {
                        commands.extend(list);
                    }
                }
                Ok(serde_json::to_value(commands).unwrap_or_default())
            })
            .await
        }
        Call::Invoke { plugin, command, args } => {
            let shared2 = shared.clone();
            let plugin_id = plugin.clone();
            let response = blocking(id, move || {
                let slot =
                    shared2.registry().get(&plugin).ok_or((ErrorCode::NotFound, format!("no plugin {plugin}")))?;
                let args = args.to_string();
                let message = lock(&slot)
                    .with_plugin(&shared2.host, |p| p.invoke(&command, &args))
                    .map_err(|error| (error.code(), error.to_string()))?;
                Ok(serde_json::to_value(InvokeResult { message }).unwrap_or_default())
            })
            .await;
            shared.publish("plugin.invoked", json!({ "id": plugin_id }));
            response
        }
        Call::Render { plugin, surface } => {
            blocking(id, move || {
                let slot =
                    shared.registry().get(&plugin).ok_or((ErrorCode::NotFound, format!("no plugin {plugin}")))?;
                let widget = lock(&slot)
                    .with_plugin(&shared.host, |p| p.render(&surface))
                    .map_err(|error: SlotError| (error.code(), error.to_string()))?;
                Ok(serde_json::to_value(widget).unwrap_or_default())
            })
            .await
        }
        Call::Ai { request } => match request {
            AiRequest::GetStatus => Response::ok(id, shared.ai_status().await),
            AiRequest::SetEnabled { enabled } => match shared.set_ai_enabled(enabled, &[]).await {
                Ok(_) => Response::ok(id, shared.ai_status().await),
                Err((code, message)) => Response::error(id, code, message),
            },
            other => {
                if shared.safe_mode {
                    return Response::error(id, ErrorCode::Disabled, "helios.ai is disabled in safe mode");
                }
                let gate = shared.ai_gate.lock().await;
                if shared.ai_shutting_down.load(Ordering::SeqCst) {
                    return Response::error(id, ErrorCode::Cancelled, "Core is shutting down");
                }
                if !shared.is_ai_enabled() {
                    return Response::error(id, ErrorCode::Disabled, "helios.ai is turned off");
                }
                let reply = shared.ai.prepare(other).await;
                drop(gate);
                Response { id, outcome: reply.await }
            }
        },
    }
}

/// Runs plugin work off the async threads. Wasm calls are synchronous and bounded by their own budgets.
async fn blocking(id: u64, work: impl FnOnce() -> Result<Value, (ErrorCode, String)> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(value)) => Response::ok(id, value),
        Ok(Err((code, message))) => Response::error(id, code, message),
        Err(error) => Response::error(id, ErrorCode::Internal, format!("plugin worker failed: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use helios_ipc::PluginState;
    use helios_ipc::ai::AiMode;

    fn req(id: u64, call: Call) -> Request {
        Request { id, timeout_ms: None, call }
    }

    #[tokio::test]
    async fn ai_disabled_by_default_and_synchronized_with_set_plugin_enabled() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::scan(None, None, temp.path(), false);
        // Point to a non-existent binary so enabling persists without spawning an external process.
        let missing = temp.path().join("no-such-helios-ai.exe");
        let shared = Shared::new_with_ai_binary(registry, false, Some(missing)).unwrap();

        // GetStatus reports disabled without spawning.
        let resp = dispatch(shared.clone(), req(1, Call::Ai { request: AiRequest::GetStatus })).await;
        let status: AiStatus = match resp.outcome {
            Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(!status.enabled);
        assert!(!status.running);
        assert!(!status.safe_mode);
        assert!(!status.binary_available);

        // StartRun fails with Disabled while off.
        let resp = dispatch(
            shared.clone(),
            req(
                2,
                Call::Ai {
                    request: AiRequest::StartRun { session_id: None, prompt: "hello".into(), mode: AiMode::Auto },
                },
            ),
        )
        .await;
        assert!(matches!(resp.outcome, Outcome::Error(ref e) if e.code == ErrorCode::Disabled));

        // Enable via Call::Ai::SetEnabled -> reflects in ListPlugins.
        let resp =
            dispatch(shared.clone(), req(3, Call::Ai { request: AiRequest::SetEnabled { enabled: true } })).await;
        let status: AiStatus = match resp.outcome {
            Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(status.enabled);

        let plugins: Vec<PluginInfo> = match dispatch(shared.clone(), req(4, Call::ListPlugins)).await.outcome {
            Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        let ai = plugins.iter().find(|p| p.id == AI_PLUGIN_ID).unwrap();
        assert_eq!(ai.state, PluginState::Ready);
        assert_eq!(ai.runtime, "native");

        // ListCommands skips native plugin gracefully; Invoke/Render reject it without touching WASM.
        let cmds = dispatch(shared.clone(), req(5, Call::ListCommands)).await;
        assert!(matches!(cmds.outcome, Outcome::Ok(_)));
        let inv = dispatch(
            shared.clone(),
            req(6, Call::Invoke { plugin: AI_PLUGIN_ID.into(), command: "x".into(), args: Value::Null }),
        )
        .await;
        assert!(matches!(inv.outcome, Outcome::Error(ref e) if e.code == ErrorCode::InvalidRequest));
        let ren =
            dispatch(shared.clone(), req(7, Call::Render { plugin: AI_PLUGIN_ID.into(), surface: "island".into() }))
                .await;
        assert!(matches!(ren.outcome, Outcome::Error(ref e) if e.code == ErrorCode::InvalidRequest));

        // Disable via Call::SetPluginEnabled -> reflects in AiRequest::GetStatus.
        let resp = dispatch(
            shared.clone(),
            req(8, Call::SetPluginEnabled { plugin: AI_PLUGIN_ID.into(), enabled: false, granted: vec![] }),
        )
        .await;
        let info: PluginInfo = match resp.outcome {
            Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        assert_eq!(info.state, PluginState::Disabled);

        let resp = dispatch(shared.clone(), req(9, Call::Ai { request: AiRequest::GetStatus })).await;
        let status: AiStatus = match resp.outcome {
            Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(!status.enabled);
        assert!(!status.running);
    }

    #[tokio::test]
    async fn cancelled_ai_transition_waiting_for_gate_does_not_commit() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::scan(None, None, temp.path(), false);
        let shared = Shared::new_with_ai_binary(registry, false, Some(temp.path().join("missing.exe"))).unwrap();
        let gate = shared.ai_gate.lock().await;
        let mut queued = Box::pin(shared.set_ai_enabled(true, &[]));
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(queued.as_mut().poll(cx))).await.is_pending());
        drop(queued);
        drop(gate);
        assert!(!shared.is_ai_enabled(), "a cancelled transition must not commit after the gate opens");
    }

    #[tokio::test]
    async fn committed_ai_disable_finishes_after_response_cancellation() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::scan(None, None, temp.path(), false);
        let mock = crate::ai_plugin::build_mock_worker(temp.path());
        let shared = Shared::new_with_ai_binary(registry, false, Some(mock)).unwrap();
        shared.set_ai_enabled(true, &[]).await.unwrap();
        assert!(shared.ai.is_running());

        // Hold the worker mutex precisely where the persisted disable would
        // otherwise be interrupted. Dropping the dispatch future models the
        // server's request-cancel/timeout/disconnect select branches.
        let (locked_tx, locked_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let holder = {
            let shared = shared.clone();
            tokio::spawn(async move { shared.ai.hold_worker_for_test(locked_tx, release_rx).await })
        };
        locked_rx.await.unwrap();
        let mut events = shared.events.subscribe();
        let mut disabling =
            Box::pin(dispatch(shared.clone(), req(1, Call::Ai { request: AiRequest::SetEnabled { enabled: false } })));
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(disabling.as_mut().poll(cx))).await.is_pending());
        assert!(!shared.is_ai_enabled(), "disable is committed before waiting for the worker");
        assert!(shared.ai.is_running(), "the worker mutex still prevents stop");
        drop(disabling);
        assert!(shared.ai_gate.try_lock().is_err(), "committed lifecycle work retains the gate after cancellation");

        release_tx.send(()).unwrap();
        holder.await.unwrap();
        let _gate = tokio::time::timeout(Duration::from_secs(5), shared.ai_gate.lock()).await.unwrap();
        assert!(!shared.ai.is_running(), "committed disable must stop the worker");
        assert!(!shared.is_ai_enabled());
        let event = events.try_recv().expect("committed disable publishes state even after cancellation");
        assert_eq!(event.topic, "plugin.state");
        assert_eq!(event.payload, json!({"id": AI_PLUGIN_ID, "state": PluginState::Disabled}));
    }

    #[tokio::test]
    async fn shutdown_waits_for_committed_enable_and_refuses_new_work() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::scan(None, None, temp.path(), false);
        let mock = crate::ai_plugin::build_mock_worker(temp.path());
        let shared = Shared::new_with_ai_binary(registry, false, Some(mock)).unwrap();
        let (locked_tx, locked_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let holder = {
            let shared = shared.clone();
            tokio::spawn(async move { shared.ai.hold_worker_for_test(locked_tx, release_rx).await })
        };
        locked_rx.await.unwrap();
        let mut events = shared.events.subscribe();
        let mut enabling = Box::pin(dispatch(
            shared.clone(),
            req(1, Call::SetPluginEnabled { plugin: AI_PLUGIN_ID.into(), enabled: true, granted: vec![] }),
        ));
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(enabling.as_mut().poll(cx))).await.is_pending());
        assert!(shared.is_ai_enabled(), "enable is committed");
        drop(enabling);
        let mut shutdown = Box::pin(shared.stop_ai_for_shutdown());
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(shutdown.as_mut().poll(cx))).await.is_pending());
        assert!(shared.ai_shutting_down.load(Ordering::SeqCst));
        release_tx.send(()).unwrap();
        holder.await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), shutdown).await.unwrap();
        assert!(!shared.ai.is_running(), "shutdown must stop the committed enable's worker");
        let mut ran = false;
        while let Ok(event) = events.try_recv() {
            ran |= event.topic == "plugin.state" && event.payload["state"] == json!(PluginState::Running);
        }
        assert!(ran, "the committed enable completed before shutdown");
        assert!(matches!(shared.set_ai_enabled(true, &[]).await, Err((ErrorCode::Cancelled, _))));
        let response = dispatch(shared, req(2, Call::Ai { request: AiRequest::ListTools })).await;
        assert!(matches!(response.outcome, Outcome::Error(ref error) if error.code == ErrorCode::Cancelled));
    }

    #[tokio::test]
    async fn safe_mode_refuses_ai_enable_and_requests() {
        let temp = tempfile::tempdir().unwrap();
        let registry = Registry::scan(None, None, temp.path(), true);
        let shared = Shared::new_with_ai_binary(registry, true, Some(temp.path().join("missing.exe"))).unwrap();

        let resp =
            dispatch(shared.clone(), req(1, Call::Ai { request: AiRequest::SetEnabled { enabled: true } })).await;
        assert!(matches!(resp.outcome, Outcome::Error(ref e) if e.code == ErrorCode::Disabled));

        let resp = dispatch(
            shared.clone(),
            req(2, Call::SetPluginEnabled { plugin: AI_PLUGIN_ID.into(), enabled: true, granted: vec![] }),
        )
        .await;
        assert!(matches!(resp.outcome, Outcome::Error(ref e) if e.code == ErrorCode::Disabled));

        let resp = dispatch(shared.clone(), req(3, Call::Ai { request: AiRequest::ListTools })).await;
        assert!(matches!(resp.outcome, Outcome::Error(ref e) if e.code == ErrorCode::Disabled));

        let resp = dispatch(shared.clone(), req(4, Call::Ai { request: AiRequest::GetStatus })).await;
        let status: AiStatus = match resp.outcome {
            Outcome::Ok(v) => serde_json::from_value(v).unwrap(),
            other => panic!("unexpected: {other:?}"),
        };
        assert!(!status.enabled);
        assert!(!status.running);
        assert!(status.safe_mode);
    }
}
