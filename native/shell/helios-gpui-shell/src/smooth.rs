//! One supervised Smooth companion per desktop. The child has no taskbar or
//! startup authority. Its private pipe is also its lease on the keyboard.
use crate::store::{Store, StoreEvent};
use futures::{StreamExt, channel::mpsc::unbounded};
use gpui::{App, Entity, Window};
use helios_ipc::shell::ShellMode;
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::{self, Sender},
    time::Duration,
};

// Matches the hosted geometry in native/smooth/helios.patch.
pub const BAR_HEIGHT: f32 = 68.;

fn reserves_bar(s: &Store) -> bool {
    s.takeover_phase == crate::takeover::Phase::Active
}

pub fn bottom_clearance(s: &Store, window: &Window) -> f32 {
    let offset = if reserves_bar(s) {
        0
    } else {
        crate::win32::hwnd_of(window).map_or(0, crate::win32::bottom_work_area_offset)
    };
    BAR_HEIGHT + offset as f32 / window.scale_factor()
}

pub fn wanted(s: &Store) -> bool {
    !s.state.classic_bar && !s.state.windowed && !s.editing_widgets
}

#[derive(Debug, PartialEq)]
enum Signal {
    Sync,
    Ready,
    Disconnected,
    Closed,
    Route(String),
}

fn parse(line: String) -> Option<Signal> {
    match line.as_str() {
        "ready" => Some(Signal::Ready),
        "work" | "play" | "games" | "settings" => Some(Signal::Route(line)),
        _ => None,
    }
}

fn supervise(
    dir: PathBuf,
    windows_alt_tab: bool,
    windows_start: bool,
    events: futures::channel::mpsc::UnboundedSender<Signal>,
    commands: mpsc::Receiver<&'static str>,
) -> std::io::Result<()> {
    // A standalone instance keeps its profile, settings, guard and lifetime.
    // Its hidden message window exists only after it can receive requests.
    use windows::{
        Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindow},
        core::w,
    };
    // SAFETY: read-only discovery. Never send commands to a foreign window.
    if let Ok(host) = unsafe { FindWindowW(w!("SmoothShellHost"), None) } {
        let _ = events.unbounded_send(Signal::Ready);
        while unsafe { IsWindow(Some(host)) }.as_bool() {
            if let Err(mpsc::RecvTimeoutError::Disconnected) = commands.recv_timeout(Duration::from_secs(2)) {
                break;
            }
        }
        return Ok(());
    }
    let exe = std::env::current_exe()?.with_file_name("helios-smooth.exe");
    let mut command = Command::new(exe);
    if windows_alt_tab {
        command.env("HELIOS_WINDOWS_ALT_TAB", "1");
    }
    if windows_start {
        command.env("HELIOS_WINDOWS_START", "1");
    }
    let mut child = command
        .arg("--helios")
        .env("SMOOTH_HOME", dir.join("Smooth"))
        .env("HELIOS_SMOOTH_PARENT", std::process::id().to_string())
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let output = child.stdout.take().unwrap();
    let (done, closed) = mpsc::channel();
    std::thread::spawn(move || {
        for event in BufReader::new(output).lines().map_while(Result::ok).filter_map(parse) {
            if events.unbounded_send(event).is_err() {
                break;
            }
        }
        let _ = events.unbounded_send(Signal::Disconnected);
        let _ = done.send(());
    });
    // No polling while running. A blocked start or teardown cannot strand a hook.
    let mut input = child.stdin.take().unwrap();
    let mut next = commands.recv_timeout(Duration::from_secs(15)).ok();
    while let Some(command) = next {
        if writeln!(input, "{command}").is_err() {
            break;
        }
        next = commands.recv().ok();
    }
    drop(input);
    if closed.recv_timeout(Duration::from_secs(3)).is_err() {
        let _ = child.kill();
    }
    child.wait()?;
    Ok(())
}

fn handoff(store: &Entity<Store>, active: bool, cx: &mut App) {
    store.update(cx, |s, cx| {
        s.set_smooth(active, cx);
        crate::winkey::set_presented(!s.state.windowed && (!active || !s.state.win_key.is_desktop()));
        cx.emit(StoreEvent::Switcher);
    });
}

pub fn start(store: &Entity<Store>, cx: &mut App) {
    let (tx, mut rx) = unbounded();
    let notify = tx.clone();
    cx.subscribe(store, move |_, event, _| {
        if matches!(
            event,
            StoreEvent::Windowed | StoreEvent::Mode | StoreEvent::Widgets | StoreEvent::Switcher | StoreEvent::Takeover
        ) {
            let _ = notify.unbounded_send(Signal::Sync);
        }
    })
    .detach();
    let _ = tx.unbounded_send(Signal::Sync);
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        let mut running: Option<Sender<&'static str>> = None;
        let mut sent_reservation = None;
        let mut failed = false;
        let mut stopping = false;
        while let Some(event) = rx.next().await {
            let Some(store) = weak.upgrade() else { break };
            cx.update(|cx| {
                let want = wanted(store.read(cx));
                if !want {
                    failed = false;
                }
                match event {
                    Signal::Ready if want && running.is_some() => handoff(&store, true, cx),
                    Signal::Disconnected => {
                        failed = want && !stopping;
                        running = None;
                        stopping = true;
                    }
                    Signal::Closed => {
                        failed = want && (failed || !stopping);
                        stopping = false;
                        running = None;
                        handoff(&store, false, cx);
                    }
                    Signal::Route(route) if store.read(cx).smooth => store.update(cx, |s, cx| match route.as_str() {
                        "work" => {
                            s.select_mode(ShellMode::Work, cx);
                            s.request_present(None, cx);
                        }
                        "play" => s.select_mode(ShellMode::Play, cx),
                        "games" => s.select_mode(ShellMode::Games, cx),
                        "settings" => s.open_settings(None, cx),
                        _ => {}
                    }),
                    _ => {}
                }
                if !want {
                    stopping |= running.take().is_some();
                    if store.read(cx).smooth {
                        handoff(&store, false, cx);
                    }
                } else if let Some(sender) = &running {
                    let s = store.read(cx);
                    if s.smooth {
                        let reserve = reserves_bar(s);
                        if sent_reservation != Some(reserve) {
                            let _ = sender.send(if reserve { "monitor" } else { "work-area" });
                            sent_reservation = Some(reserve);
                        }
                        let _ = sender.send(if s.state.mode == ShellMode::Work { "work" } else { "pause" });
                    }
                } else if !failed && !stopping {
                    let (sender, commands) = mpsc::channel();
                    running = Some(sender);
                    let dir = store.read(cx).data_dir();
                    let state = &store.read(cx).state;
                    sent_reservation = None;
                    let windows_alt_tab = !state.desktop_alt_tab;
                    let windows_start = !state.win_key.is_desktop();
                    let events = tx.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = supervise(dir, windows_alt_tab, windows_start, events.clone(), commands) {
                            eprintln!("Smooth unavailable: {e}");
                        }
                        let _ = events.unbounded_send(Signal::Closed);
                    });
                }
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_known_routes_cross_the_pipe() {
        assert_eq!(parse("ready".into()), Some(Signal::Ready));
        for name in ["work", "play", "games", "settings"] {
            assert_eq!(parse(name.into()), Some(Signal::Route(name.into())));
        }
        assert_eq!(parse("file:///anything".into()), None);
    }
}
