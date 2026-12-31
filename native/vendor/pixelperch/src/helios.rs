//! The copy Helios ships as its top bar's island (`--features helios`, which
//! builds on the Store's variant). Helios starts it, stops it and tells it
//! where its files go; this file is everything that differs for that.
//!
//! - **Files**: `PIXELPERCH_DATA_DIR`, set by Helios, when there is one.
//! - **The desktop**: Helios draws the desktop in a window that fills the
//!   screen. Windows of the process `HELIOS_SHELL_PID` count as the desktop,
//!   so the island doesn't take that window for a game and hide.
//! - **The look**: `helios-look.json` in the data folder says which colours
//!   and shapes the island has now, so Helios draws the rest of its bar and
//!   its dock to match. Written whole (a new file, then renamed), and only
//!   when it changed.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

use crate::config::{BarShape, Config, Rgba, Shape, Theme};
use crate::log;

pub const HELIOS: bool = cfg!(feature = "helios");

/// Applied in memory on startup and reload. A pre-Smooth profile cannot
/// re-enable a second dock, clipboard watcher, idle clock or unrelated popup.
pub fn indicators(cfg: &mut Config) {
    if !HELIOS { return; }
    use crate::config::{Dodge, FollowMode, Idle, Shape};
    cfg.island.shape = Shape::Floating;
    cfg.island.idle = Idle::Hidden;
    cfg.island.dodge = Dodge::Off;
    cfg.general.follow = FollowMode::Primary;
    cfg.general.updates = false;
    cfg.general.start_with_windows = false;
    cfg.taskbar.enabled = false;
    cfg.preview.enabled = false;
    cfg.popups.mic = false;
    cfg.popups.caps_lock = false;
    cfg.popups.bluetooth = false;
    cfg.popups.bluetooth_gone = false;
    cfg.popups.wifi = false;
}

/// The file Helios reads; `LOOK_VERSION` changes only when a field changes
/// its meaning.
pub const LOOK_FILE: &str = "helios-look.json";
pub const LOOK_VERSION: u32 = 1;

/// The folder Helios chose, created if missing.
pub fn data_dir() -> Option<PathBuf> {
    if !HELIOS {
        return None;
    }
    let dir = PathBuf::from(std::env::var_os("PIXELPERCH_DATA_DIR").filter(|v| !v.is_empty())?);
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The Helios shell's process, when Helios started this one.
fn shell_pid() -> Option<u32> {
    static PID: OnceLock<Option<u32>> = OnceLock::new();
    *PID.get_or_init(|| if HELIOS { std::env::var("HELIOS_SHELL_PID").ok()?.trim().parse().ok().filter(|p| *p != 0) } else { None })
}

/// Native dock presentation is deliberately distinct from standalone taskbar
/// replacement and from the normal Helios island. Require a supervised launch.
fn dock_opt_in(helios: bool, flag: Option<&str>, shell: Option<u32>, has_dir: bool) -> bool {
    helios && flag == Some("1") && shell.is_some_and(|p| p != 0) && has_dir
}

pub fn native_dock() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| dock_opt_in(HELIOS, std::env::var("HELIOS_NATIVE_DOCK").ok().as_deref(), shell_pid(), data_dir().is_some()))
}

const DOCK_READY: &str = "helios-dock-ready.json";

fn dock_ready_json(pid: u32, hwnd: isize) -> String {
    serde_json::json!({"version": 1, "pid": pid, "hwnd": hwnd}).to_string()
}

/// Publish only after the actual compositor has drawn a dock window.
pub fn publish_dock_ready(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::IsWindow;
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if !native_dock() || pid != std::process::id() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        return false;
    }
    let Some(dir) = data_dir() else { return false };
    let tmp = dir.join(format!("{DOCK_READY}.{pid}.tmp"));
    let path = dir.join(DOCK_READY);
    let ok = std::fs::write(&tmp, dock_ready_json(pid, hwnd.0 as isize))
        .and_then(|_| std::fs::rename(&tmp, path)).is_ok();
    if !ok {
        let _ = std::fs::remove_file(tmp);
    }
    ok
}

/// Only remove our own marker (a newer supervised instance may have replaced it).
pub fn clear_dock_ready() {
    if !native_dock() { return; }
    let Some(dir) = data_dir() else { return };
    let path = dir.join(DOCK_READY);
    if std::fs::read_to_string(&path).ok()
        .and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok())
        .is_some_and(|v| v["pid"].as_u64() == Some(u64::from(std::process::id())))
    {
        let _ = std::fs::remove_file(path);
    }
}

/// Whether `hwnd` is one of the Helios desktop's windows.
pub fn is_shell_window(hwnd: HWND) -> bool {
    let Some(shell) = shell_pid() else { return false };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid == shell
}

/// The chords Helios owns, from `HELIOS_RESERVED_KEYS`: `modifiers:key` pairs in hex (the numbers `RegisterHotKey`
/// takes), comma separated, e.g. `1:20` for Alt+Space. Helios sets it when it starts the island, from its own
/// settings, so it holds after a restart as well. Pairs that do not parse are left out.
pub fn parse_reserved(text: &str) -> Vec<(u32, u16)> {
    text.split(',')
        .filter_map(|pair| {
            let (mods, vk) = pair.trim().split_once(':')?;
            Some((u32::from_str_radix(mods, 16).ok()?, u16::from_str_radix(vk, 16).ok()?))
        })
        .collect()
}

fn reserved() -> &'static [(u32, u16)] {
    static KEYS: OnceLock<Vec<(u32, u16)>> = OnceLock::new();
    KEYS.get_or_init(|| if HELIOS { std::env::var("HELIOS_RESERVED_KEYS").map(|v| parse_reserved(&v)).unwrap_or_default() } else { Vec::new() })
}

/// Whether Helios owns `key`. The user's `config.toml` is not touched: the key is only not registered.
pub fn owns(key: crate::window::hotkeys::Hotkey) -> bool {
    is_reserved(reserved(), key)
}

fn is_reserved(list: &[(u32, u16)], key: crate::window::hotkeys::Hotkey) -> bool {
    key.chord().is_some_and(|chord| list.contains(&chord))
}

fn hex(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}{:02X}", c.0, c.1, c.2, c.3)
}

/// What Helios needs to draw like the island: `theme` is the island's theme
/// as it is on screen now (with the music's colour while that tints it).
pub fn look_json(theme: &Theme, cfg: &Config) -> String {
    let glass = theme.backdrop == crate::config::Backdrop::Glass;
    let island = &cfg.island;
    let dock = &cfg.taskbar;
    let value = serde_json::json!({
        "version": LOOK_VERSION,
        "theme": cfg.theme,
        "glass": glass,
        // Helios can't blur what is behind it: the tint the island itself
        // uses where it can't blur either.
        "fill": hex(crate::render::glass_tint(theme.tint, !glass)),
        "text": hex(theme.text),
        "subtext": hex(theme.subtext),
        "accent": hex(theme.accent),
        "island": {
            "shape": match island.shape { Shape::Floating => "floating", Shape::Hanging => "hanging" },
            "width": island.collapsed_w,
            "height": island.collapsed_h,
            "radius": island.radius_collapsed,
            "top": island.top_offset,
        },
        "dock": {
            "shape": match dock.shape { BarShape::Notch => "notch", BarShape::Island => "island" },
            "gap": dock.gap_dip(),
            "zoom": dock.zoom,
        },
    });
    serde_json::to_string_pretty(&value).unwrap_or_default()
}

/// Writes `helios-look.json` when it says something new.
pub fn publish(theme: &Theme, cfg: &Config) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    if !HELIOS {
        return;
    }
    let text = look_json(theme, cfg);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last == text {
        return;
    }
    let dir = crate::config::data_dir();
    let (tmp, path) = (dir.join(format!("{LOOK_FILE}.tmp")), dir.join(LOOK_FILE));
    match std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &path)) {
        Ok(()) => *last = text,
        Err(e) => log::debug(&format!("helios look not written: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "helios")]
    #[test]
    fn indicators_override_legacy_sources_without_overriding_notification_privacy() {
        let mut cfg = Config::default();
        cfg.notifications.enabled = false;
        cfg.taskbar.enabled = true;
        cfg.preview.enabled = true;
        indicators(&mut cfg);
        assert!(!cfg.taskbar.enabled && !cfg.preview.enabled);
        assert!(!cfg.notifications.enabled);
        assert!(cfg.popups.volume && cfg.popups.brightness && cfg.popups.notifications);
        assert!(!cfg.popups.mic && !cfg.popups.bluetooth && !cfg.popups.caps_lock && !cfg.popups.wifi);
        assert_eq!(cfg.island.idle, crate::config::Idle::Hidden);
    }

    #[test]
    fn native_dock_requires_explicit_supervised_opt_in() {
        assert!(dock_opt_in(true, Some("1"), Some(42), true));
        assert!(!dock_opt_in(false, Some("1"), Some(42), true));
        assert!(!dock_opt_in(true, Some("true"), Some(42), true));
        assert!(!dock_opt_in(true, Some("1"), None, true));
        assert!(!dock_opt_in(true, Some("1"), Some(42), false));
        assert_eq!(serde_json::from_str::<serde_json::Value>(&dock_ready_json(42, 123)).unwrap(), serde_json::json!({"version":1,"pid":42,"hwnd":123}));
    }

    #[test]
    fn the_look_says_colours_as_hex_and_the_shapes_by_name() {
        let cfg = crate::config::parse("theme = \"ocean\"\n[island]\nshape = \"floating\"\n[taskbar]\nshape = \"island\"\n").unwrap();
        let v: serde_json::Value = serde_json::from_str(&look_json(cfg.active_theme(), &cfg)).unwrap();
        assert_eq!(v["version"], LOOK_VERSION);
        assert_eq!(v["theme"], "ocean");
        assert_eq!(v["fill"], "#0B253BB8");
        assert_eq!(v["accent"], "#66CCFFFF");
        assert_eq!(v["island"]["shape"], "floating");
        assert_eq!(v["island"]["height"], 34.0);
        assert_eq!(v["dock"]["shape"], "island");
    }

    #[test]
    fn the_search_key_leaves_helios_its_alt_space() {
        let cfg = crate::config::parse("").unwrap();
        assert_eq!(cfg.search.key == crate::window::hotkeys::Hotkey::parse("off").unwrap(), HELIOS);
    }

    #[test]
    fn reserved_keys_are_read_as_helios_writes_them() {
        use crate::window::hotkeys::Hotkey;
        let reserved = parse_reserved("1:20, 2:20,F:5A,nonsense,1:,:20");
        assert_eq!(reserved, [(1, 0x20), (2, 0x20), (0xF, 0x5A)]);
        // The chord of a key is what Windows is asked for: Alt+Space is `1:20`, Ctrl+Space `2:20`.
        assert_eq!(Hotkey::parse("alt+space").unwrap().chord(), Some((1, 0x20)));
        assert_eq!(Hotkey::parse("ctrl+space").unwrap().chord(), Some((2, 0x20)));
        assert_eq!(Hotkey::parse("off").unwrap().chord(), None);
    }

    #[test]
    fn a_saved_config_cannot_take_a_key_helios_owns() {
        // An older config.toml, or one a user edited: its search key is Alt+Space, which Helios owns.
        let cfg = crate::config::parse("[search]\nkey = \"alt+space\"\n[screenshots]\nkey = \"ctrl+printscreen\"\n").unwrap();
        let reserved = parse_reserved("1:20,2:20");
        assert!(is_reserved(&reserved, cfg.search.key));
        // Its other keys, and keys Helios does not list, are the user's.
        assert!(!is_reserved(&reserved, cfg.screenshots.key));
        assert!(!is_reserved(&reserved, crate::window::hotkeys::Hotkey::parse("ctrl+shift+x").unwrap()));
        assert!(!is_reserved(&reserved, crate::window::hotkeys::Hotkey::default()));
        // Nothing is listed (standalone): nothing is owned.
        assert!(!is_reserved(&[], cfg.search.key));
    }

    #[test]
    fn the_helios_hooks_are_still_in_the_files_an_upstream_copy_overwrites() {
        // HELIOS.md lists these; copying a newer upstream tree over this one loses them silently otherwise.
        let app = include_str!("app.rs");
        assert!(app.contains("crate::helios::owns("), "app.rs: Helios's keys are not left alone");
        assert!(app.matches("crate::helios::publish(").count() >= 2, "app.rs: the look is not published at start");
        assert!(include_str!("config/mod.rs").contains("crate::helios::HELIOS"), "config: the Search key default");
        assert!(include_str!("window/foreground.rs").contains("is_shell_window"), "foreground.rs: the desktop window");
        assert!(include_str!("main.rs").contains("Helios.PixelPerch.SingleInstance"), "main.rs: the instance name");
        assert!(include_str!("store.rs").contains("crate::helios::data_dir()"), "store.rs: the data folder");
    }

    #[test]
    fn standalone_and_unset_leave_every_key_alone() {
        use crate::window::hotkeys::Hotkey;
        // No `HELIOS_RESERVED_KEYS` here, and without the feature there never is one.
        assert!(!owns(Hotkey::parse("alt+space").unwrap()));
        assert!(!owns(Hotkey::default()));
    }

    #[test]
    fn a_solid_theme_keeps_its_own_fill() {
        let cfg = crate::config::parse("theme = \"graphite\"\n").unwrap();
        let v: serde_json::Value = serde_json::from_str(&look_json(cfg.active_theme(), &cfg)).unwrap();
        assert_eq!((v["glass"].as_bool(), v["fill"].as_str()), (Some(false), Some("#2B2B2EFF")));
    }
}
