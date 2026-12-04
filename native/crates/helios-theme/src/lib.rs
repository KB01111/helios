//! `theme.json`: the one design token file the Helios desktop shell (GPUI) and the hub (WinUI 3) both read.
//!
//! Every field has a default, so a file that sets only `color.accent` is complete. Colors are `#RRGGBB` or
//! `#RRGGBBAA` strings. A file that does not parse leaves the previous theme in place and reports why; the shell
//! never paints with half a theme. `sdk/schemas/helios-theme.schema.json` documents the same shape for editors, and
//! `Helios.Library/ShellThemeFile.cs` reads and writes the accent from C#.

use std::fmt;
use std::io::{self, Write};
use std::path::Path;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

/// Bumped only for a change old readers would misread. Readers accept any file at or below their version.
pub const THEME_VERSION: u32 = 1;
/// The file name, inside the Helios data directory.
pub const FILE_NAME: &str = "theme.json";
/// Larger files are refused before parsing; a theme is a few kilobytes.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// The default theme's name: the Blue Space palette both shells paint with.
pub const DEFAULT_NAME: &str = "Blue Space";

#[derive(Debug, thiserror::Error)]
pub enum ThemeError {
    #[error("theme.json could not be read: {0}")]
    Io(#[from] std::io::Error),
    #[error("theme.json is {0} bytes; the limit is {MAX_FILE_BYTES}")]
    TooLarge(u64),
    #[error("theme.json is not valid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("theme.json is version {0}; this Helios reads up to version {THEME_VERSION}")]
    NewerVersion(u32),
}

/// An sRGB color with straight alpha.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(hex: u32) -> Self {
        Self { r: (hex >> 16) as u8, g: (hex >> 8) as u8, b: hex as u8, a: 0xFF }
    }

    pub const fn rgba(hex: u32) -> Self {
        Self { r: (hex >> 24) as u8, g: (hex >> 16) as u8, b: (hex >> 8) as u8, a: hex as u8 }
    }

    /// The same color at `alpha` (0–1) opacity.
    pub fn with_alpha(self, alpha: f32) -> Self {
        Self { a: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8, ..self }
    }

    pub fn alpha(self) -> f32 {
        f32::from(self.a) / 255.0
    }

    /// Packed as `0xRRGGBBAA`, the form GPUI's `rgba()` takes.
    pub const fn to_rgba_u32(self) -> u32 {
        (self.r as u32) << 24 | (self.g as u32) << 16 | (self.b as u32) << 8 | self.a as u32
    }

    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.trim().strip_prefix('#')?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let value = u32::from_str_radix(hex, 16).ok()?;
        match hex.len() {
            6 => Some(Self::rgb(value)),
            8 => Some(Self::rgba(value)),
            _ => None,
        }
    }
}

impl fmt::Debug for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.a == 0xFF {
            write!(f, "#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
        } else {
            write!(f, "#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
        }
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Color::parse(&text).ok_or_else(|| de::Error::custom(format!("{text:?} is not a #RRGGBB or #RRGGBBAA color")))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Theme {
    pub version: u32,
    pub name: String,
    pub font: Fonts,
    pub color: Colors,
    pub metrics: Metrics,
    #[serde(rename = "type")]
    pub type_scale: TypeScale,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            version: THEME_VERSION,
            name: DEFAULT_NAME.into(),
            font: Fonts::default(),
            color: Colors::default(),
            metrics: Metrics::default(),
            type_scale: TypeScale::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Fonts {
    /// Every label and the hero clock (which asks for tabular figures).
    pub ui: String,
    /// The telemetry chip and file paths. `mono_fallback` is used when the first is not installed.
    pub mono: String,
    pub mono_fallback: String,
}

impl Default for Fonts {
    fn default() -> Self {
        Self { ui: "Inter".into(), mono: "JetBrains Mono".into(), mono_fallback: "Cascadia Code".into() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Colors {
    /// Interactive accent: focus rings, the selected workspace pill, primary buttons. Never an idle glow.
    pub accent: Color,
    pub accent_bright: Color,
    /// The focus halo. Used only while something has keyboard focus.
    pub accent_glow: Color,
    /// Layer 1 glass: persistent desktop widgets, the top bar and the dock.
    pub glass_base: Color,
    /// Layer 2 glass: transient popovers, menus, dock previews, the command palette and Control Center.
    pub glass_elevated: Color,
    /// An app tile at rest.
    pub tile_rest: Color,
    /// The 1px specular hairline around glass (cool ice blue at low alpha).
    pub hairline: Color,
    /// The hairline of a hovered widget or control: the same ice blue, brighter.
    pub hairline_hover: Color,
    pub divider: Color,
    /// The 1px top-edge highlight that lifts glass off the wallpaper.
    pub catchlight: Color,
    /// The drop shadow under Layer 2 surfaces.
    pub shadow: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_body: Color,
    pub text_date: Color,
    pub eyebrow: Color,
    /// Live telemetry and healthy state (cyan).
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    pub button_from: Color,
    pub button_to: Color,
    pub sleep: Color,
    /// Deep space: the wallpaper's upper sky and the canvas behind everything.
    pub wallpaper_top: Color,
    /// The wallpaper's lower sky (the darkest point, kept above the HDR black floor).
    pub wallpaper_bottom: Color,
    /// The one restrained nebula luminance falloff along the upper horizon.
    pub nebula: Color,
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            accent: Color::rgb(0x3B82F6),
            accent_bright: Color::rgb(0x60A5FA),
            accent_glow: Color::rgb(0x3B82F6).with_alpha(0.28),
            glass_base: Color::rgb(0x0A1224).with_alpha(0.66),
            glass_elevated: Color::rgb(0x0E172B).with_alpha(0.92),
            tile_rest: Color::rgb(0x0F1930).with_alpha(0.42),
            hairline: Color::rgb(0xC8DCFF).with_alpha(0.10),
            hairline_hover: Color::rgb(0xC8DCFF).with_alpha(0.22),
            divider: Color::rgb(0xC8DCFF).with_alpha(0.08),
            catchlight: Color::rgb(0xDCE8FF).with_alpha(0.10),
            shadow: Color::rgb(0x01030A).with_alpha(0.55),
            text_primary: Color::rgb(0xF1F5F9),
            text_secondary: Color::rgb(0x94A3B8),
            text_body: Color::rgb(0xCBD5E1),
            text_date: Color::rgb(0xE2E8F0),
            eyebrow: Color::rgb(0x94A3B8),
            good: Color::rgb(0x22D3EE),
            warn: Color::rgb(0xF59E0B),
            bad: Color::rgb(0xEF4444),
            button_from: Color::rgb(0x2563EB),
            button_to: Color::rgb(0x3B82F6),
            sleep: Color::rgb(0x6366F1),
            wallpaper_top: Color::rgb(0x070D1C),
            wallpaper_bottom: Color::rgb(0x03050C),
            nebula: Color::rgb(0x2B4C9B).with_alpha(0.22),
        }
    }
}

/// Logical pixels (GPUI scales them by the monitor's DPI).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Metrics {
    /// Desktop widgets (12–14 px).
    pub card_radius: f32,
    pub card_padding: f32,
    pub card_gap: f32,
    /// Buttons, chips, menu rows and other controls.
    pub control_radius: f32,
    /// The floating dock and Layer 2 popovers.
    pub popover_radius: f32,
    /// One cell of the desktop widget grid: a small (1×1) widget is one cell square.
    pub widget_cell: f32,
    pub top_bar_height: f32,
    pub dock_height: f32,
    pub dock_bottom_margin: f32,
    pub margin_x: f32,
    /// Space between the top bar and the desktop below it.
    pub margin_top: f32,
    /// Space kept free above the dock, on top of the dock itself.
    pub dock_clearance: f32,
    pub rail_min_width: f32,
    pub rail_max_width: f32,
    pub tile_width: f32,
    pub tile_height: f32,
    pub tile_radius: f32,
    pub icon_plate: f32,
    pub icon_plate_radius: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            card_radius: 14.0,
            card_padding: 14.0,
            card_gap: 12.0,
            control_radius: 8.0,
            popover_radius: 16.0,
            widget_cell: 164.0,
            top_bar_height: 32.0,
            dock_height: 56.0,
            dock_bottom_margin: 12.0,
            margin_x: 20.0,
            margin_top: 16.0,
            dock_clearance: 16.0,
            rail_min_width: 340.0,
            rail_max_width: 528.0,
            tile_width: 92.0,
            tile_height: 100.0,
            tile_radius: 12.0,
            icon_plate: 44.0,
            icon_plate_radius: 10.0,
        }
    }
}

impl Metrics {
    /// Bottom padding for anything that must stay clear of the dock: the dock, its margin and the clearance.
    pub fn dock_reserve(&self) -> f32 {
        self.dock_height + self.dock_bottom_margin + self.dock_clearance
    }

    /// The widget canvas's width for a window `width` logical pixels wide: about a third of it, within the range.
    pub fn rail_width(&self, width: f32) -> f32 {
        (width * 0.30).clamp(self.rail_min_width, self.rail_max_width.max(self.rail_min_width))
    }

    /// How many widget columns fit in `width` logical pixels (at least two, so a medium widget always fits).
    pub fn widget_columns(&self, width: f32) -> u8 {
        let columns = ((width + self.card_gap) / (self.widget_cell + self.card_gap)).floor();
        columns.clamp(2.0, 8.0) as u8
    }
}

/// Desktop-native type scale: 11–14 px for chrome, larger only for the clock widget's figures.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct TypeScale {
    /// The clock widget's figures (JetBrains Mono, tabular).
    pub clock: f32,
    /// Letter spacing in em; negative tightens.
    pub clock_tracking: f32,
    pub date: f32,
    pub eyebrow: f32,
    pub eyebrow_tracking: f32,
    pub card_title: f32,
    pub headline: f32,
    pub body: f32,
    pub tile_label: f32,
    pub label: f32,
}

impl Default for TypeScale {
    fn default() -> Self {
        Self {
            clock: 34.0,
            clock_tracking: -0.02,
            date: 12.0,
            eyebrow: 11.0,
            eyebrow_tracking: 0.08,
            card_title: 12.0,
            headline: 15.0,
            body: 13.0,
            tile_label: 12.0,
            label: 12.0,
        }
    }
}

impl Theme {
    pub fn from_json(text: &str) -> Result<Self, ThemeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ThemeDocument {
            #[serde(rename = "$schema", default, deserialize_with = "read_schema_metadata")]
            _schema: (),
            #[serde(flatten)]
            theme: Theme,
        }
        fn read_schema_metadata<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
            String::deserialize(deserializer).map(drop)
        }
        let ThemeDocument { theme, .. } = serde_json::from_str(text)?;
        if theme.version > THEME_VERSION {
            return Err(ThemeError::NewerVersion(theme.version));
        }
        Ok(theme.sanitized())
    }

    pub fn load(path: &Path) -> Result<Self, ThemeError> {
        let length = std::fs::metadata(path)?.len();
        if length > MAX_FILE_BYTES {
            return Err(ThemeError::TooLarge(length));
        }
        Self::from_json(&std::fs::read_to_string(path)?)
    }

    /// Writes the default theme when no file exists yet, so there is something to edit. An existing file is left
    /// alone, even an invalid one: the user may be in the middle of editing it.
    pub fn ensure_file(path: &Path) -> Result<bool, ThemeError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut file = match std::fs::File::create_new(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        file.write_all(Theme::default().to_json().as_bytes())?;
        Ok(true)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("a theme always serializes")
    }

    /// Clamps sizes into ranges that keep the layout intact, so a typo cannot collapse a card or hide the dock.
    fn sanitized(mut self) -> Self {
        let d = Metrics::default();
        let m = &mut self.metrics;
        let fix = |value: &mut f32, fallback: f32, min: f32, max: f32| {
            *value = if value.is_finite() { value.clamp(min, max) } else { fallback };
        };
        fix(&mut m.card_radius, d.card_radius, 0.0, 48.0);
        fix(&mut m.control_radius, d.control_radius, 0.0, 24.0);
        fix(&mut m.popover_radius, d.popover_radius, 0.0, 32.0);
        fix(&mut m.widget_cell, d.widget_cell, 96.0, 320.0);
        fix(&mut m.card_padding, d.card_padding, 8.0, 40.0);
        fix(&mut m.card_gap, d.card_gap, 4.0, 40.0);
        fix(&mut m.top_bar_height, d.top_bar_height, 28.0, 72.0);
        fix(&mut m.dock_height, d.dock_height, 44.0, 96.0);
        fix(&mut m.dock_bottom_margin, d.dock_bottom_margin, 0.0, 64.0);
        fix(&mut m.margin_x, d.margin_x, 0.0, 96.0);
        fix(&mut m.margin_top, d.margin_top, 0.0, 96.0);
        fix(&mut m.dock_clearance, d.dock_clearance, 0.0, 96.0);
        fix(&mut m.rail_min_width, d.rail_min_width, 280.0, 560.0);
        fix(&mut m.rail_max_width, d.rail_max_width, 280.0, 640.0);
        fix(&mut m.tile_width, d.tile_width, 72.0, 180.0);
        fix(&mut m.tile_height, d.tile_height, 72.0, 200.0);
        fix(&mut m.tile_radius, d.tile_radius, 0.0, 40.0);
        fix(&mut m.icon_plate, d.icon_plate, 24.0, 96.0);
        fix(&mut m.icon_plate_radius, d.icon_plate_radius, 0.0, 48.0);
        let t = &mut self.type_scale;
        let dt = TypeScale::default();
        fix(&mut t.clock, dt.clock, 20.0, 160.0);
        fix(&mut t.clock_tracking, dt.clock_tracking, -0.1, 0.1);
        fix(&mut t.date, dt.date, 10.0, 48.0);
        fix(&mut t.eyebrow, dt.eyebrow, 8.0, 20.0);
        fix(&mut t.eyebrow_tracking, dt.eyebrow_tracking, 0.0, 0.4);
        fix(&mut t.card_title, dt.card_title, 8.0, 20.0);
        fix(&mut t.headline, dt.headline, 12.0, 40.0);
        fix(&mut t.body, dt.body, 10.0, 24.0);
        fix(&mut t.tile_label, dt.tile_label, 9.0, 20.0);
        fix(&mut t.label, dt.label, 9.0, 24.0);
        for text in [&mut self.font.ui, &mut self.font.mono, &mut self.font.mono_fallback, &mut self.name] {
            let mut end = text.len().min(64);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        self
    }
}

/// Frame-time classes for the telemetry pill, against the frame budget of the display's refresh rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameHealth {
    /// Inside the 240 Hz budget (4.16 ms).
    Good,
    /// Over 240 Hz but inside 120 Hz (8 ms).
    Fair,
    Slow,
}

impl FrameHealth {
    pub const BUDGET_240HZ_MS: f32 = 1000.0 / 240.0;
    pub const BUDGET_120HZ_MS: f32 = 8.0;

    pub fn classify(frame_ms: f32) -> Self {
        if frame_ms < Self::BUDGET_240HZ_MS {
            Self::Good
        } else if frame_ms <= Self::BUDGET_120HZ_MS {
            Self::Fair
        } else {
            Self::Slow
        }
    }

    pub fn color(self, colors: &Colors) -> Color {
        match self {
            Self::Good => colors.good,
            Self::Fair => colors.warn,
            Self::Slow => colors.bad,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colors_with_and_without_alpha() {
        assert_eq!(Color::parse("#3B82F6"), Some(Color { r: 0x3B, g: 0x82, b: 0xF6, a: 0xFF }));
        assert_eq!(Color::parse("#090f1eb8"), Some(Color { r: 0x09, g: 0x0F, b: 0x1E, a: 0xB8 }));
        assert_eq!(Color::parse("3B82F6"), None);
        assert_eq!(Color::parse("#3B82F"), None);
        assert_eq!(Color::parse("#+B82F6"), None);
        assert_eq!(Color::rgb(0x3B82F6).to_string(), "#3B82F6");
        assert_eq!(Color::rgb(0xFFFFFF).with_alpha(0.09).to_string(), "#FFFFFF17");
        assert_eq!(Color::rgb(0x3B82F6).to_rgba_u32(), 0x3B82F6FF);
    }

    #[test]
    fn the_default_theme_carries_the_blue_space_tokens() {
        let theme = Theme::default();
        assert_eq!(theme.name, "Blue Space");
        assert_eq!(theme.color.glass_base, Color::rgba(0x0A1224A8)); // 66 %
        assert_eq!(theme.color.glass_elevated, Color::rgba(0x0E172BEB)); // 92 %
        assert_eq!(theme.color.hairline, Color::rgba(0xC8DCFF1A));
        assert_eq!(theme.color.catchlight, Color::rgba(0xDCE8FF1A));
        assert_eq!(theme.color.accent_glow, Color::rgba(0x3B82F647));
        assert_eq!(theme.metrics.dock_reserve(), 56.0 + 12.0 + 16.0);
        assert_eq!(theme.type_scale.clock, 34.0);
    }

    #[test]
    fn layer_two_glass_is_denser_than_layer_one() {
        let c = Colors::default();
        assert!(c.glass_elevated.alpha() > c.glass_base.alpha());
        assert!(c.hairline_hover.alpha() > c.hairline.alpha());
        // The hover hairline is the same ice blue, only brighter.
        assert_eq!(
            (c.hairline.r, c.hairline.g, c.hairline.b),
            (c.hairline_hover.r, c.hairline_hover.g, c.hairline_hover.b)
        );
    }

    #[test]
    fn desktop_chrome_uses_native_density() {
        let theme = Theme::default();
        let (m, t) = (&theme.metrics, &theme.type_scale);
        assert!((28.0..=32.0).contains(&m.top_bar_height));
        assert_eq!(m.control_radius, 8.0);
        assert!((12.0..=14.0).contains(&m.card_radius));
        assert_eq!(m.popover_radius, 16.0);
        for size in [t.date, t.eyebrow, t.card_title, t.headline, t.body, t.tile_label, t.label] {
            assert!((11.0..=15.0).contains(&size), "{size} is outside the desktop type range");
        }
    }

    /// `sdk/schemas/helios-theme.schema.json` documents every token with its default; the C# side checks its copy
    /// of the tokens against the same file. Every token here has a documented default, and every default matches.
    #[test]
    fn the_schema_documents_every_token_and_its_default() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../sdk/schemas/helios-theme.schema.json");
        let schema: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let theme: serde_json::Value = serde_json::from_str(&Theme::default().to_json()).unwrap();
        assert_eq!(schema["properties"]["name"]["default"], theme["name"]);
        for group in ["font", "color", "metrics", "type"] {
            let documented = schema["properties"][group]["properties"].as_object().unwrap();
            let actual = theme[group].as_object().unwrap();
            let mut documented_keys: Vec<_> = documented.keys().collect();
            let mut actual_keys: Vec<_> = actual.keys().collect();
            documented_keys.sort();
            actual_keys.sort();
            assert_eq!(documented_keys, actual_keys, "{group}: schema and Theme disagree on the token names");
            for (key, value) in actual {
                let default = &documented[key]["default"];
                match (value.as_f64(), default.as_f64()) {
                    (Some(a), Some(b)) => assert!((a - b).abs() < 1e-4, "{group}.{key}: {a} vs schema {b}"),
                    _ => assert_eq!(value, default, "{group}.{key}"),
                }
            }
        }
    }

    #[test]
    fn a_partial_file_fills_in_the_rest() {
        let theme = Theme::from_json(r##"{ "color": { "accent": "#22C55E" } }"##).unwrap();
        assert_eq!(theme.color.accent, Color::rgb(0x22C55E));
        assert_eq!(theme.color.accent_bright, Colors::default().accent_bright);
        assert_eq!(theme.metrics, Metrics::default());
    }

    #[test]
    fn round_trips_through_json() {
        let theme = Theme::default();
        assert_eq!(Theme::from_json(&theme.to_json()).unwrap(), theme);
        let json: serde_json::Value = serde_json::from_str(&theme.to_json()).unwrap();
        // The C# side reads and writes exactly these paths.
        assert_eq!(json["color"]["accent"], "#3B82F6");
        assert_eq!(json["color"]["accentBright"], "#60A5FA");
        assert_eq!(json["type"]["clock"], 34.0);
        assert_eq!(json["metrics"]["dockHeight"], 56.0);
        assert_eq!(json["metrics"]["controlRadius"], 8.0);
    }

    #[test]
    fn rejects_bad_files_instead_of_painting_half_a_theme() {
        assert!(matches!(Theme::from_json(r#"{ "color": { "accent": "blue" } }"#), Err(ThemeError::Json(_))));
        assert!(matches!(Theme::from_json(r#"{ "colour": {} }"#), Err(ThemeError::Json(_))));
        assert!(matches!(Theme::from_json(r#"{ "version": 2 }"#), Err(ThemeError::NewerVersion(2))));
    }

    #[test]
    fn clamps_sizes_that_would_break_the_layout() {
        let theme =
            Theme::from_json(r#"{ "metrics": { "dockHeight": 2, "cardGap": 900 }, "type": { "clock": -4 } }"#).unwrap();
        assert_eq!(theme.metrics.dock_height, 44.0);
        assert_eq!(theme.metrics.card_gap, 40.0);
        assert_eq!(theme.type_scale.clock, 20.0);
    }

    #[test]
    fn the_rail_stays_within_its_range() {
        let m = Metrics::default();
        assert_eq!(m.rail_width(1000.0), 340.0);
        assert_eq!(m.rail_width(1280.0), 384.0);
        assert_eq!(m.rail_width(3840.0), 528.0);
    }

    #[test]
    fn widget_columns_fit_the_canvas() {
        let m = Metrics::default();
        // Three 164 px cells and two 12 px gaps make 516 px.
        assert_eq!(m.widget_columns(516.0), 3);
        assert_eq!(m.widget_columns(515.0), 2);
        assert_eq!(m.widget_columns(100.0), 2);
        assert_eq!(m.widget_columns(10_000.0), 8);
    }

    #[test]
    fn classifies_frame_times_against_the_240_hz_budget() {
        assert_eq!(FrameHealth::classify(3.9), FrameHealth::Good);
        assert_eq!(FrameHealth::classify(4.2), FrameHealth::Fair);
        assert_eq!(FrameHealth::classify(8.0), FrameHealth::Fair);
        assert_eq!(FrameHealth::classify(8.1), FrameHealth::Slow);
    }

    #[test]
    fn accepts_only_string_schema_metadata() {
        assert_eq!(Theme::from_json(r#"{ "$schema": "./helios-theme.schema.json" }"#).unwrap(), Theme::default());
        assert!(Theme::from_json(r#"{ "$schema": null }"#).is_err());
        assert!(Theme::from_json(r#"{ "$schema": "./theme.json", "colour": {} }"#).is_err());
    }

    #[test]
    fn bounds_theme_labels_without_splitting_utf8() {
        let ascii = "a".repeat(70);
        let prefix = "x".repeat(63);
        let multibyte = format!("{prefix}é");
        let json = serde_json::json!({
            "name": multibyte, "font": { "ui": multibyte, "mono": ascii, "monoFallback": multibyte }
        });
        let theme = Theme::from_json(&json.to_string()).unwrap();
        assert_eq!(theme.name, prefix);
        assert_eq!(theme.font.ui, prefix);
        assert_eq!(theme.font.mono, ascii[..64]);
        assert_eq!(theme.font.mono_fallback, prefix);
    }

    #[test]
    fn ensure_file_writes_the_default_once() {
        let dir = std::env::temp_dir().join(format!("helios-theme-test-{}", std::process::id()));
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(Theme::ensure_file(&path).unwrap());
        std::fs::write(&path, "{ not json").unwrap();
        assert!(!Theme::ensure_file(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
