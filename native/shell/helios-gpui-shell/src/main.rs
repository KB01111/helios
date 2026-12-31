#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! `helios-gpui-shell`: the always-on Helios desktop.
//!
//! One frameless GPUI window (Direct3D 11 + DirectComposition) draws the top islands, the hero clock and app grid,
//! the widget rail and the dock. Heavy configuration stays in the WinUI 3 hub, which runs only while open; the
//! two talk over `\\.\pipe\helios-shell-ipc-<SID>` and share `theme.json`. See docs/architecture/gpui-shell.md.

mod access;
mod ai;
mod bluetooth;
mod calc;
mod clock;
mod controller;
mod crash;
mod displays;
mod edge;
mod file_search;
mod focus;
mod fonts;
pub mod glide;
mod hdr;
mod hotkey;
mod icons;
mod ipc;
mod keyboard;
mod media;
mod mixer;
mod notifications;
mod occlusion;
mod palette;
mod pixelperch;
mod plugins;
mod power;
mod power_mode;
mod quick;
mod session;
mod smooth;
mod stage;
mod state;
mod store;
mod switcher;
mod switcher_keys;
mod switcher_layout;
mod system_search;
mod takeover;
mod theme;
mod tile_overlay;
mod tiler;
mod tiler_win32;
mod touch;
mod tray;
mod views;
mod vpn;
mod wallpaper;
mod widget_grid;
mod wifi;
mod win32;
mod winkey;
mod zorder;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{
    App, AppContext, Bounds, KeyBinding, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, actions,
    px, size,
};
use helios_theme::Theme;

// GPUI display coordinates are logical pixels. Leave space for the native frame
// even on a scaled laptop where the work area is smaller than our usual minimum.
fn window_geometry(work: Bounds<gpui::Pixels>) -> (Bounds<gpui::Pixels>, gpui::Size<gpui::Pixels>) {
    let width = (f32::from(work.size.width) - 48.).clamp(1., 1600.);
    let height = (f32::from(work.size.height) - 80.).clamp(1., 960.);
    let frame = size(px(width), px(height));
    let origin = gpui::point(
        work.origin.x + (work.size.width - frame.width) / 2.,
        work.origin.y + (work.size.height - frame.height) / 2.,
    );
    (Bounds::new(origin, frame), size(px(width.min(1100.)), px(height.min(700.))))
}

#[test]
fn window_fits_scaled_and_offset_work_areas() {
    for (w, h) in [(1024., 640.), (1280., 672.), (1920., 1040.)] {
        let work = Bounds::new(gpui::point(px(-1280.), px(40.)), size(px(w), px(h)));
        let (window, minimum) = window_geometry(work);
        assert!(minimum.width <= window.size.width && minimum.height <= window.size.height);
        assert_eq!(window.center(), work.center());
        assert!(window.size.width <= px(w - 48.) && window.size.height <= px(h - 80.));
        assert!(window.size.width <= px(1600.) && window.size.height <= px(960.));
    }
}

use crate::ipc::Inbound;
use crate::theme::ThemeGlobal;

actions!(helios_shell, [ToggleTelemetry, ToggleWindowed, OpenDrawer, OpenQuickAccess, ToggleAi, CloseOverlay, Quit]);

struct Args {
    sign_in: bool,
    data_dir: Option<PathBuf>,
    windowed: Option<bool>,
    /// The shell restarted after a crash (see `crash.rs`).
    restarted: bool,
    /// The crashed shell to wait for before starting.
    after: Option<u32>,
}

fn parse_args() -> Args {
    let mut args = Args { sign_in: false, data_dir: None, windowed: None, restarted: false, after: None };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--data-dir" => args.data_dir = iter.next().map(PathBuf::from),
            "--windowed" => args.windowed = Some(true),
            "--sign-in" => args.sign_in = true,
            "--desktop" => args.windowed = Some(false),
            crash::RESTARTED_ARG => args.restarted = true,
            crash::AFTER_ARG => args.after = iter.next().and_then(|pid| pid.parse().ok()),
            "--help" | "-h" => {
                println!("helios-gpui-shell [--data-dir <folder>] [--windowed | --desktop]");
                std::process::exit(0);
            }
            other => eprintln!("helios-gpui-shell: ignoring unknown argument {other}"),
        }
    }
    args
}

fn load_theme(path: &std::path::Path) -> (Theme, Option<String>) {
    if let Err(error) = Theme::ensure_file(path) {
        return (Theme::default(), Some(error.to_string()));
    }
    // An Ink or Blue Space file nobody edited was only ever an old default: it moves to PixelPerch.
    if let Err(error) = Theme::adopt_default(path) {
        eprintln!("helios-gpui-shell: theme.json stays as it is: {error}");
    }
    match Theme::load(path) {
        Ok(theme) => (theme, None),
        Err(error) => (Theme::default(), Some(error.to_string())),
    }
}

/// Binds the Quick Access shortcut inside the window and registers it system-wide, so it opens the palette from
/// any app. When the configured shortcut is empty, invalid, conflicts with an existing shell binding, or is already
/// owned by another app, Helios probes non-conflicting in-window fallback chords (`Ctrl+Shift+P`, then
/// `Ctrl+Alt+Space`), binds the first one that is not globally owned by another app, and explains why in the
/// shell's notice line.
fn start_quick_access(store: &gpui::Entity<store::Store>, cx: &mut App) {
    let bind_local_fallback =
        |skip: Option<&str>, store: &gpui::Entity<store::Store>, cx: &mut App| -> Option<String> {
            let primary = hotkey::local_fallback_for(skip);
            let secondary =
                if primary == hotkey::LOCAL_FALLBACK { hotkey::ALT_LOCAL_FALLBACK } else { hotkey::LOCAL_FALLBACK };
            let chosen = [primary, secondary].into_iter().find(|&candidate| {
                skip.is_none_or(|taken| !taken.eq_ignore_ascii_case(candidate))
                    && hotkey::parse(candidate).is_ok_and(win32::hotkey_available)
            })?;
            cx.bind_keys([KeyBinding::new(chosen, OpenQuickAccess, None)]);
            let label = hotkey::label(chosen);
            store.update(cx, |store, _| store.quick_access_local_shortcut = Some(label.clone()));
            Some(label)
        };
    let spec = store.read(cx).state.quick_access_shortcut.trim().to_string();
    if spec.is_empty() {
        if bind_local_fallback(None, store, cx).is_none() {
            let notice = "Quick Access fallback shortcuts are owned by other apps; open Quick Access from the Helios menu or set quickAccessShortcut in shell-state.json.".to_string();
            eprintln!("helios-gpui-shell: {notice}");
            store.update(cx, |store, cx| {
                store.notice = Some(notice);
                cx.emit(store::StoreEvent::Hub);
            });
        }
        return;
    }
    let failure = if let Some(owner) = hotkey::shell_conflict(&spec) {
        match bind_local_fallback(None, store, cx) {
            Some(fallback) => format!(
                "Quick Access shortcut {} conflicts with Helios's {owner} shortcut; using {fallback} inside Helios. Change quickAccessShortcut in shell-state.json.",
                hotkey::label(&spec),
            ),
            None => format!(
                "Quick Access shortcut {} conflicts with Helios's {owner} shortcut and fallback shortcuts are unavailable; open Quick Access from the Helios menu or change quickAccessShortcut in shell-state.json.",
                hotkey::label(&spec),
            ),
        }
    } else {
        match hotkey::parse(&spec) {
            Err(reason) => match bind_local_fallback(None, store, cx) {
                Some(fallback) => format!(
                    "Quick Access shortcut \"{spec}\" is not valid ({reason}); using {fallback} inside Helios. Fix quickAccessShortcut in shell-state.json.",
                ),
                None => format!(
                    "Quick Access shortcut \"{spec}\" is not valid ({reason}) and fallback shortcuts are unavailable; open Quick Access from the Helios menu or fix quickAccessShortcut in shell-state.json.",
                ),
            },
            Ok(key) => {
                let (pressed, mut presses) = unbounded::<isize>();
                match win32::start_hotkey(key, pressed) {
                    Ok(thread) => {
                        if let Some(keys) = hotkey::keystroke(&spec) {
                            // KeyBinding wants a 'static string; this runs once per start.
                            cx.bind_keys([KeyBinding::new(Box::leak(keys.into_boxed_str()), OpenQuickAccess, None)]);
                        }
                        let label = hotkey::label(&spec);
                        store.update(cx, |store, _| {
                            store.quick_access_hotkey = Some(label.clone());
                            store.quick_access_local_shortcut = Some(label);
                        });
                        let weak = store.downgrade();
                        cx.spawn(async move |cx| {
                            let _thread = thread;
                            while let Some(foreground) = presses.next().await {
                                if weak.update(cx, |store, cx| store.summon(foreground, cx)).is_err() {
                                    break;
                                }
                            }
                        })
                        .detach();
                        return;
                    }
                    Err(error) => {
                        let taken = hotkey::keystroke(&spec);
                        // A PixelPerch installed on its own may be the one that holds it (Alt+Space is its default).
                        let hint =
                            if pixelperch::separate_copy_running() { pixelperch::SEPARATE_COPY_HINT } else { "" };
                        match bind_local_fallback(taken.as_deref(), store, cx) {
                            Some(fallback) => format!(
                                "{} is unavailable system-wide ({error}); use {fallback} while Helios is in front, or change quickAccessShortcut in shell-state.json.{hint}",
                                hotkey::label(&spec),
                            ),
                            None => format!(
                                "{} is unavailable system-wide ({error}) and fallback shortcuts are also owned by other apps; open Quick Access from the Helios menu or change quickAccessShortcut in shell-state.json.{hint}",
                                hotkey::label(&spec),
                            ),
                        }
                    }
                }
            }
        }
    };
    eprintln!("helios-gpui-shell: {failure}");
    store.update(cx, |store, cx| {
        store.notice = Some(failure);
        cx.emit(store::StoreEvent::Hub);
    });
}

/// Power status broadcasts reach the shell window's subclass (`zorder.rs`), which forwards them here.
fn start_power(store: &gpui::Entity<store::Store>, cx: &mut App) {
    if let Some(mut levels) = power::subscribe_brightness() {
        if let Some(hwnd) = store.read(cx).hwnd {
            power::register_brightness(hwnd);
        }
        let weak = store.downgrade();
        cx.spawn(async move |cx| {
            while let Some(level) = levels.next().await {
                if weak.update(cx, |store, cx| store.brightness_changed(level, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    let Some(mut changes) = power::subscribe() else { return };
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        while changes.next().await.is_some() {
            if weak.update(cx, |store, cx| store.power_changed(cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Ctrl+Alt+Shift+W from any app: back to Windows (see `Store::return_to_windows`). Registered on a thread of its own,
/// like the Quick Access shortcut, so it works with the shell in the background; Helios Recovery in Start covers a
/// shell that no longer responds.
fn start_return_to_windows(store: &gpui::Entity<store::Store>, cx: &mut App) {
    let Ok(key) = hotkey::parse(hotkey::RETURN_TO_WINDOWS) else { return };
    let (pressed, mut presses) = unbounded::<isize>();
    match win32::start_hotkey(key, pressed) {
        Ok(thread) => {
            let weak = store.downgrade();
            cx.spawn(async move |cx| {
                let _thread = thread;
                while presses.next().await.is_some() {
                    if weak.update(cx, |store, cx| store.return_to_windows(cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Err(error) => eprintln!(
            "helios-gpui-shell: {} is unavailable ({error}); Return to Windows stays in the Helios menu and Quick Access",
            hotkey::RETURN_TO_WINDOWS_LABEL
        ),
    }
}

/// The notification area while Explorer's taskbar is hidden (`tray.rs`): a thread that engages and lets go on its
/// own and sends the icons to the bar.
/// Input language changes reach the shell window as shell hook messages (`keyboard.rs`).
fn start_keyboard(store: &gpui::Entity<store::Store>, cx: &mut App) {
    let Some(mut layouts) = keyboard::subscribe() else { return };
    let Some(hwnd) = store.read(cx).hwnd else { return };
    keyboard::register(hwnd);
    store.update(cx, |store, cx| store.layout_changed(keyboard::current(), false, cx));
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        while let Some(layout) = layouts.next().await {
            if weak.update(cx, |store, cx| store.layout_changed(layout, true, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

/// Reads the controller while the shell is in front and turns its presses into the keys the views answer to.
fn start_controller(store: &gpui::Entity<store::Store>, window: gpui::AnyWindowHandle, cx: &mut App) {
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        let mut pad = controller::Pad::default();
        let mut in_front = false;
        loop {
            let Ok(hwnd) = weak.read_with(cx, |store, _| store.hwnd) else { break };
            let front = hwnd.is_some_and(win32::is_foreground);
            if front != in_front {
                in_front = front;
                pad.reset();
            }
            let state = if front { controller::read() } else { None };
            let wait = match state {
                Some(_) => controller::ACTIVE,
                None if front => controller::DISCOVERY,
                None => controller::BACKGROUND,
            };
            if let Some((buttons, x, y)) = state {
                for input in pad.step(buttons, x, y, std::time::Instant::now()) {
                    let _ = match input {
                        controller::Input::Key(key) => cx.update_window(window, |_, window, cx| {
                            if let Ok(keystroke) = gpui::Keystroke::parse(key) {
                                window.dispatch_keystroke(keystroke, cx);
                            }
                        }),
                        controller::Input::QuickAccess => weak.update(cx, |store, cx| {
                            let open = !store.palette_open;
                            store.set_palette(open, cx);
                        }),
                        controller::Input::ControlCenter => weak.update(cx, |store, cx| store.open_control_center(cx)),
                    };
                }
            }
            cx.background_executor().timer(wait).await;
        }
    })
    .detach();
}

fn start_tray(store: &gpui::Entity<store::Store>, cx: &mut App) {
    let (snapshots, mut changes) = unbounded::<tray::TraySnapshot>();
    let mode = store.read(cx).state.tray_icons;
    match tray::start(mode, snapshots) {
        Ok(thread) => store.update(cx, |store, _| store.tray_thread = Some(thread)),
        Err(error) => {
            eprintln!("helios-gpui-shell: the tray could not start ({error})");
            return;
        }
    }
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        while let Some(snapshot) = changes.next().await {
            if weak.update(cx, |store, cx| store.tray_changed(snapshot, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

fn start_win_key(store: &gpui::Entity<store::Store>, cx: &mut App) {
    let (pressed, mut receive) = unbounded();
    match win32::start_hotkey(hotkey::parse(hotkey::APPS).unwrap(), pressed) {
        Ok(registration) => {
            let weak = store.downgrade();
            cx.spawn(async move |cx| {
                let _registration = registration;
                while let Some(hwnd) = receive.next().await {
                    if weak.update(cx, |s, cx| s.summon_overlay(hwnd, true, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        Err(error) => store.update(cx, |s, cx| {
            let previous = s.notice.take().unwrap_or_default();
            s.notice = Some(format!(
                "Ctrl+Space is unavailable ({error}). Open All apps from the dock’s Helios mark. {previous}"
            ));
            cx.emit(store::StoreEvent::Hub);
        }),
    }
    touch::start_overview(store, cx);
    let (taps, mut tapped) = unbounded();
    winkey::set_presented(!store.read(cx).state.windowed);
    let mode = store.read(cx).state.win_key;
    if let Err(error) = winkey::start(mode, taps) {
        eprintln!("helios-gpui-shell: the Win key hook could not start ({error})");
        return;
    }
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        while let Some((foreground, number)) = tapped.next().await {
            if weak
                .update(cx, |store, cx| {
                    if number == 0 {
                        store.summon_overlay(foreground, true, cx);
                    } else if number >= 10 {
                        if number == 10 {
                            store.set_workspace(None, cx);
                        } else if let Some(w) = store.workspaces.get(number - 11) {
                            store.set_workspace(Some(w.id.clone()), cx);
                        }
                    } else if let Some(key) = store.dock.get(number - 1).map(|a| a.id().to_owned()) {
                        store.activate_dock(&key, cx);
                    } else if let Some(id) = store.workspaces.get(number - 1 - store.dock.len()).map(|w| w.id.clone()) {
                        store.set_workspace(Some(id), cx);
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

fn main() {
    let args = parse_args();
    if let Some(pid) = args.after {
        crash::wait_for(pid);
    }
    let data_dir = win32::data_dir(args.data_dir);
    let theme_path = data_dir.join(helios_theme::FILE_NAME);
    let _ = std::fs::create_dir_all(&data_dir);
    crash::install(&data_dir, args.windowed);

    let (inbound_tx, mut inbound) = unbounded::<Inbound>();
    let pipe = win32::current_user_sid().map(|sid| helios_ipc::shell::shell_pipe_name(&sid));
    let ipc = match pipe {
        Ok(name) => match ipc::start(name.clone(), inbound_tx) {
            Ok(ipc) => Some(ipc),
            Err(error) if error.raw_os_error() == Some(5) || error.raw_os_error() == Some(231) => {
                // ERROR_ACCESS_DENIED / ERROR_PIPE_BUSY on a first instance: another shell owns the pipe.
                if args.sign_in {
                    return;
                }
                if let Err(handoff) = ipc::handoff_show(&name, args.windowed) {
                    eprintln!("helios-gpui-shell is already running (could not forward launch: {handoff}).");
                }
                return;
            }
            Err(error) => {
                eprintln!("helios-gpui-shell: the hub link is unavailable ({error}); continuing without it.");
                None
            }
        },
        Err(error) => {
            eprintln!("helios-gpui-shell: the hub link is unavailable ({error}); continuing without it.");
            None
        }
    };

    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        // Register file watchers before initial reads so replacements during startup are not missed.
        let _ = std::fs::create_dir_all(&data_dir);
        let (theme_tx, mut theme_changes) = unbounded::<()>();
        let theme_watcher = theme::watch(&theme_path, theme_tx).ok();
        let (projects_tx, mut projects_changes) = unbounded::<()>();
        let projects_watcher = theme::watch(&data_dir.join(state::PROJECTS_FILE_NAME), projects_tx).ok();

        let (theme, error) = load_theme(&theme_path);
        fonts::register(cx);
        let installed_fonts = cx.text_system().all_font_names();
        let base = theme::resolve_fonts(theme, &installed_fonts);
        // The settings the first theme is adapted to: the watcher below compares against these, not against a later
        // read, so a change between here and the watcher's start is still noticed.
        let initial_access = access::system();
        // The island is not running yet: the first theme is Helios's own, and it is fitted to the island once it is.
        let adapted = Arc::new(access::adapt(base.clone(), &initial_access));
        tile_overlay::set_accent(adapted.color.accent_bright.to_rgba_u32() >> 8);
        cx.set_global(ThemeGlobal {
            theme: adapted.clone(),
            dock_preferences: Default::default(),
            dock: theme::DockAppearance::resolve(Default::default(), None, adapted.metrics.dock_bottom_margin),
            bar: adapted,
            base: Arc::new(base),
            installed_fonts,
            path: theme_path.clone(),
            error: error.map(Into::into),
        });
        ai::init(cx);

        let (store, window_events) = store::create(&data_dir, ipc, args.restarted, cx);
        let state = &store.read(cx).state;
        let windowed = if args.sign_in { state.sign_in_windowed() } else { args.windowed.unwrap_or(state.windowed) };
        store.update(cx, |store, _| store.state.windowed = windowed);
        crash::set_presentation(windowed);

        // PixelPerch's island: its supervisor's reports and its look file both arrive here.
        let (perch_tx, mut perch_events) = unbounded::<pixelperch::Event>();
        // Helios's own shortcuts, from its settings: the island leaves them alone (also after a restart).
        let reserved = pixelperch::reserved_keys(&store.read(cx).state.quick_access_shortcut);
        let perch_global = pixelperch::PerchGlobal::new(&data_dir, !windowed, reserved, perch_tx);
        let (look_changes_tx, mut look_changes) = unbounded::<()>();
        let _ = std::fs::create_dir_all(perch_global.look_path().parent().unwrap_or(&data_dir));
        let look_watcher = theme::watch(perch_global.look_path(), look_changes_tx).ok();
        cx.set_global(perch_global);
        cx.global_mut::<ThemeGlobal>().dock_preferences = store.read(cx).state.dock;
        // The first theme was composed before the island's state was known (it matters for the preview).
        views::recompose_theme(cx);
        // The look file, debounced like theme.json: one write can be reported more than once.
        cx.spawn(async move |cx| {
            let _watcher = look_watcher;
            while look_changes.next().await.is_some() {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                while look_changes.try_recv().is_ok() {}
                cx.update(|cx| pixelperch::apply(pixelperch::Event::Look, cx));
            }
        })
        .detach();
        // An island that was given up says so in the notice line, and the bar keeps its clock.
        let perch_store = store.downgrade();
        cx.spawn(async move |cx| {
            while let Some(event) = perch_events.next().await {
                if let Some(notice) = cx.update(|cx| pixelperch::apply(event, cx)) {
                    let _ = perch_store.update(cx, |store, cx| {
                        store.notice = Some(notice.to_string());
                        cx.emit(store::StoreEvent::Hub);
                    });
                }
            }
        })
        .detach();

        // Hub messages.
        let weak = store.downgrade();
        cx.spawn(async move |cx| {
            while let Some(message) = inbound.next().await {
                let alive = weak.update(cx, |store, cx| match message {
                    Inbound::Connected(session, client) => store.hub_connected(session, client, cx),
                    Inbound::Disconnected(session) => store.hub_disconnected(session, cx),
                    Inbound::Message(session, message) => views::apply_hub_message(store, session, message, cx),
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        // theme.json hot reload, debounced: editors write in bursts.
        cx.spawn(async move |cx| {
            let _watcher = theme_watcher;
            while theme_changes.next().await.is_some() {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                while theme_changes.try_recv().is_ok() {}
                cx.update(views::reload_theme);
            }
        })
        .detach();

        // Contrast themes and Text size: Windows broadcasts a settings change, the shell window's subclass pokes this,
        // and the theme is adapted again only when one of them really changed (the broadcast is frequent).
        let (access_changes, mut access_pokes) = futures::channel::mpsc::unbounded::<()>();
        access::watch(access_changes);
        cx.spawn(async move |cx| {
            let mut last = initial_access;
            while access_pokes.next().await.is_some() {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                while access_pokes.try_recv().is_ok() {}
                let now = access::system();
                if now != last {
                    last = now;
                    cx.update(views::recompose_theme);
                }
            }
        })
        .detach();

        let weak = store.downgrade();
        cx.spawn(async move |cx| {
            let _watcher = projects_watcher;
            while projects_changes.next().await.is_some() {
                cx.background_executor().timer(Duration::from_millis(120)).await;
                while projects_changes.try_recv().is_ok() {}
                if weak.update(cx, store::Store::read_projects).is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.bind_keys([
            KeyBinding::new("ctrl-shift-f", ToggleTelemetry, None),
            KeyBinding::new("f11", ToggleWindowed, None),
            KeyBinding::new(hotkey::APPS, OpenDrawer, None),
            KeyBinding::new(hotkey::AI, ToggleAi, None),
            KeyBinding::new("escape", CloseOverlay, None),
        ]);

        let display = cx.primary_display();
        let display_bounds = display.as_ref().map(|d| d.bounds());
        let (preview, minimum) = display
            .as_ref()
            .map(|d| window_geometry(d.visible_bounds()))
            .unwrap_or_else(|| (Bounds::centered(None, size(px(1100.), px(700.)), cx), size(px(800.), px(500.))));
        let window_bounds = match (windowed, display_bounds) {
            (false, Some(bounds)) => WindowBounds::Fullscreen(bounds),
            _ => WindowBounds::Windowed(preview),
        };
        let options = WindowOptions {
            window_bounds: Some(window_bounds),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Helios".into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            kind: WindowKind::Normal,
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("helios-gpui-shell".into()),
            window_min_size: Some(minimum),
            // Idle discipline: when nothing animates GPUI presents nothing; while inactive, cap at ~30 fps.
            inactive_frame_interval: Some(Duration::from_millis(33)),
            ..Default::default()
        };
        let store_for_window = store.clone();
        let window = cx.open_window(options, move |window, cx| {
            let hwnd = win32::hwnd_of(window);
            if let Some(hwnd) = hwnd {
                win32::style_shell_window(hwnd, !windowed);
            }
            let scale = window.scale_factor();
            store_for_window.update(cx, |store, cx| {
                store.hwnd = hwnd;
                store.refresh_windows(cx);
                store.apply_takeover(scale, cx);
            });
            cx.new(|cx| views::HomeView::new(store_for_window.clone(), window, cx))
        });
        let window = match window {
            Ok(window) => window,
            Err(error) => {
                eprintln!("helios-gpui-shell: cannot open the window: {error}");
                cx.quit();
                return;
            }
        };
        // The switcher and secondary wallpaper windows can outlive a closed primary HWND. Quit when the
        // desktop itself closes so no auxiliary window keeps the shell or its keyboard ownership alive.
        let desktop = gpui::AnyWindowHandle::from(window).window_id();
        cx.on_window_closed(move |cx, closed| {
            if closed == desktop {
                switcher::suspend(cx);
                cx.quit();
            }
        })
        .detach();
        // Keep the WinEvent hooks alive for the life of the app.
        std::mem::forget(window_events);
        // The island starts once the desktop is up, so the bar has its room ready when it appears.
        if store.read(cx).state.island && !pixelperch::separate_copy_running() {
            pixelperch::set_enabled(true, cx);
        }
        cx.on_app_quit(|cx| {
            pixelperch::shutdown(cx);
            async {}
        })
        .detach();
        start_quick_access(&store, cx);
        start_win_key(&store, cx);
        start_return_to_windows(&store, cx);
        start_power(&store, cx);
        start_tray(&store, cx);
        start_keyboard(&store, cx);
        start_controller(&store, window.into(), cx);
        displays::start(&store, window.into(), cx);
        switcher::start(&store, cx);
        smooth::start(&store, cx);
        views::watch_edge(store.clone(), window, cx);
        if windowed && std::env::var("HELIOS_SHELL_OPEN").as_deref() == Ok("stage-editor") {
            store.update(cx, |s, cx| s.set_editing_widgets(true, cx));
        }
        // `HELIOS_SHELL_OPEN=quick-access` opens Quick Access at start, and `code-workspace` its Configure Code
        // workspace page, for screenshots and checks.
        if std::env::var("HELIOS_SHELL_OPEN").is_ok_and(|v| v == "quick-access" || v == "code-workspace") {
            store.update(cx, |store, cx| store.set_palette(true, cx));
        }

        cx.on_action(|_: &Quit, cx| cx.quit());
    });
}
