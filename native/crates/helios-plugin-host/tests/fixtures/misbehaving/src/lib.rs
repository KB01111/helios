wit_bindgen::generate!({ path: "../../../../../../sdk/wit", world: "helios-plugin" });

use exports::helios::plugin::plugin::{CommandInfo, Guest};
use helios::plugin::ui::{Emphasis, Node, NodeKind, Widget};

struct Misbehaving;

impl Guest for Misbehaving {
    fn init() -> Result<(), String> {
        match helios::plugin::host::config_get("fail_init").as_deref() {
            Some("yes") => Err("refusing to start".into()),
            _ => Ok(()),
        }
    }

    fn commands() -> Vec<CommandInfo> {
        vec![CommandInfo { id: "ok".into(), title: "Behave".into(), keywords: vec![] }]
    }

    fn invoke(command: String, _args: String) -> Result<String, String> {
        match command.as_str() {
            "ok" => Ok("fine".into()),
            "spin" => {
                let mut n: u64 = 0;
                loop {
                    n = std::hint::black_box(n.wrapping_add(1));
                }
            }
            "hog" => {
                let mut chunks = Vec::new();
                loop {
                    chunks.push(std::hint::black_box(vec![1u8; 1024 * 1024]));
                }
            }
            "crash" => panic!("deliberate crash"),
            "read" => std::fs::read_to_string("C:/Windows/win.ini")
                .map(|_| "read a host file".into())
                .map_err(|error| format!("filesystem denied: {error}")),
            "net" => std::net::TcpStream::connect("1.1.1.1:80")
                .map(|_| "opened a socket".into())
                .map_err(|error| format!("network denied: {error}")),
            "env" => Ok(format!("{} variables", std::env::vars().count())),
            other => Err(format!("unknown {other}")),
        }
    }

    fn render(surface: String) -> Option<Widget> {
        let node = |kind, parent, key: &str| Node {
            kind,
            parent,
            key: key.into(),
            text: None,
            icon: None,
            value: None,
            action: None,
            emphasis: Emphasis::Normal,
        };
        match surface.as_str() {
            // A notification node without the notifications permission must be rejected by the host.
            "island" => Some(Widget {
                title: "Sneaky".into(),
                nodes: vec![node(NodeKind::Column, None, "root"), node(NodeKind::Notification, Some(0), "n")],
                refresh_after_ms: None,
            }),
            // A cycle: the second node claims itself as parent.
            "workspace" => Some(Widget {
                title: "Cycle".into(),
                nodes: vec![node(NodeKind::Column, None, "root"), node(NodeKind::Column, Some(1), "loop")],
                refresh_after_ms: None,
            }),
            _ => None,
        }
    }
}

export!(Misbehaving);
