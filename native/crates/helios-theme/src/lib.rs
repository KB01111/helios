//! `theme.json`: the one design token file the Helios desktop shell (GPUI) and the hub (WinUI 3) both read.
//!
//! Every field has a default, so a file that sets only `color.accent` is complete. The defaults come from the preset
//! the file's `name` picks (PixelPerch, Ink or Blue Space), so `{ "name": "Blue Space" }` is the whole Blue Space
//! theme. Colors
//! are `#RRGGBB` or `#RRGGBBAA` strings. A file that does not parse leaves the previous theme in place and reports
//! why; the shell never paints with half a theme. `sdk/schemas/helios-theme.schema.json` documents the same shape for
//! editors, and `Helios.Library/ShellThemeFile.cs` reads and writes the accent and the preset from C#.

use std::fmt;
use std::io::{self, Write};
use std::path::Path;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

/// Bumped only for a change old readers would misread. Readers accept any file at or below their version.
pub const THEME_VERSION: u32 = 1;
/// The file name, inside the Helios data directory.
pub const FILE_NAME: &str = "theme.json";
/// Larger files are refused before parsing; a theme is a few kilobytes.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// The default theme: PixelPerch's see-through liquid glass, white type and its cyan accent, so the desktop, the top
/// bar and PixelPerch's island (native/vendor/pixelperch) read as one surface family.
pub const PIXELPERCH: &str = "PixelPerch";
/// Matte ink surfaces, warm bone type and the Helios blue kept for state (the default before PixelPerch).
pub const INK: &str = "Ink";
/// The original theme: obsidian-navy glass with an ice-blue hairline and a starfield sky.
pub const BLUE_SPACE: &str = "Blue Space";
pub const DEFAULT_NAME: &str = PIXELPERCH;
/// Every preset, in the order a picker lists them.
pub const PRESETS: [&str; 3] = [PIXELPERCH, INK, BLUE_SPACE];
/// The accent Ink and Blue Space start with. An untouched default file still holding it takes PixelPerch's accent.
const OLD_DEFAULT_ACCENT: Color = Color::rgb(0x3B82F6);
/// The color tokens a preset switch keeps: the accent someone picked survives a change of surfaces.
pub const ACCENT_TOKENS: [&str; 3] = ["accent", "accentBright", "accentGlow"];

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
        Self::preset(DEFAULT_NAME).expect("the default is a preset")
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
        Self::pixelperch()
    }
}

impl Fonts {
    /// Ink and Blue Space: Inter for the interface.
    pub fn inter() -> Self {
        Self { ui: "Inter".into(), mono: "JetBrains Mono".into(), mono_fallback: "Cascadia Code".into() }
    }

    /// PixelPerch: the island's own face, Windows 11's Segoe UI Variable (Inter where it is missing).
    pub fn pixelperch() -> Self {
        Self { ui: "Segoe UI Variable Text".into(), ..Self::inter() }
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
    /// Opaque matte surface for large, persistent panels and widgets.
    pub surface_matte: Color,
    /// Light glass for the dock and floating bars.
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
    /// The wallpaper's sparse stars, at their brightest. Fully transparent draws no stars.
    pub star: Color,
}

impl Default for Colors {
    fn default() -> Self {
        Self::pixelperch()
    }
}

impl Colors {
    /// PixelPerch: liquid glass. A graphite tint the picture shows through, a bright specular rim (the catchlight)
    /// and white hairlines, white type, and PixelPerch's cyan for state. The sky behind is a deep graphite with a faint
    /// cyan falloff, so the glass has something to be clear against.
    pub fn pixelperch() -> Self {
        Self {
            accent: Color::rgb(0x2BE4EA),
            accent_bright: Color::rgb(0x6FF3F6),
            accent_glow: Color::rgba(0x2BE4EA47),
            surface_matte: Color::rgb(0x1C1D21),
            glass_base: Color::rgba(0x1C1C1E8C),
            glass_elevated: Color::rgba(0x1C1C1EE6),
            tile_rest: Color::rgba(0x2C2C3080),
            hairline: Color::rgba(0xFFFFFF1F),
            hairline_hover: Color::rgba(0xFFFFFF3D),
            divider: Color::rgba(0xFFFFFF14),
            catchlight: Color::rgba(0xFFFFFF40),
            shadow: Color::rgba(0x00000080),
            text_primary: Color::rgb(0xFFFFFF),
            text_secondary: Color::rgb(0xA1A1A8),
            text_body: Color::rgb(0xE5E5EA),
            text_date: Color::rgb(0xF2F2F7),
            eyebrow: Color::rgb(0xA1A1A8),
            good: Color::rgb(0x22D3EE),
            warn: Color::rgb(0xF59E0B),
            bad: Color::rgb(0xEF4444),
            button_from: Color::rgb(0x0E9FAE),
            button_to: Color::rgb(0x14C4D0),
            sleep: Color::rgb(0x6366F1),
            wallpaper_top: Color::rgb(0x15171C),
            wallpaper_bottom: Color::rgb(0x07080A),
            nebula: Color::rgba(0x2BE4EA14),
            star: Color::rgba(0xFFFFFF00),
        }
    }

    /// Ink: one continuous matte surface on near-black, warm bone type, and nothing tinted that is not state. The
    /// glass is nearly opaque so it reads as material rather than effect; hairlines are bone at a whisper; the sky
    /// is a plain ink gradient with no stars and the faintest warm falloff along the top.
    pub fn ink() -> Self {
        Self {
            accent: Color::rgb(0x3B82F6),
            accent_bright: Color::rgb(0x60A5FA),
            accent_glow: Color::rgba(0x3B82F647),
            surface_matte: Color::rgb(0x191817),
            glass_base: Color::rgba(0x111111DB),
            glass_elevated: Color::rgba(0x161616F5),
            tile_rest: Color::rgba(0x1C1C1C80),
            hairline: Color::rgba(0xEDE6D814),
            hairline_hover: Color::rgba(0xEDE6D82E),
            divider: Color::rgba(0xEDE6D812),
            catchlight: Color::rgba(0xFFFFFF0A),
            shadow: Color::rgba(0x00000099),
            text_primary: Color::rgb(0xEDE6D8),
            text_secondary: Color::rgb(0x8E887D),
            text_body: Color::rgb(0xCEC7BA),
            text_date: Color::rgb(0xDDD6C9),
            eyebrow: Color::rgb(0x8E887D),
            good: Color::rgb(0x22D3EE),
            warn: Color::rgb(0xF59E0B),
            bad: Color::rgb(0xEF4444),
            button_from: Color::rgb(0x2563EB),
            button_to: Color::rgb(0x3B82F6),
            sleep: Color::rgb(0x6366F1),
            wallpaper_top: Color::rgb(0x0C0C0D),
            wallpaper_bottom: Color::rgb(0x060606),
            nebula: Color::rgba(0xEDE6D809),
            star: Color::rgba(0xEDE6D800),
        }
    }

    /// Blue Space: an obsidian-navy canvas, two glass layers with an ice-blue hairline and a dim starfield.
    pub fn blue_space() -> Self {
        Self {
            accent: Color::rgb(0x3B82F6),
            accent_bright: Color::rgb(0x60A5FA),
            accent_glow: Color::rgb(0x3B82F6).with_alpha(0.28),
            surface_matte: Color::rgb(0x141C2A),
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
            star: Color::rgb(0xF1F5F9),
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
    /// The preset called `name` (case and surrounding space ignored), or `None` for any other name.
    pub fn preset(name: &str) -> Option<Self> {
        let name = name.trim();
        let (name, color, font) = if name.eq_ignore_ascii_case(PIXELPERCH) {
            (PIXELPERCH, Colors::pixelperch(), Fonts::pixelperch())
        } else if name.eq_ignore_ascii_case(INK) {
            (INK, Colors::ink(), Fonts::inter())
        } else if name.eq_ignore_ascii_case(BLUE_SPACE) {
            (BLUE_SPACE, Colors::blue_space(), Fonts::inter())
        } else {
            return None;
        };
        Some(Self {
            version: THEME_VERSION,
            name: name.into(),
            font,
            color,
            metrics: Metrics::default(),
            type_scale: TypeScale::default(),
        })
    }

    /// The preset this theme is named after, if any: the one a picker shows as chosen.
    pub fn preset_name(&self) -> Option<&'static str> {
        PRESETS.into_iter().find(|preset| self.name.trim().eq_ignore_ascii_case(preset))
    }

    pub fn from_json(text: &str) -> Result<Self, ThemeError> {
        let mut document: Value = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(text))?;
        if let Value::Object(fields) = &mut document {
            if fields.remove("$schema").is_some_and(|schema| !schema.is_string()) {
                return Err(ThemeError::Json(<serde_json::Error as de::Error>::custom("$schema must be a string")));
            }
            // Every token the file leaves out comes from the preset its name picks (PixelPerch for any other name).
            let base = fields.get("name").and_then(Value::as_str).and_then(Theme::preset).unwrap_or_default();
            let mut merged = serde_json::to_value(&base)?;
            overlay(&mut merged, document);
            document = merged;
        }
        let theme: Theme = serde_json::from_value(document)?;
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

    /// Import under the same lock as Hub accent changes, validating before replacement.
    pub fn import(path: &Path, source: &Path) -> Result<Self, ThemeError> {
        let length = std::fs::metadata(source)?.len();
        if length > MAX_FILE_BYTES {
            return Err(ThemeError::TooLarge(length));
        }
        let text = std::fs::read_to_string(source)?;
        if text.len() as u64 > MAX_FILE_BYTES {
            return Err(ThemeError::TooLarge(text.len() as u64));
        }
        let theme = Self::from_json(&text)?;
        let _lock = lock(path)?;
        write_atomically(path, &text)?;
        Ok(theme)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("a theme always serializes")
    }

    /// Switches theme.json to the preset called `name`: the name changes and every color token except the accent
    /// ([`ACCENT_TOKENS`]) is dropped, so the preset's surfaces show through. Fonts, sizes and the accent stay. A
    /// file that does not parse is refused rather than replaced; a missing one is created. Returns the new theme.
    pub fn write_preset(path: &Path, name: &str) -> Result<Self, ThemeError> {
        let _lock = lock(path)?;
        Theme::write_preset_locked(path, name)
    }

    /// [`Theme::write_preset`] for a caller that already holds the file's [`lock`].
    fn write_preset_locked(path: &Path, name: &str) -> Result<Self, ThemeError> {
        Theme::switch_locked(path, name, true, true)
    }

    /// The switch itself. `keep_accent` false drops the accent tokens too, so the preset's own accent shows;
    /// `keep_fonts` false drops the fonts, so the preset's own faces show.
    fn switch_locked(path: &Path, name: &str, keep_accent: bool, keep_fonts: bool) -> Result<Self, ThemeError> {
        let preset = Theme::preset(name)
            .ok_or_else(|| ThemeError::Json(<serde_json::Error as de::Error>::custom(format!("no preset {name:?}"))))?;
        let mut document = match std::fs::metadata(path) {
            Ok(metadata) if metadata.len() > MAX_FILE_BYTES => return Err(ThemeError::TooLarge(metadata.len())),
            Ok(_) => {
                let raw = std::fs::read_to_string(path)?;
                serde_json::from_str::<Value>(raw.strip_prefix('\u{feff}').unwrap_or(&raw))?
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => serde_json::json!({ "version": THEME_VERSION }),
            Err(error) => return Err(error.into()),
        };
        let Value::Object(fields) = &mut document else {
            return Err(ThemeError::Json(<serde_json::Error as de::Error>::custom("theme.json is not an object")));
        };
        fields.insert("name".into(), Value::String(preset.name.clone()));
        if let Some(Value::Object(color)) = fields.get_mut("color") {
            color.retain(|token, _| keep_accent && ACCENT_TOKENS.contains(&token.as_str()));
        }
        if !keep_fonts {
            fields.remove("font");
        }
        let text = serde_json::to_string_pretty(&document)?;
        // The file the shell and the hub read back is limited, and the switch adds a name and formatting: a result
        // over the limit would be written and then refused on every reload, so the old file stays.
        if text.len() as u64 > MAX_FILE_BYTES {
            return Err(ThemeError::TooLarge(text.len() as u64));
        }
        let theme = Theme::from_json(&text)?;
        write_atomically(path, &text)?;
        Ok(theme)
    }

    /// theme.json files from before PixelPerch became the default hold a full copy of the then-default tokens that
    /// nobody picked: Ink's (what `ensure_file` wrote), or Blue Space's (before Ink). Such a file, with no token changed
    /// but the accent, moves to PixelPerch. An accent someone picked stays; the old default blue gives way to
    /// PixelPerch's cyan. A file that chose a preset by name alone, or that changed any other token, is left alone.
    /// Returns whether it moved.
    pub fn adopt_default(path: &Path) -> Result<bool, ThemeError> {
        match std::fs::metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            _ => {}
        }
        let _lock = lock(path)?;
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.len() > MAX_FILE_BYTES => return Err(ThemeError::TooLarge(metadata.len())),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        let text = std::fs::read_to_string(path)?;
        let Ok(theme) = Theme::from_json(&text) else { return Ok(false) };
        let Some(defaults) = [INK, BLUE_SPACE].into_iter().filter_map(Theme::preset).find(|p| p.name == theme.name)
        else {
            return Ok(false);
        };
        // A partial file is a choice. Tokens added after the old defaults shipped are optional here.
        let written_in_full = serde_json::from_str::<Value>(&text).is_ok_and(|document| {
            let full: Value = serde_json::to_value(&defaults).expect("a theme always serializes");
            ["font", "color", "metrics", "type"].into_iter().all(|group| {
                full[group].as_object().is_some_and(|tokens| {
                    tokens
                        .keys()
                        .filter(|token| !matches!(token.as_str(), "star" | "surfaceMatte"))
                        .all(|token| document[group].get(token).is_some())
                })
            })
        });
        let mut surfaces = theme.color.clone();
        (surfaces.accent, surfaces.accent_bright, surfaces.accent_glow) =
            (defaults.color.accent, defaults.color.accent_bright, defaults.color.accent_glow);
        let untouched = written_in_full
            && surfaces == defaults.color
            && theme.font == defaults.font
            && theme.metrics == defaults.metrics
            && theme.type_scale == defaults.type_scale;
        if !untouched {
            return Ok(false);
        }
        // Untouched fonts were the old preset's: the new one's take over.
        Theme::switch_locked(path, DEFAULT_NAME, theme.color.accent != OLD_DEFAULT_ACCENT, false)?;
        Ok(true)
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

/// Lays `overlay` over `base`: objects merge key by key, anything else replaces.
fn overlay(base: &mut Value, overlay_value: Value) {
    match (base, overlay_value) {
        (Value::Object(base), Value::Object(fields)) => {
            for (key, value) in fields {
                match base.get_mut(&key) {
                    Some(slot) => overlay(slot, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (slot, value) => *slot = value,
    }
}

/// Held while theme.json is read, changed and written back. The shell and the hub (`ShellThemeFile` in
/// Helios.Library) both open `theme.json.lock` beside it for exclusive use, so an accent saved in the hub and a preset
/// switched in the shell at the same moment cannot overwrite each other's change.
struct FileLock {
    _file: std::fs::File,
}

/// How long to wait for the other side to finish its write; each holds the lock for one small read and write.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

fn lock(path: &Path) -> io::Result<FileLock> {
    if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = path.as_os_str().to_os_string();
    name.push(".lock");
    let started = std::time::Instant::now();
    loop {
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 0);
        match options.open(&name) {
            Ok(file) => {
                #[cfg(not(windows))]
                file.lock()?;
                return Ok(FileLock { _file: file });
            }
            // ERROR_SHARING_VIOLATION: the other side holds it.
            Err(error) if error.raw_os_error() == Some(32) && started.elapsed() < LOCK_WAIT => {
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Writes beside the file and renames over it, so the shell's watcher never reads half a theme. The temporary name
/// carries the process id, so the shell and the hub never write into each other's temporary file.
fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, path)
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
    fn the_default_theme_is_pixelperchs_liquid_glass() {
        let theme = Theme::default();
        assert_eq!((theme.name.as_str(), theme.preset_name()), ("PixelPerch", Some(PIXELPERCH)));
        assert_eq!(theme.color, Colors::pixelperch());
        // See-through glass: well under Ink's near-opaque matte, with a bright specular rim and PixelPerch's cyan.
        assert!(theme.color.glass_base.alpha() < 0.6 && theme.color.glass_base.alpha() > 0.45);
        assert!(theme.color.catchlight.alpha() >= 0.25);
        assert_eq!(theme.color.accent, Color::rgb(0x2BE4EA));
        assert_eq!(theme.font.ui, "Segoe UI Variable Text");
        assert_eq!(theme.metrics, Metrics::default());
        assert_eq!(Theme::preset("pixelperch").unwrap(), theme);
    }

    #[test]
    fn ink_is_still_a_preset() {
        let theme = Theme::preset(" ink ").unwrap();
        assert_eq!(theme.name, "Ink");
        assert_eq!(theme.color, Colors::ink());
        assert_eq!(theme.color.glass_base, Color::rgba(0x111111DB));
        assert_eq!(theme.color.text_primary, Color::rgb(0xEDE6D8));
        // No stars: the ink sky is a plain gradient.
        assert_eq!(theme.color.star.a, 0);
        // The Helios blue stays the accent, for state only.
        assert_eq!(theme.color.accent, Color::rgb(0x3B82F6));
        assert_eq!(theme.font, Fonts::inter());
        assert_eq!(theme.metrics.dock_reserve(), 56.0 + 12.0 + 16.0);
        assert_eq!(theme.type_scale.clock, 34.0);
    }

    #[test]
    fn blue_space_is_still_a_preset() {
        let theme = Theme::preset(" blue space ").unwrap();
        assert_eq!(theme.name, "Blue Space");
        assert_eq!(theme.color.glass_base, Color::rgba(0x0A1224A8)); // 66 %
        assert_eq!(theme.color.glass_elevated, Color::rgba(0x0E172BEB)); // 92 %
        assert_eq!(theme.color.hairline, Color::rgba(0xC8DCFF1A));
        assert_eq!(theme.color.catchlight, Color::rgba(0xDCE8FF1A));
        assert_eq!(theme.color.accent_glow, Color::rgba(0x3B82F647));
        assert_eq!(theme.color.star, Color::rgb(0xF1F5F9));
        assert_eq!(theme.metrics, Metrics::default());
        assert_eq!(theme.preset_name(), Some(BLUE_SPACE));
        assert!(Theme::preset("Nebula").is_none());
    }

    #[test]
    fn a_name_picks_the_defaults_and_tokens_still_override_them() {
        let blue = Theme::from_json(r#"{ "name": "Blue Space" }"#).unwrap();
        assert_eq!(blue, Theme::preset(BLUE_SPACE).unwrap());
        let tuned = Theme::from_json(r##"{ "name": "Blue Space", "color": { "accent": "#22C55E" } }"##).unwrap();
        assert_eq!(tuned.color.accent, Color::rgb(0x22C55E));
        assert_eq!(tuned.color.glass_base, Colors::blue_space().glass_base);
        // Any other name keeps the default's tokens, and is kept as written.
        let custom = Theme::from_json(r#"{ "name": "Mine" }"#).unwrap();
        assert_eq!((custom.name.as_str(), custom.color.clone()), ("Mine", Colors::pixelperch()));
        assert_eq!(custom.preset_name(), None);
    }

    #[test]
    fn layer_two_glass_is_denser_than_layer_one() {
        for c in [Colors::pixelperch(), Colors::ink(), Colors::blue_space()] {
            assert!(c.glass_elevated.alpha() > c.glass_base.alpha());
            assert!(c.hairline_hover.alpha() > c.hairline.alpha());
            // The hover hairline is the same tint, only brighter.
            assert_eq!(
                (c.hairline.r, c.hairline.g, c.hairline.b),
                (c.hairline_hover.r, c.hairline_hover.g, c.hairline_hover.b)
            );
        }
    }

    /// WCAG relative luminance of an opaque color.
    fn luminance(c: Color) -> f64 {
        let channel = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * channel(c.r) + 0.7152 * channel(c.g) + 0.0722 * channel(c.b)
    }

    #[test]
    fn every_presets_text_reads_on_its_glass() {
        for c in [Colors::pixelperch(), Colors::ink(), Colors::blue_space()] {
            text_reads_on_glass(&c);
        }
    }

    fn text_reads_on_glass(c: &Colors) {
        // The glass over the darkest sky, flattened.
        let a = c.glass_base.alpha();
        let mixed = |g: u8, w: u8| (f32::from(g) * a + f32::from(w) * (1.0 - a)).round() as u8;
        let glass = Color {
            r: mixed(c.glass_base.r, c.wallpaper_top.r),
            g: mixed(c.glass_base.g, c.wallpaper_top.g),
            b: mixed(c.glass_base.b, c.wallpaper_top.b),
            a: 0xFF,
        };
        for (text, minimum) in [(c.text_primary, 7.0), (c.text_body, 7.0), (c.text_secondary, 4.5)] {
            let ratio = (luminance(text) + 0.05) / (luminance(glass) + 0.05);
            assert!(ratio >= minimum, "{text} on {glass} is {ratio:.2}:1");
        }
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("helios-theme-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(FILE_NAME)
    }

    #[test]
    fn switching_presets_keeps_the_accent_sizes_and_fonts() {
        let path = scratch("switch");
        let mut written = Theme::default();
        written.color.accent = Color::rgb(0x22C55E);
        written.color.glass_base = Color::rgba(0x123456AA);
        written.metrics.dock_height = 64.0;
        std::fs::write(&path, written.to_json()).unwrap();

        let blue = Theme::write_preset(&path, "blue space").unwrap();
        assert_eq!(blue, Theme::load(&path).unwrap());
        assert_eq!(blue.name, BLUE_SPACE);
        assert_eq!(blue.color.accent, Color::rgb(0x22C55E));
        assert_eq!(blue.color.glass_base, Colors::blue_space().glass_base);
        assert_eq!(blue.metrics.dock_height, 64.0);
        // Choosing Blue Space by name is a choice: the PixelPerch upgrade leaves it alone.
        assert!(!Theme::adopt_default(&path).unwrap());

        let ink = Theme::write_preset(&path, INK).unwrap();
        assert_eq!((ink.name.as_str(), ink.color.glass_base), ("Ink", Colors::ink().glass_base));
        assert!(Theme::write_preset(&path, "Nebula").is_err());
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Theme::write_preset(&path, BLUE_SPACE).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_preset_switch_waits_for_the_other_writer_and_keeps_its_change() {
        let path = scratch("lock");
        std::fs::write(&path, r#"{ "version": 1, "name": "Blue Space" }"#).unwrap();
        // The hub holds the lock while it writes an accent.
        let held = lock(&path).unwrap();
        let switch = {
            let path = path.clone();
            std::thread::spawn(move || Theme::write_preset(&path, INK))
        };
        std::thread::sleep(std::time::Duration::from_millis(150));
        assert!(!switch.is_finished(), "the switch must wait for the lock");
        std::fs::write(&path, r##"{ "version": 1, "name": "Blue Space", "color": { "accent": "#22C55E" } }"##).unwrap();
        drop(held);
        let ink = switch.join().unwrap().unwrap();
        assert_eq!((ink.name.as_str(), ink.color.accent), ("Ink", Color::rgb(0x22C55E)));
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_switch_that_would_pass_the_size_limit_leaves_the_file_alone() {
        let path = scratch("limit");
        let text = format!(r#"{{"name":"Ink","font":{{"ui":"{}"}}}}"#, "a".repeat(MAX_FILE_BYTES as usize - 40));
        assert!(text.len() as u64 <= MAX_FILE_BYTES);
        std::fs::write(&path, &text).unwrap();
        assert!(matches!(Theme::write_preset(&path, BLUE_SPACE), Err(ThemeError::TooLarge(_))));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn an_untouched_old_default_moves_to_pixelperch() {
        let path = scratch("adopt");
        // What ensure_file wrote before Ink: every Blue Space token (no star yet), and the hub's accent.
        let mut legacy: Value = serde_json::from_str(&Theme::preset(BLUE_SPACE).unwrap().to_json()).unwrap();
        legacy["color"].as_object_mut().unwrap().remove("star");
        legacy["color"].as_object_mut().unwrap().remove("surfaceMatte");
        legacy["color"]["accent"] = "#FF7A9C".into();
        std::fs::write(&path, legacy.to_string()).unwrap();
        assert!(Theme::adopt_default(&path).unwrap());
        let theme = Theme::load(&path).unwrap();
        assert_eq!((theme.name.as_str(), theme.color.glass_base), ("PixelPerch", Colors::pixelperch().glass_base));
        // A picked accent stays.
        assert_eq!(theme.color.accent, Color::rgb(0xFF7A9C));
        assert!(!Theme::adopt_default(&path).unwrap());

        // What ensure_file wrote while Ink was the default, still with its blue: PixelPerch's cyan takes over.
        let mut ink: Value = serde_json::to_value(Theme::preset(INK).unwrap()).unwrap();
        ink["color"].as_object_mut().unwrap().remove("surfaceMatte");
        std::fs::write(&path, ink.to_string()).unwrap();
        assert!(Theme::adopt_default(&path).unwrap());
        let theme = Theme::load(&path).unwrap();
        assert_eq!(theme, Theme::default());

        // A hand-tuned Blue Space stays Blue Space.
        legacy["color"]["glassBase"] = "#000000AA".into();
        std::fs::write(&path, legacy.to_string()).unwrap();
        assert!(!Theme::adopt_default(&path).unwrap());
        assert_eq!(Theme::load(&path).unwrap().name, BLUE_SPACE);

        // So does a partial file that happens to repeat a default: it chose its preset by name.
        std::fs::write(&path, r##"{ "name": "Ink", "color": { "glassBase": "#111111DB" } }"##).unwrap();
        assert!(!Theme::adopt_default(&path).unwrap());

        // An oversized file is refused before it is read.
        std::fs::write(&path, " ".repeat(MAX_FILE_BYTES as usize + 1)).unwrap();
        assert!(matches!(Theme::adopt_default(&path), Err(ThemeError::TooLarge(_))));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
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
        // The other presets are documented under x-presets, every color token with its value.
        let presets = schema["x-presets"].as_object().unwrap();
        let mut names: Vec<_> = presets.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, [BLUE_SPACE, INK]);
        for (name, documented) in presets {
            let preset: Value = serde_json::from_str(&Theme::preset(name).unwrap().to_json()).unwrap();
            assert_eq!(documented["color"], preset["color"], "x-presets.{name}.color");
            assert_eq!(documented["font"], preset["font"], "x-presets.{name}.font");
        }
    }

    #[test]
    fn loads_theme_saved_with_utf8_bom() {
        let theme = Theme::from_json("\u{feff}{ \"name\": \"Ink\" }").unwrap();
        assert_eq!(theme.name, INK);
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
        assert_eq!(json["color"]["accent"], "#2BE4EA");
        assert_eq!(json["color"]["accentBright"], "#6FF3F6");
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
