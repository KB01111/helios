//! Interface icons: Lucide (ISC license, `assets/icons/LICENSE.txt`) plus the Helios mark (`helios.svg`, our own),
//! compiled in and served to GPUI as assets.
//! They are single-color strokes drawn at 1.75 px, tinted with the theme's text colors, so every icon in the
//! shell has the same weight and none depends on an installed icon font.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        const FILES: &[(&str, &[u8])] = &[$((concat!("icons/", $name, ".svg"), include_bytes!(concat!("../assets/icons/", $name, ".svg")))),*];
    };
}

icons!(
    "wifi",
    "play",
    "pause",
    "skip-forward",
    "skip-back",
    "volume-2",
    "house",
    "power",
    "settings-2",
    "folder",
    "folder-open",
    "moon",
    "layout-grid",
    "code-xml",
    "search",
    "bell",
    "zap",
    "music",
    "plus",
    "chevron-right",
    "chevron-up",
    "mic",
    "mic-off",
    "check",
    "layout-panel-left",
    "headphones",
    "audio-lines",
    "keyboard",
    "file",
    "calculator",
    "bell-off",
    "trash-2",
    "lock-keyhole",
    "wifi-high",
    "wifi-low",
    "wifi-off",
    "square-terminal",
    "lock",
    "monitor-off",
    "x",
    "activity",
    "helios",
    "git-branch",
    "maximize-2",
    "minimize-2",
    "bluetooth",
    "battery",
    "battery-charging",
    "sun",
    "volume-x",
    "gauge",
    "sliders-horizontal",
    "monitor",
    "palette",
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES.iter().find(|(name, _)| *name == path).map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(FILES.iter().filter(|(name, _)| name.starts_with(path)).map(|(name, _)| (*name).into()).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_the_shell_names_is_bundled() {
        use crate::theme::glyph::*;
        for path in [
            WIFI,
            VOLUME,
            HOME,
            POWER,
            SETTINGS,
            FOLDER,
            MOON,
            ALL_APPS,
            CODE,
            SEARCH,
            BELL,
            BOLT,
            MUSIC,
            ADD,
            CHEVRON,
            TERMINAL,
            EXPLORER,
            BLUETOOTH,
            BATTERY,
            BATTERY_CHARGING,
            BRIGHTNESS,
            MUTED,
            GAUGE,
            CONTROLS,
            MONITOR,
            PALETTE,
            LOCK,
            DISPLAY,
            CLOSE,
            PULSE,
            LOGO,
            BRANCH,
            FULL_SCREEN,
            WINDOWED,
            TRAY,
            MIC,
            MIC_OFF,
            CHECK,
            TILING,
            HEADPHONES,
            MIXER,
            KEYBOARD,
            FILE,
            CALCULATOR,
            BELL_OFF,
            CLEAR,
            SECURE,
            WIFI_HIGH,
            WIFI_LOW,
            WIFI_OFF,
        ] {
            let svg = Assets.load(path).unwrap().unwrap_or_else(|| panic!("{path} is not bundled"));
            // Lucide files carry their license header; the Helios mark is our own artwork.
            let lucide = svg.starts_with(b"<!-- @license lucide");
            assert!(lucide || path == LOGO, "{path} is neither Lucide nor the Helios mark");
            assert!(svg.windows(4).any(|w| w == b"<svg"), "{path}");
        }
    }
}
