//! Helios Focus: timed, distraction-free work sessions.
//!
//! The reference sandboxed plugin. It shows how a plugin contributes palette commands and declarative widgets
//! without drawing anything or running a timer of its own: the shell asks for a render while the widget is visible
//! and honours `refresh_after_ms`, so a hidden or idle session costs nothing.

use std::cell::RefCell;
use std::time::{SystemTime, UNIX_EPOCH};

wit_bindgen::generate!({
    path: "../../sdk/wit",
    world: "helios-plugin",
});

use exports::helios::plugin::plugin::{CommandInfo, Guest};
use helios::plugin::host::{self, LogLevel};
use helios::plugin::ui::{Emphasis, Node, NodeKind, Widget};

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    Running { ends_at_ms: u64 },
    Paused { remaining_ms: u64 },
    Done,
}

struct Session {
    phase: Phase,
    length_ms: u64,
    default_minutes: u64,
}

thread_local! {
    static SESSION: RefCell<Session> = const {
        RefCell::new(Session { phase: Phase::Idle, length_ms: 25 * 60_000, default_minutes: 25 })
    };
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Reads `{"minutes": N}` without pulling a JSON parser into an 8 MiB sandbox.
fn minutes_arg(args: &str) -> Option<u64> {
    let start = args.find("\"minutes\"")? + "\"minutes\"".len();
    let rest = args[start..].trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits
        .parse()
        .ok()
        .filter(|minutes| (1..=240).contains(minutes))
}

fn remaining_ms(session: &Session, now: u64) -> u64 {
    match session.phase {
        Phase::Running { ends_at_ms } => ends_at_ms.saturating_sub(now),
        Phase::Paused { remaining_ms } => remaining_ms,
        Phase::Idle | Phase::Done => 0,
    }
}

/// Moves a finished session to Done. Time only advances when the shell calls in.
fn settle(session: &mut Session, now: u64) {
    if let Phase::Running { ends_at_ms } = session.phase {
        if now >= ends_at_ms {
            session.phase = Phase::Done;
        }
    }
}

fn clock(ms: u64) -> String {
    let seconds = ms.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn node(kind: NodeKind, parent: Option<u32>, key: &str) -> Node {
    Node {
        kind,
        parent,
        key: key.into(),
        text: None,
        icon: None,
        value: None,
        action: None,
        emphasis: Emphasis::Normal,
    }
}

fn text(parent: u32, key: &str, value: String, emphasis: Emphasis) -> Node {
    Node {
        text: Some(value),
        emphasis,
        ..node(NodeKind::Text, Some(parent), key)
    }
}

fn button(parent: u32, key: &str, label: &str, icon: &str, action: &str) -> Node {
    Node {
        text: Some(label.into()),
        icon: Some(icon.into()),
        action: Some(action.into()),
        ..node(NodeKind::Button, Some(parent), key)
    }
}

struct Focus;

impl Guest for Focus {
    fn init() -> Result<(), String> {
        let minutes = host::config_get("default_minutes")
            .and_then(|value| value.parse().ok())
            .unwrap_or(25);
        if !(1..=240).contains(&minutes) {
            return Err("default_minutes must be between 1 and 240".into());
        }
        SESSION.with_borrow_mut(|session| {
            session.default_minutes = minutes;
            session.length_ms = minutes * 60_000;
        });
        Ok(())
    }

    fn commands() -> Vec<CommandInfo> {
        let command = |id: &str, title: &str, keywords: &[&str]| CommandInfo {
            id: id.into(),
            title: title.into(),
            keywords: keywords.iter().map(|word| (*word).into()).collect(),
        };
        vec![
            command(
                "focus.start",
                "Start a focus session",
                &["pomodoro", "timer", "work", "concentrate"],
            ),
            command(
                "focus.toggle",
                "Pause or resume the focus session",
                &["pause", "resume", "timer"],
            ),
            command(
                "focus.extend",
                "Add five minutes to the focus session",
                &["more", "longer", "timer"],
            ),
            command(
                "focus.stop",
                "End the focus session",
                &["stop", "cancel", "timer"],
            ),
        ]
    }

    fn invoke(command: String, args: String) -> Result<String, String> {
        let now = now_ms();
        SESSION.with_borrow_mut(|session| {
            settle(session, now);
            match command.as_str() {
                "focus.start" => {
                    let minutes = minutes_arg(&args).unwrap_or(session.default_minutes);
                    session.length_ms = minutes * 60_000;
                    session.phase = Phase::Running {
                        ends_at_ms: now + session.length_ms,
                    };
                    host::log(
                        LogLevel::Info,
                        &format!("focus session started for {minutes} minutes"),
                    );
                    Ok(format!("Focus session started: {minutes} minutes"))
                }
                "focus.toggle" => match session.phase {
                    Phase::Running { ends_at_ms } => {
                        session.phase = Phase::Paused {
                            remaining_ms: ends_at_ms.saturating_sub(now),
                        };
                        Ok("Focus session paused".into())
                    }
                    Phase::Paused { remaining_ms } => {
                        session.phase = Phase::Running {
                            ends_at_ms: now + remaining_ms,
                        };
                        Ok("Focus session resumed".into())
                    }
                    Phase::Idle | Phase::Done => Err("No focus session is running".into()),
                },
                "focus.extend" => match session.phase {
                    Phase::Running { ends_at_ms } => {
                        session.phase = Phase::Running {
                            ends_at_ms: ends_at_ms + 5 * 60_000,
                        };
                        session.length_ms += 5 * 60_000;
                        Ok("Added five minutes".into())
                    }
                    Phase::Paused { remaining_ms } => {
                        session.phase = Phase::Paused {
                            remaining_ms: remaining_ms + 5 * 60_000,
                        };
                        session.length_ms += 5 * 60_000;
                        Ok("Added five minutes".into())
                    }
                    Phase::Idle | Phase::Done => Err("No focus session is running".into()),
                },
                "focus.stop" => {
                    let was_active =
                        matches!(session.phase, Phase::Running { .. } | Phase::Paused { .. });
                    session.phase = Phase::Idle;
                    Ok(if was_active {
                        "Focus session ended".into()
                    } else {
                        "No focus session was running".into()
                    })
                }
                other => Err(format!("Unknown command {other}")),
            }
        })
    }

    fn render(surface: String) -> Option<Widget> {
        let now = now_ms();
        SESSION.with_borrow_mut(|session| {
            settle(session, now);
            let remaining = remaining_ms(session, now);
            let progress = if session.length_ms == 0 {
                0.0
            } else {
                1.0 - (remaining as f64 / session.length_ms as f64).clamp(0.0, 1.0)
            };
            let running = matches!(session.phase, Phase::Running { .. });
            let refresh_after_ms = running.then_some(1000);

            match (surface.as_str(), session.phase) {
                // The bar and the island only show an active or just-finished session.
                ("dynamic_bar" | "island", Phase::Idle) => None,
                ("dynamic_bar" | "island", phase) => {
                    let mut nodes = vec![node(NodeKind::Row, None, "root")];
                    nodes.push(Node {
                        icon: Some("Timer".into()),
                        ..node(NodeKind::Icon, Some(0), "icon")
                    });
                    let (label, emphasis) = match phase {
                        Phase::Done => ("Focus done".to_owned(), Emphasis::Accent),
                        Phase::Paused { .. } => {
                            (format!("{} paused", clock(remaining)), Emphasis::Muted)
                        }
                        _ => (clock(remaining), Emphasis::Strong),
                    };
                    nodes.push(text(0, "time", label, emphasis));
                    if phase != Phase::Done {
                        nodes.push(Node {
                            value: Some(progress),
                            ..node(NodeKind::Progress, Some(0), "progress")
                        });
                    }
                    if surface == "island" {
                        match phase {
                            Phase::Done => {
                                nodes.push(button(0, "again", "Again", "Refresh", "focus.start"))
                            }
                            _ => {
                                let (label, icon) = if running {
                                    ("Pause", "Pause")
                                } else {
                                    ("Resume", "Play")
                                };
                                nodes.push(button(0, "toggle", label, icon, "focus.toggle"));
                                nodes.push(button(0, "stop", "End", "Stop", "focus.stop"));
                            }
                        }
                    }
                    Some(Widget {
                        title: "Focus".into(),
                        nodes,
                        refresh_after_ms,
                    })
                }
                ("workspace", phase) => {
                    let mut nodes = vec![node(NodeKind::Card, None, "root")];
                    let headline = match phase {
                        Phase::Idle => "Ready to focus".to_owned(),
                        Phase::Done => "Session complete".to_owned(),
                        Phase::Paused { .. } => format!("{} left, paused", clock(remaining)),
                        Phase::Running { .. } => format!("{} left", clock(remaining)),
                    };
                    nodes.push(text(0, "headline", headline, Emphasis::Strong));
                    if matches!(phase, Phase::Running { .. } | Phase::Paused { .. }) {
                        nodes.push(Node {
                            value: Some(progress),
                            ..node(NodeKind::Progress, Some(0), "progress")
                        });
                    }
                    nodes.push(node(NodeKind::Row, Some(0), "actions"));
                    let actions = (nodes.len() - 1) as u32;
                    match phase {
                        Phase::Idle | Phase::Done => {
                            let label = format!("Start {} min", session.default_minutes);
                            nodes.push(button(actions, "start", &label, "Play", "focus.start"));
                        }
                        _ => {
                            let (label, icon) = if running {
                                ("Pause", "Pause")
                            } else {
                                ("Resume", "Play")
                            };
                            nodes.push(button(actions, "toggle", label, icon, "focus.toggle"));
                            nodes.push(button(actions, "extend", "+5 min", "Add", "focus.extend"));
                            nodes.push(button(actions, "stop", "End", "Stop", "focus.stop"));
                        }
                    }
                    Some(Widget {
                        title: "Focus".into(),
                        nodes,
                        refresh_after_ms,
                    })
                }
                _ => None,
            }
        })
    }
}

export!(Focus);
