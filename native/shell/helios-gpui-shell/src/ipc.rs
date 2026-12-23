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
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions};
use tokio::sync::broadcast;

use crate::win32::PipeSecurity;

const INSTANCE_RETRY_DELAY: Duration = Duration::from_millis(250);
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Inbound {
    /// A hub finished the handshake; the shell sends it the current state.
    Connected(u64, String),
    Message(u64, ShellMessage),
    Disconnected(u64),
}

type Outbound = (Option<u64>, ShellMessage);

#[derive(Clone)]
pub struct ShellIpc {
    outbound: broadcast::Sender<Outbound>,
}

impl ShellIpc {
    /// Sends to every connected hub. Nothing happens when none is connected.
    pub fn send(&self, message: ShellMessage) {
        let _ = self.outbound.send((None, message));
    }
    pub fn send_to(&self, session: u64, message: ShellMessage) -> bool {
        self.outbound.send((Some(session), message)).is_ok()
    }
}

/// Connects to an already-running shell's pipe and asks it to come forward (and optionally switch
/// between windowed and desktop presentation). Bounded by a short timeout so a hung instance never stalls launch.
pub fn handoff_show(name: &str, windowed: Option<bool>) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().enable_time().build()?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut client = loop {
                match ClientOptions::new().open(name) {
                    Ok(client) => break client,
                    Err(error) if error.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(error) => return Err(error),
                }
            };
            let hello = ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-gpui-shell".into() };
            write_shell_async(&mut client, &hello).await.map_err(io::Error::other)?;
            match read_shell_async(&mut client).await.map_err(io::Error::other)? {
                Some(ShellMessage::Hello { protocol, .. }) if protocol == SHELL_PROTOCOL_VERSION => {}
                _ => return Err(io::Error::other("unexpected shell handshake")),
            }
            write_shell_async(&mut client, &ShellMessage::Show { windowed }).await.map_err(io::Error::other)?;
            Ok(())
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "timed out handing off to running shell"))?
    })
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
            let mut session = 0;
            loop {
                match server.connect().await {
                    Ok(()) => {
                        session += 1;
                        tokio::spawn(serve(session, server, inbound.clone(), outbound.subscribe()));
                    }
                    Err(error) => {
                        eprintln!("helios-gpui-shell: pipe connect failed: {error}");
                        // Reuse the instance after a failed connection if possible.
                        if server.disconnect().is_ok() {
                            tokio::time::sleep(INSTANCE_RETRY_DELAY).await;
                            continue;
                        }
                        drop(server);
                    }
                }
                let mut reported = false;
                server = loop {
                    match create(&name, &security, false) {
                        Ok(next) => break next,
                        Err(error) => {
                            // Four sessions can fill every slot. Let them finish and retry;
                            // additional clients see a busy pipe while all slots are in use.
                            if !reported {
                                eprintln!("helios-gpui-shell: cannot create the next pipe instance: {error}; retrying");
                                reported = true;
                            }
                            tokio::time::sleep(INSTANCE_RETRY_DELAY).await;
                        }
                    }
                };
            }
        });
    })?;
    Ok(ipc)
}

// Dropping a session on runtime shutdown must also clear its connected state.
struct ConnectedSession<'a> {
    id: u64,
    inbound: &'a UnboundedSender<Inbound>,
}

impl Drop for ConnectedSession<'_> {
    fn drop(&mut self) {
        let _ = self.inbound.unbounded_send(Inbound::Disconnected(self.id));
    }
}

async fn serve(
    session: u64,
    pipe: impl AsyncRead + AsyncWrite,
    inbound: UnboundedSender<Inbound>,
    mut outbound: broadcast::Receiver<Outbound>,
) {
    let (mut reader, mut writer) = tokio::io::split(pipe);
    let client = match tokio::time::timeout(HELLO_TIMEOUT, read_shell_async(&mut reader)).await {
        Ok(Ok(Some(ShellMessage::Hello { protocol, client }))) if protocol == SHELL_PROTOCOL_VERSION => client,
        _ => return, // Wrong version, garbage or silence: hang up.
    };
    let hello = ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-gpui-shell".into() };
    if !matches!(tokio::time::timeout(HELLO_TIMEOUT, write_shell_async(&mut writer, &hello)).await, Ok(Ok(_))) {
        return;
    }
    // A one-shot operator must never count as a Hub, subscribe to broadcasts,
    // or hold a slot indefinitely. No retry after forwarding a mutation.
    if client == "helios-cli" {
        let _ = tokio::time::timeout(Duration::from_secs(8), async {
            let Ok(Some(message @ ShellMessage::Operator { .. })) = read_shell_async(&mut reader).await else { return };
            if inbound.unbounded_send(Inbound::Message(session, message)).is_err() {
                return;
            }
            while let Ok((target, response)) = outbound.recv().await {
                if target == Some(session) && matches!(response, ShellMessage::OperatorResult { .. }) {
                    let _ = write_shell_async(&mut writer, &response).await;
                    break;
                }
            }
        })
        .await;
        return;
    }
    if inbound.unbounded_send(Inbound::Connected(session, client)).is_err() {
        return;
    }
    let _connected = ConnectedSession { id: session, inbound: &inbound };
    // Race the lifetimes of the two loops. Neither future is canceled between frames,
    // so a write can make progress without resetting a partially consumed read.
    let receive = async {
        loop {
            match read_shell_async(&mut reader).await {
                Ok(Some(ShellMessage::Hello { .. } | ShellMessage::Operator { .. })) => {}
                Ok(Some(ShellMessage::HubClosing)) => break,
                Ok(Some(message)) => {
                    if inbound.unbounded_send(Inbound::Message(session, message)).is_err() {
                        break;
                    }
                }
                // An unknown message type from a newer hub is skipped; the frame boundary is intact.
                Err(helios_ipc::shell::ShellFrameError::Json(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
    };
    let send = async {
        loop {
            match outbound.recv().await {
                Ok((target, message)) if target.is_none_or(|id| id == session) => {
                    if !matches!(
                        tokio::time::timeout(HELLO_TIMEOUT, write_shell_async(&mut writer, &message)).await,
                        Ok(Ok(_))
                    ) {
                        break;
                    }
                }
                Ok(_) => {}
                // Reconnect and replay if a buffered project edit may have been dropped.
                Err(_) => break,
            }
        }
    };
    tokio::select! {
        () = receive => {}
        () = send => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use helios_ipc::shell::{ShellMode, encode_shell};
    use tokio::io::{AsyncWriteExt, duplex};

    #[tokio::test]
    async fn operator_is_not_a_hub_and_only_receives_its_own_result() {
        let (mut client, pipe) = duplex(512);
        let (inbound, mut events) = futures::channel::mpsc::unbounded();
        let (outbound, broadcast) = broadcast::channel(4);
        let server = tokio::spawn(serve(7, pipe, inbound, broadcast));
        let hello = ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "helios-cli".into() };
        write_shell_async(&mut client, &hello).await.unwrap();
        read_shell_async(&mut client).await.unwrap().unwrap();
        let command = ShellMessage::Operator { action: helios_ipc::shell::OperatorAction::Status };
        write_shell_async(&mut client, &command).await.unwrap();
        assert!(matches!(events.next().await, Some(Inbound::Message(7, _))));
        outbound.send((None, ShellMessage::ThemeChanged)).unwrap();
        outbound.send((Some(6), ShellMessage::OperatorResult { result: false.into(), error: None })).unwrap();
        let reply = ShellMessage::OperatorResult { result: true.into(), error: None };
        outbound.send((Some(7), reply.clone())).unwrap();
        assert_eq!(read_shell_async(&mut client).await.unwrap(), Some(reply));
        server.await.unwrap();
        assert!(events.next().await.is_none());
    }

    #[tokio::test]
    async fn peer_that_never_reads_hello_does_not_hold_a_session() {
        let (mut client, pipe) = duplex(8);
        let (inbound, mut events) = futures::channel::mpsc::unbounded();
        let (_outbound, broadcast) = broadcast::channel(4);
        let server = tokio::spawn(serve(1, pipe, inbound, broadcast));
        let hello = ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "test".into() };
        write_shell_async(&mut client, &hello).await.unwrap();
        tokio::time::timeout(HELLO_TIMEOUT + Duration::from_secs(2), server).await.unwrap().unwrap();
        assert!(events.next().await.is_none());
    }

    #[tokio::test]
    async fn outbound_frames_do_not_cancel_a_partial_read() {
        tokio::time::timeout(Duration::from_secs(5), async {
            // A small buffer forces each write to make progress on both sides before it completes.
            let (mut client, pipe) = duplex(8);
            let (inbound, mut events) = futures::channel::mpsc::unbounded();
            let (outbound, broadcast) = broadcast::channel(4);
            let server = tokio::spawn(serve(1, pipe, inbound, broadcast));

            let hello = ShellMessage::Hello { protocol: SHELL_PROTOCOL_VERSION, client: "test".into() };
            write_shell_async(&mut client, &hello).await.unwrap();
            assert!(matches!(read_shell_async(&mut client).await.unwrap(), Some(ShellMessage::Hello { .. })));
            assert!(matches!(events.next().await, Some(Inbound::Connected(1, _))));

            let message = ShellMessage::Mode { mode: ShellMode::Work };
            let frame = encode_shell(&message).unwrap();
            for split in [2, 16] {
                client.write_all(&frame[..split]).await.unwrap();
                outbound.send((Some(2), ShellMessage::DisplayOff)).unwrap();
                outbound.send((Some(1), ShellMessage::ThemeChanged)).unwrap();
                assert_eq!(read_shell_async(&mut client).await.unwrap(), Some(ShellMessage::ThemeChanged));
                client.write_all(&frame[split..]).await.unwrap();
                assert!(matches!(events.next().await, Some(Inbound::Message(1, inbound)) if inbound == message));
            }

            server.abort();
            assert!(server.await.unwrap_err().is_cancelled());
            assert!(matches!(events.next().await, Some(Inbound::Disconnected(1))));
        })
        .await
        .expect("the session makes progress in both directions");
    }

    async fn hello(client: &mut tokio::io::DuplexStream, protocol: u32) {
        let hello = ShellMessage::Hello { protocol, client: "helios-hub".into() };
        write_shell_async(client, &hello).await.unwrap();
    }

    #[tokio::test]
    async fn another_protocol_version_is_hung_up_on_without_connecting() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, pipe) = duplex(1024);
            let (inbound, mut events) = futures::channel::mpsc::unbounded();
            let (_outbound, broadcast) = broadcast::channel(4);
            let server = tokio::spawn(serve(1, pipe, inbound, broadcast));
            hello(&mut client, SHELL_PROTOCOL_VERSION + 1).await;
            server.await.unwrap();
            assert!(read_shell_async(&mut client).await.unwrap().is_none(), "no hello back, just a hang-up");
            drop(client);
            assert!(events.next().await.is_none(), "the hub never counted as connected");
        })
        .await
        .expect("finishes");
    }

    #[tokio::test]
    async fn malformed_and_unknown_frames_are_skipped_and_the_session_continues() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, pipe) = duplex(1024);
            let (inbound, mut events) = futures::channel::mpsc::unbounded();
            let (outbound, broadcast) = broadcast::channel(4);
            let _server = tokio::spawn(serve(7, pipe, inbound, broadcast));
            hello(&mut client, SHELL_PROTOCOL_VERSION).await;
            assert!(matches!(read_shell_async(&mut client).await.unwrap(), Some(ShellMessage::Hello { .. })));
            assert!(matches!(events.next().await, Some(Inbound::Connected(7, _))));
            for body in
                [&b"{not json"[..], br#"{"type":"from_the_future","x":1}"#, br#"{"type":"tiling","revision":"x"}"#]
            {
                let mut frame = (body.len() as u32).to_le_bytes().to_vec();
                frame.extend_from_slice(body);
                client.write_all(&frame).await.unwrap();
            }
            let mode = ShellMessage::Mode { mode: ShellMode::Play };
            write_shell_async(&mut client, &mode).await.unwrap();
            assert!(matches!(events.next().await, Some(Inbound::Message(7, message)) if message == mode));
            // The shell's state still reaches the hub, newest revision last.
            for revision in [1, 2] {
                let tiling =
                    ShellMessage::Tiling { revision, active: true, paused: false, windows: 1, workspace: None };
                outbound.send((None, tiling)).unwrap();
            }
            for revision in [1, 2] {
                assert!(matches!(
                    read_shell_async(&mut client).await.unwrap(),
                    Some(ShellMessage::Tiling { revision: r, .. }) if r == revision
                ));
            }
        })
        .await
        .expect("finishes");
    }

    #[test]
    fn a_hub_that_reconnects_gets_a_new_session() {
        let name = format!(r"\\.\pipe\helios-shell-test-{}-reconnect", std::process::id());
        let (inbound, mut events) = futures::channel::mpsc::unbounded();
        let _ipc = start(name.clone(), inbound).unwrap();
        handoff_show(&name, None).unwrap();
        handoff_show(&name, None).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                let mut connected = Vec::new();
                while connected.len() < 2 {
                    if let Some(Inbound::Connected(session, _)) = events.next().await {
                        connected.push(session);
                    }
                }
                assert_eq!(connected, vec![1, 2]);
            })
            .await
            .expect("both connections arrive");
        });
    }

    #[test]
    fn handoff_show_delivers_windowed_request_to_existing_pipe() {
        let name = format!(r"\\.\pipe\helios-shell-test-{}-handoff", std::process::id());
        let (inbound, mut events) = futures::channel::mpsc::unbounded();
        let _ipc = start(name.clone(), inbound).unwrap();

        handoff_show(&name, Some(true)).unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                assert!(
                    matches!(events.next().await, Some(Inbound::Connected(1, client)) if client == "helios-gpui-shell")
                );
                assert!(matches!(
                    events.next().await,
                    Some(Inbound::Message(1, ShellMessage::Show { windowed: Some(true) }))
                ));
            })
            .await
            .expect("running shell receives show handoff");
        });
    }
}
