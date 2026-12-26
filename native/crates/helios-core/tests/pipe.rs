//! Drives a real Helios Core server over a named pipe, with the Helios Focus plugin installed.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use helios_core::registry::Registry;
use helios_core::server::{self, Options, Shared};
use helios_ipc::{Call, ErrorCode, Frame, Outcome, PROTOCOL_VERSION, Request, ResourceState};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn install_focus(bundled: &Path) {
    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("guests");
    let status = Command::new(env!("CARGO"))
        .args(["build", "--release", "--target", "wasm32-wasip2", "--manifest-path"])
        .arg(repo().join("plugins/focus/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .status()
        .unwrap();
    assert!(status.success());
    let folder = bundled.join("focus");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::copy(target_dir.join("wasm32-wasip2/release/helios_focus.wasm"), folder.join("plugin.wasm")).unwrap();
    std::fs::copy(repo().join("plugins/focus/helios-plugin.toml"), folder.join("helios-plugin.toml")).unwrap();
}

struct Client {
    pipe: NamedPipeClient,
    next: u64,
}

impl Client {
    async fn connect(name: &str) -> Client {
        for _ in 0..50 {
            if let Ok(pipe) = ClientOptions::new().open(name) {
                return Client { pipe, next: 1 };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("could not connect to {name}");
    }

    async fn send(&mut self, call: Call) -> u64 {
        let id = self.next;
        self.next += 1;
        helios_ipc::write_frame(&mut self.pipe, &Frame::Request(Request { id, timeout_ms: None, call })).await.unwrap();
        id
    }

    async fn receive(&mut self) -> Frame {
        tokio::time::timeout(Duration::from_secs(20), helios_ipc::read_frame(&mut self.pipe))
            .await
            .expect("answer in time")
            .unwrap()
            .expect("connection open")
            .unwrap()
    }

    /// Sends a call and returns its outcome, skipping any events in between.
    async fn call(&mut self, call: Call) -> Outcome {
        let id = self.send(call).await;
        loop {
            if let Frame::Response(response) = self.receive().await {
                assert_eq!(response.id, id);
                return response.outcome;
            }
        }
    }

    async fn ok(&mut self, call: Call) -> Value {
        match self.call(call).await {
            Outcome::Ok(value) => value,
            Outcome::Error(error) => panic!("{:?}: {}", error.code, error.message),
        }
    }
}

fn error_code(outcome: Outcome) -> ErrorCode {
    match outcome {
        Outcome::Error(error) => error.code,
        Outcome::Ok(value) => panic!("expected an error, got {value}"),
    }
}

fn hello() -> Call {
    Call::Hello { protocol: PROTOCOL_VERSION, client: "test".into() }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serves_the_shell_protocol_end_to_end() {
    let temp = tempfile::tempdir().unwrap();
    let bundled = temp.path().join("bundled");
    install_focus(&bundled);
    let registry = Registry::scan(Some(&bundled), None, &temp.path().join("state"), false);
    let shared = Shared::new(registry, false).unwrap();
    let name = format!(r"\\.\pipe\helios-core-test-{}", std::process::id());
    let server = tokio::spawn(server::run(
        shared.clone(),
        Options { pipe_name: name.clone(), idle_exit: None, safe_mode: false },
    ));

    let mut client = Client::connect(&name).await;
    // Nothing but hello works before the handshake.
    assert_eq!(error_code(client.call(Call::Health).await), ErrorCode::HandshakeRequired);
    assert_eq!(
        error_code(client.call(Call::Hello { protocol: 99, client: "future".into() }).await),
        ErrorCode::UnsupportedVersion
    );
    let hello_result = client.ok(hello()).await;
    assert_eq!(hello_result["protocol"], PROTOCOL_VERSION);

    let plugins = client.ok(Call::ListPlugins).await;
    assert_eq!(plugins[0]["id"], "helios.focus");
    assert_eq!(plugins[0]["state"], "ready", "bundled plugins without permissions start enabled");

    let commands = client.ok(Call::ListCommands).await;
    assert!(commands.as_array().unwrap().iter().any(|command| command["id"] == "focus.start"));

    client.ok(Call::Subscribe { topics: vec!["plugin.".into(), "policy.".into()] }).await;
    let started = client
        .ok(Call::Invoke {
            plugin: "helios.focus".into(),
            command: "focus.start".into(),
            args: json!({ "minutes": 10 }),
        })
        .await;
    assert_eq!(started["message"], "Focus session started: 10 minutes");
    let widget = client.ok(Call::Render { plugin: "helios.focus".into(), surface: "dynamic_bar".into() }).await;
    assert_eq!(widget["title"], "Focus");

    let unknown =
        client.call(Call::Invoke { plugin: "nobody.here".into(), command: "x".into(), args: Value::Null }).await;
    assert_eq!(error_code(unknown), ErrorCode::NotFound);

    // Focus asks to keep running in games, so a game policy leaves it available.
    client.ok(Call::SetPolicy { state: ResourceState::Game }).await;
    let health = client.ok(Call::Health).await;
    assert_eq!(health["policy"], "game");
    assert!(client.ok(Call::Render { plugin: "helios.focus".into(), surface: "island".into() }).await.is_object());

    // Disabling drops the instance; calls are refused.
    client.ok(Call::SetPluginEnabled { plugin: "helios.focus".into(), enabled: false, granted: vec![] }).await;
    let refused = client.call(Call::Render { plugin: "helios.focus".into(), surface: "island".into() }).await;
    assert_eq!(error_code(refused), ErrorCode::Disabled);
    assert_eq!(client.ok(Call::Health).await["plugins_running"], 0);

    // A second client works alongside the first.
    let mut second = Client::connect(&name).await;
    second.ok(hello()).await;
    assert_eq!(second.ok(Call::ListPlugins).await[0]["state"], "disabled");

    client.ok(Call::Shutdown).await;
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_frames_close_the_connection_but_not_the_server() {
    let temp = tempfile::tempdir().unwrap();
    let registry = Registry::scan(None, None, temp.path(), false);
    let shared: Arc<Shared> = Shared::new(registry, true).unwrap();
    let name = format!(r"\\.\pipe\helios-core-test-big-{}", std::process::id());
    let server = tokio::spawn(server::run(
        shared.clone(),
        Options { pipe_name: name.clone(), idle_exit: None, safe_mode: true },
    ));

    let mut client = Client::connect(&name).await;
    client.pipe.write_all(&u32::MAX.to_le_bytes()).await.unwrap();
    match client.receive().await {
        Frame::Response(response) => assert_eq!(error_code(response.outcome), ErrorCode::InvalidRequest),
        other => panic!("{other:?}"),
    }
    let closed = helios_ipc::read_frame(&mut client.pipe).await;
    assert!(matches!(closed, Ok(None) | Err(_)), "the connection closes");

    let mut fresh = Client::connect(&name).await;
    assert_eq!(fresh.ok(hello()).await["safe_mode"], true);
    fresh.ok(Call::Shutdown).await;
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exits_when_idle_and_refuses_a_second_server() {
    let temp = tempfile::tempdir().unwrap();
    let shared = Shared::new(Registry::scan(None, None, temp.path(), false), false).unwrap();
    let name = format!(r"\\.\pipe\helios-core-test-idle-{}", std::process::id());
    let options = || Options { pipe_name: name.clone(), idle_exit: Some(Duration::from_millis(300)), safe_mode: false };
    let server = tokio::spawn(server::run(shared, options()));
    tokio::time::sleep(Duration::from_millis(50)).await;

    let squatter = Shared::new(Registry::scan(None, None, temp.path(), false), false).unwrap();
    assert!(server::run(squatter, options()).await.is_err(), "the pipe name is taken");

    tokio::time::timeout(Duration::from_secs(5), server).await.expect("idle exit").unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_client_capacity_does_not_stop_core_and_recovers_after_disconnect() {
    let temp = tempfile::tempdir().unwrap();
    let shared = Shared::new(Registry::scan(None, None, temp.path(), false), false).unwrap();
    let name = format!(r"\\.\pipe\helios-core-test-capacity-{}", std::process::id());
    let server =
        tokio::spawn(server::run(shared, Options { pipe_name: name.clone(), idle_exit: None, safe_mode: false }));

    // Keep these stage diagnostics: libtest captures them on successful runs,
    // while a Windows CI failure needs to identify the exact stage that failed.
    let mut clients = Vec::new();
    for index in 0..4 {
        eprintln!("capacity: connecting and handshaking client {index}");
        let mut client = Client::connect(&name).await;
        assert_eq!(client.ok(hello()).await["protocol"], PROTOCOL_VERSION);
        clients.push(client);
    }
    assert!(!server.is_finished(), "all four connections must be served");
    for (index, client) in clients.iter_mut().enumerate() {
        eprintln!("capacity: checking health of client {index}");
        assert!(client.ok(Call::Health).await.is_object());
    }
    // A fifth client may connect to the reserved listener, but must not be
    // served until a slot is freed. Send its hello without waiting for a reply.
    eprintln!("capacity: fifth connection pending");
    let mut replacement = Client::connect(&name).await;
    let hello_id = replacement.send(hello()).await;
    assert!(!server.is_finished(), "listener must remain live at capacity");
    let response = {
        // A timed-out framed read may have consumed part of a frame. Keep
        // polling the same future after releasing a slot instead of starting
        // a new read and losing those bytes.
        let pending_hello = replacement.receive();
        tokio::pin!(pending_hello);
        assert!(
            tokio::time::timeout(Duration::from_millis(100), pending_hello.as_mut()).await.is_err(),
            "fifth hello must remain unanswered while all four clients are connected"
        );
        drop(clients.pop());
        eprintln!("capacity: freed slot, awaiting pending hello");
        pending_hello.await
    };
    match response {
        Frame::Response(response) => {
            assert_eq!(response.id, hello_id);
            match response.outcome {
                Outcome::Ok(value) => assert_eq!(value["protocol"], PROTOCOL_VERSION),
                Outcome::Error(error) => panic!("pending hello failed: {:?}: {}", error.code, error.message),
            }
        }
        other => panic!("expected hello response, got {other:?}"),
    }
    assert!(replacement.ok(Call::Health).await.is_object());
    // Repeated fast replacement while the other three handles stay open.
    for iteration in 0..25 {
        drop(replacement);
        eprintln!("capacity: reconnect iteration {iteration}");
        replacement = Client::connect(&name).await;
        assert_eq!(replacement.ok(hello()).await["protocol"], PROTOCOL_VERSION);
    }
    for client in &mut clients {
        assert!(client.ok(Call::Health).await.is_object());
    }
    drop(clients);
    eprintln!("capacity: shutdown acknowledgement");
    replacement.ok(Call::Shutdown).await;
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nonreading_client_does_not_exhaust_core_instances() {
    let temp = tempfile::tempdir().unwrap();
    let shared = Shared::new(Registry::scan(None, None, temp.path(), false), false).unwrap();
    let name = format!(r"\\.\pipe\helios-core-test-stalled-{}", std::process::id());
    let server =
        tokio::spawn(server::run(shared, Options { pipe_name: name.clone(), idle_exit: None, safe_mode: false }));
    let mut healthy = Vec::new();
    for _ in 0..3 {
        let mut client = Client::connect(&name).await;
        client.ok(hello()).await;
        healthy.push(client);
    }
    let mut stalled = Client::connect(&name).await;
    stalled.ok(hello()).await;
    // Fill the outbound pipe while intentionally retaining its client handle.
    // The writer's deadline must release the logical slot.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        for id in 2..10000 {
            let frame = Frame::Request(Request { id, timeout_ms: None, call: Call::Health });
            if helios_ipc::write_frame(&mut stalled.pipe, &frame).await.is_err() {
                break;
            }
        }
    })
    .await;
    let mut replacement = Client::connect(&name).await;
    assert_eq!(replacement.ok(hello()).await["protocol"], PROTOCOL_VERSION);
    for client in &mut healthy {
        assert!(client.ok(Call::Health).await.is_object());
    }
    drop(stalled);
    drop(healthy);
    replacement.ok(Call::Shutdown).await;
    tokio::time::timeout(Duration::from_secs(5), server).await.unwrap().unwrap().unwrap();
}
