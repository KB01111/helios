//! The named pipe server.
//!
//! - One pipe per user, ACL'd to that user, remote clients rejected, and `first_pipe_instance` so a second
//!   process cannot squat on the name.
//! - Each connection must `hello` first and agree on the protocol version.
//! - Outgoing frames go through a bounded queue (backpressure). Events that do not fit are dropped for that
//!   connection rather than blocking the server.
//! - At most [`MAX_IN_FLIGHT`] requests per connection; more are answered `busy`.
//! - Every request has a deadline and can be cancelled. Plugin calls also carry their own fuel and epoch budget,
//!   so a cancelled call stops being waited on immediately and stops running within its budget.
//! - The server exits when told to, when its parent shell exits, or after a period without clients.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};

use helios_ipc::{
    Call, CommandInfo, ErrorCode, Event, Frame, HealthResult, HelloResult, InvokeResult, PROTOCOL_VERSION,
    ProtocolError, Request, ResourceState, Response,
};
use helios_plugin_host::PluginHost;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, oneshot};

use crate::registry::{Registry, SlotError, lock};
use crate::security::PipeSecurity;

pub const MAX_IN_FLIGHT: usize = 8;
const OUTGOING_QUEUE: usize = 64;
const MAX_CONNECTIONS: usize = 4;

pub struct Options {
    pub pipe_name: String,
    pub idle_exit: Option<Duration>,
    pub safe_mode: bool,
}

pub struct Shared {
    host: PluginHost,
    registry: RwLock<Registry>,
    policy: StdMutex<ResourceState>,
    events: broadcast::Sender<Event>,
    shutdown: Notify,
    connections: AtomicUsize,
    connections_changed: Notify,
    started: Instant,
    safe_mode: bool,
}

impl Shared {
    pub fn new(registry: Registry, safe_mode: bool) -> anyhow::Result<Arc<Shared>> {
        let (events, _) = broadcast::channel(64);
        Ok(Arc::new(Shared {
            host: PluginHost::new().map_err(|error| anyhow::anyhow!("{error:#}"))?,
            registry: RwLock::new(registry),
            policy: StdMutex::new(ResourceState::Startup),
            events,
            shutdown: Notify::new(),
            connections: AtomicUsize::new(0),
            connections_changed: Notify::new(),
            started: Instant::now(),
            safe_mode,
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
}

/// Serves until shutdown, parent exit or idle timeout.
pub async fn run(shared: Arc<Shared>, options: Options) -> anyhow::Result<()> {
    let security = PipeSecurity::current_user()?;
    let create = |first: bool| -> std::io::Result<NamedPipeServer> {
        let mut builder = ServerOptions::new();
        builder
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(MAX_CONNECTIONS)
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
            connected = server.connect() => {
                connected?;
                let next = create(false)?;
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
    Ok(())
}

async fn serve(pipe: NamedPipeServer, shared: Arc<Shared>) -> std::io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let (outgoing, mut queue) = mpsc::channel::<Frame>(OUTGOING_QUEUE);

    let writer_task = tokio::spawn(async move {
        while let Some(frame) = queue.recv().await {
            if helios_ipc::write_frame(&mut writer, &frame).await.is_err() {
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
        let frame = match helios_ipc::read_frame(&mut reader).await {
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
                    drop(permit);
                    // Backpressure: wait for room rather than dropping a response.
                    let _ = outgoing.send(Frame::Response(response)).await;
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

    event_task.abort();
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
                    // Only enabled, healthy plugins contribute; a failing one is skipped, not fatal.
                    if matches!(slot.state(), helios_ipc::PluginState::Ready | helios_ipc::PluginState::Running)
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
