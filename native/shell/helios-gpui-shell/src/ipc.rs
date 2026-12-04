//! The shell's end of `\\.\pipe\helios-shell-ipc-<SID>`: a server the WinUI 3 hub connects to while it is open.
//!
//! Runs a single-threaded Tokio runtime on its own thread, so pipe I/O never touches GPUI's loop. Messages from
//! the hub arrive on a futures channel the UI awaits; messages to the hub are broadcast to every connected client
//! (normally zero or one). The pipe is ACL'd to the current user, rejects remote clients and is created with
//! `first_pipe_instance`, which doubles as the single-instance check: a second shell finds the name taken.

use std::io;
use std::time::Duration;

use futures::channel::mpsc::UnboundedSender;
use helios_ipc::shell::{SHELL_PROTOCOL_VERSION, ShellMessage, read_shell_async, write_shell_async};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::broadcast;

use crate::win32::PipeSecurity;

const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Inbound {
    /// A hub finished the handshake; the shell sends it the current state.
    Connected(String),
    Message(ShellMessage),
    Disconnected,
}

#[derive(Clone)]
pub struct ShellIpc {
    outbound: broadcast::Sender<ShellMessage>,
}

impl ShellIpc {
    /// Sends to every connected hub. Nothing happens when none is connected.
    pub fn send(&self, message: ShellMessage) {
        let _ = self.outbound.send(message);
    }
}

fn create(name: &str, security: &PipeSecurity, first: bool) -> io::Result<NamedPipeServer> {
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first).reject_remote_clients(true).max_instances(4);
    // SAFETY: the attributes point into `security`, which outlives the call.
    unsafe { options.create_with_security_attributes_raw(name, security.as_raw()) }
}

/// Claims the pipe name (failing if another shell already has it), then serves on a background thread.
pub fn start(name: String, inbound: UnboundedSender<Inbound>) -> io::Result<ShellIpc> {
    let security = PipeSecurity::current_user()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build()?;
    // Created here, synchronously, so "already running" is reported before any window opens.
    let first = runtime.block_on(async { create(&name, &security, true) })?;
    let (outbound, _) = broadcast::channel(64);
    let ipc = ShellIpc { outbound: outbound.clone() };
    std::thread::Builder::new().name("helios-shell-ipc".into()).spawn(move || {
        runtime.block_on(async move {
            let mut server = first;
            loop {
                if let Err(error) = server.connect().await {
                    eprintln!("helios-gpui-shell: pipe connect failed: {error}");
                }
                let connected = server;
                server = match create(&name, &security, false) {
                    Ok(next) => next,
                    Err(error) => {
                        eprintln!("helios-gpui-shell: cannot create the next pipe instance: {error}");
                        return;
                    }
                };
                tokio::spawn(serve(connected, inbound.clone(), outbound.subscribe()));
            }
        });
    })?;
    Ok(ipc)
}

async fn serve(
    pipe: NamedPipeServer,
    inbound: UnboundedSender<Inbound>,
    mut outbound: broadcast::Receiver<ShellMessage>,
) {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let client = match tokio::time::timeout(HELLO_TIMEOUT, read_shell_async(&mut reader)).await {
        Ok(Ok(Some(ShellMessage::Hello { protocol, client }))) if protocol == SHELL_PROTOCOL_VERSION => client,
        _ => return, // Wrong version, garbage or silence: hang up.
    };
    let hello = ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-gpui-shell".into() };
    if write_shell_async(&mut writer, &hello).await.is_err() {
        return;
    }
    let _ = inbound.unbounded_send(Inbound::Connected(client));
    loop {
        tokio::select! {
            message = read_shell_async(&mut reader) => match message {
                Ok(Some(ShellMessage::Hello { .. })) => {}
                Ok(Some(message)) => {
                    let closing = message == ShellMessage::HubClosing;
                    let _ = inbound.unbounded_send(Inbound::Message(message));
                    if closing {
                        break;
                    }
                }
                // An unknown message type from a newer hub is skipped; the frame boundary is intact.
                Err(helios_ipc::shell::ShellFrameError::Json(_)) => {}
                Ok(None) | Err(_) => break,
            },
            message = outbound.recv() => match message {
                Ok(message) => {
                    if write_shell_async(&mut writer, &message).await.is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
        }
    }
    let _ = inbound.unbounded_send(Inbound::Disconnected);
}
