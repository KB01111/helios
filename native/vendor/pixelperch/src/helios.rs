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

/// Whether `hwnd` is one of the Helios desktop's windows.
pub fn is_shell_window(hwnd: HWND) -> bool {
    let Some(shell) = shell_pid() else { return false };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid == shell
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
    fn a_solid_theme_keeps_its_own_fill() {
        let cfg = crate::config::parse("theme = \"graphite\"\n").unwrap();
        let v: serde_json::Value = serde_json::from_str(&look_json(cfg.active_theme(), &cfg)).unwrap();
        assert_eq!((v["glass"].as_bool(), v["fill"].as_str()), (Some(false), Some("#2B2B2EFF")));
    }
}
