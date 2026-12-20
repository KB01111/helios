//! The live theme (a GPUI global reloaded from `theme.json`) and the glass building blocks every surface uses.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::channel::mpsc::UnboundedSender;
use gpui::InteractiveElement as _;
use gpui::{
    App, BoxShadow, Div, FontFallbacks, FontFeatures, FontWeight, Global, Hsla, IntoElement, ParentElement,
    SharedString, Styled, Svg, div, linear_color_stop, linear_gradient, point, px, svg,
};
use helios_theme::{Color, Theme};

use crate::state::{DockPreferences, DockShape};

pub struct ThemeGlobal {
    /// What the views draw with: `base` adapted to Windows' accessibility settings.
    pub theme: Arc<Theme>,
    /// What the top bar and the dock draw with: `theme`, in the PixelPerch island's colours while it runs in the bar
    /// (`crate::pixelperch`).
    pub bar: Arc<Theme>,
    pub dock_preferences: DockPreferences,
    pub dock: DockAppearance,
    /// The last theme.json that loaded, fonts resolved, before the accessibility settings: a contrast or Text size
    /// change is applied to it even while theme.json is broken.
    pub base: Arc<Theme>,
    /// Installed font families, read once, to resolve the theme's fonts against.
    pub installed_fonts: Vec<String>,
    pub path: PathBuf,
    /// Why the last edit of theme.json was not applied, shown in the telemetry pill until a good edit.
    pub error: Option<SharedString>,
}

impl Global for ThemeGlobal {}

#[derive(Clone, Copy, PartialEq)]
pub struct DockAppearance {
    pub anchored: bool,
    pub gap: f32,
    pub zoom: bool,
}

impl DockAppearance {
    pub fn resolve(preferences: DockPreferences, perch: Option<crate::pixelperch::Dock>, theme_gap: f32) -> Self {
        let anchored = preferences
            .shape
            .map_or_else(|| perch.is_some_and(|dock| dock.notch), |shape| shape == DockShape::Anchored);
        let gap = if anchored { 0. } else { perch.map_or(theme_gap, |dock| dock.gap) };
        let zoom = preferences.zoom.unwrap_or_else(|| perch.is_none_or(|dock| dock.zoom));
        Self { anchored, gap, zoom }
    }
}

pub fn theme(cx: &App) -> Arc<Theme> {
    cx.global::<ThemeGlobal>().theme.clone()
}

/// The theme of the top bar, the dock and their popovers (see `ThemeGlobal::bar`).
pub fn bar_theme(cx: &App) -> Arc<Theme> {
    cx.global::<ThemeGlobal>().bar.clone()
}

/// Unboxed controls sit on the wallpaper. Use the desktop palette if the island's
/// foreground is dark on a dark desktop (or light on a light desktop).
pub fn floating_theme(cx: &App) -> Arc<Theme> {
    let global = cx.global::<ThemeGlobal>();
    let light = |theme: &Theme| hsla(theme.color.text_primary).l >= 0.5;
    if light(&global.bar) == light(&global.theme) { global.bar.clone() } else { global.theme.clone() }
}

/// The shell's theme and the bar's, from theme.json's `base` (fonts resolved): both adapted to Windows'
/// accessibility settings, and fitted to the island while it is in the bar. A contrast theme wins over the island's
/// colours: the bar is tinted before it is adapted. Without the island the bar's theme is the shell's (None).
pub fn compose(
    base: &Theme,
    installed: &[String],
    system: &crate::access::System,
    island: Option<&crate::pixelperch::Look>,
) -> (Theme, Option<Theme>) {
    let mut theme = crate::access::adapt(base.clone(), system);
    // Compact the stock grid at normal text size. Preserve custom geometry and enlarged type.
    let m = &mut theme.metrics;
    let defaults = helios_theme::Metrics::default();
    if system.text_scale <= 1.
        && m.widget_cell == defaults.widget_cell
        && m.card_padding == defaults.card_padding
        && m.card_gap == defaults.card_gap
    {
        m.widget_cell = 140.;
        m.card_padding = 10.;
        m.card_gap = 10.;
    }
    let Some(look) = island else {
        theme.metrics.top_bar_height = theme.metrics.top_bar_height.max(36.);
        return (theme, None);
    };
    crate::pixelperch::fit(&mut theme.metrics, look);
    let tinted = resolve_fonts(crate::pixelperch::tint(base.clone(), look), installed);
    let mut bar = crate::access::adapt(tinted, system);
    bar.metrics = theme.metrics.clone();
    (theme, Some(bar))
}

pub fn hsla(color: Color) -> Hsla {
    gpui::rgba(color.to_rgba_u32()).into()
}

/// Interface icons (Lucide SVGs bundled by `crate::icons`).
pub mod glyph {
    pub const WIFI: &str = "icons/wifi.svg";
    pub const VOLUME: &str = "icons/volume-2.svg";
    pub const HOME: &str = "icons/house.svg";
    pub const POWER: &str = "icons/power.svg";
    pub const SETTINGS: &str = "icons/settings-2.svg";
    pub const FOLDER: &str = "icons/folder.svg";
    pub const MOON: &str = "icons/moon.svg";
    pub const ALL_APPS: &str = "icons/layout-grid.svg";
    pub const CODE: &str = "icons/code-xml.svg";
    pub const SEARCH: &str = "icons/search.svg";
    pub const BELL: &str = "icons/bell.svg";
    pub const BOLT: &str = "icons/zap.svg";
    pub const MUSIC: &str = "icons/music.svg";
    pub const ADD: &str = "icons/plus.svg";
    pub const CHEVRON: &str = "icons/chevron-right.svg";
    pub const TERMINAL: &str = "icons/square-terminal.svg";
    pub const EXPLORER: &str = "icons/folder-open.svg";
    pub const LOCK: &str = "icons/lock.svg";
    pub const DISPLAY: &str = "icons/monitor-off.svg";
    pub const CLOSE: &str = "icons/x.svg";
    pub const PULSE: &str = "icons/activity.svg";
    /// The Helios mark: an H whose crossbar is the sun. Filled, not stroked.
    pub const LOGO: &str = "icons/helios.svg";
    pub const BRANCH: &str = "icons/git-branch.svg";
    pub const FULL_SCREEN: &str = "icons/maximize-2.svg";
    pub const WINDOWED: &str = "icons/minimize-2.svg";
    pub const BLUETOOTH: &str = "icons/bluetooth.svg";
    pub const BATTERY: &str = "icons/battery.svg";
    pub const BATTERY_CHARGING: &str = "icons/battery-charging.svg";
    pub const BRIGHTNESS: &str = "icons/sun.svg";
    pub const MUTED: &str = "icons/volume-x.svg";
    /// G-Helper and other performance tools.
    pub const GAUGE: &str = "icons/gauge.svg";
    /// The Control Center trigger.
    pub const CONTROLS: &str = "icons/sliders-horizontal.svg";
    pub const MONITOR: &str = "icons/monitor.svg";
    pub const PALETTE: &str = "icons/palette.svg";
    pub const PLAY: &str = "icons/play.svg";
    pub const PAUSE: &str = "icons/pause.svg";
    /// The tray overflow (hidden notification icons).
    pub const TRAY: &str = "icons/chevron-up.svg";
    pub const MIC: &str = "icons/mic.svg";
    pub const MIC_OFF: &str = "icons/mic-off.svg";
    pub const CHECK: &str = "icons/check.svg";
    pub const TILING: &str = "icons/layout-panel-left.svg";
    pub const HEADPHONES: &str = "icons/headphones.svg";
    /// Per-app volume.
    pub const MIXER: &str = "icons/audio-lines.svg";
    /// The keyboard-layout pill.
    pub const KEYBOARD: &str = "icons/keyboard.svg";
    /// A file in Quick Access results.
    pub const FILE: &str = "icons/file.svg";
    pub const CALCULATOR: &str = "icons/calculator.svg";
    pub const BELL_OFF: &str = "icons/bell-off.svg";
    pub const CLEAR: &str = "icons/trash-2.svg";
    /// A secured Wi-Fi network.
    pub const SECURE: &str = "icons/lock-keyhole.svg";
    pub const WIFI_HIGH: &str = "icons/wifi-high.svg";
    pub const WIFI_LOW: &str = "icons/wifi-low.svg";
    pub const WIFI_OFF: &str = "icons/wifi-off.svg";
    pub const NEXT: &str = "icons/skip-forward.svg";
    pub const PREVIOUS: &str = "icons/skip-back.svg";
}

pub fn ui_fallbacks() -> FontFallbacks {
    FontFallbacks::from_fonts(vec![crate::fonts::UI.into()])
}

/// The desktop text defaults, also used by popups that render in their own windows.
pub fn ui_text(t: &Theme) -> Div {
    let mut root = div().font_family(t.font.ui.clone()).font_features(tabular()).text_color(hsla(t.color.text_primary));
    root.text_style().font_fallbacks = Some(ui_fallbacks());
    root
}

/// Tabular figures, so the clock and counters never shift sideways as digits change.
pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// A stroked icon at `size` logical pixels, tinted `color`.
pub fn icon(path: &'static str, size: f32, color: Hsla) -> Svg {
    svg().path(path).size(px(size)).flex_none().text_color(color)
}

/// Monospace text (telemetry, paths): the theme's mono font, then its fallback, then the bundled JetBrains Mono.
pub fn mono(t: &Theme) -> Div {
    let mut element = div().font_family(SharedString::from(t.font.mono.clone())).font_features(tabular());
    element.text_style().font_fallbacks =
        Some(FontFallbacks::from_fonts(vec![t.font.mono_fallback.clone(), crate::fonts::MONO.into()]));
    element
}

pub fn inset_line(color: Hsla, y: f32) -> BoxShadow {
    BoxShadow { color, offset: point(px(0.), px(y)), blur_radius: px(0.), spread_radius: px(0.), inset: true }
}

/// A short contact shadow under the floating bar and dock.
pub fn glass_shadow(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(t.color.shadow).opacity(0.45),
        offset: point(px(0.), px(4.)),
        blur_radius: px(14.),
        spread_radius: px(-6.),
        inset: false,
    }]
}

/// A compact shadow separates raised surfaces from what's underneath.
pub fn popover_shadow(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(t.color.shadow),
        offset: point(px(0.), px(7.)),
        blur_radius: px(20.),
        spread_radius: px(-5.),
        inset: false,
    }]
}

/// The focus halo: drawn only around the element that has keyboard focus, never on idle elements.
pub fn glow(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(t.color.accent_glow),
        offset: point(px(0.), px(0.)),
        blur_radius: px(8.),
        spread_radius: px(1.),
        inset: false,
    }]
}

/// The dock and floating rail catch a small amount of light from the upper left.
pub fn glass_fill(t: &Theme) -> gpui::Background {
    let base = plane(t, hsla(t.color.glass_base), CHROME_ALPHA);
    let light = hsla(t.color.catchlight);
    linear_gradient(
        135.,
        linear_color_stop(mix(base, light, (light.a * 0.28).min(0.10)), 0.),
        linear_color_stop(base, 1.),
    )
}

/// Ink Glass (shared with the WinUI hub's `Helios.Library.InkGlass`): surfaces are lit from the upper left. Layer 3
/// glass takes the catchlight there and its plain tint at the far corner, so a popover reads as raised above the matte
/// dock and bar without any background sampling. The tint stays as opaque as the glass, so text over bright or busy
/// windows keeps its contrast. A contrast theme's catchlight is clear, so its popovers stay one flat system color.
pub fn elevated_stops(t: &Theme) -> (Hsla, Hsla) {
    let glass = plane(t, hsla(t.color.glass_elevated), OVERLAY_ALPHA);
    let catchlight = hsla(t.color.catchlight);
    // Keep the fill tint subtle even when the edge catchlight is opaque.
    (mix(glass, catchlight, (catchlight.a * 0.24).min(0.10)), glass)
}

/// The Layer 3 fill: `elevated_stops` from the upper-left corner to the lower right.
pub fn elevated_fill(t: &Theme) -> gpui::Background {
    let (lit, body) = elevated_stops(t);
    linear_gradient(135., linear_color_stop(lit, 0.), linear_color_stop(body, 1.))
}

/// The edge reflex's brightest color: the type's warm white (bone on Ink, ice on Blue Space), never the accent, scaled
/// from the theme's catchlight so a contrast theme (clear catchlight) has none.
pub fn reflex_color(t: &Theme) -> Hsla {
    hsla(t.color.text_primary).alpha((t.color.catchlight.alpha() * 0.85).min(0.20))
}

/// A thin directed reflex along a raised surface's top edge: brightest at the upper left, gone by two thirds of the
/// way across. Static (no animation, no sampling); the parent must be `relative`. It keeps clear of the rounded
/// corners so it never pokes out of the curve.
pub fn edge_reflex(t: &Theme, radius: f32) -> Div {
    let lit = reflex_color(t);
    div().absolute().top_0().left(px(radius)).right(px(radius)).h(px(1.)).bg(linear_gradient(
        90.,
        linear_color_stop(lit, 0.),
        linear_color_stop(lit.opacity(0.), 0.7),
    ))
}

pub fn left_reflex(t: &Theme, radius: f32) -> Div {
    let lit = reflex_color(t).opacity(0.65);
    div().absolute().left_0().top(px(radius)).bottom(px(radius)).w(px(1.)).bg(linear_gradient(
        180.,
        linear_color_stop(lit, 0.),
        linear_color_stop(lit.opacity(0.), 0.62),
    ))
}

/// Layer 3 glass: dense, lit from the upper left with a directed edge reflex, on a crisp drop shadow, so it sits
/// above the Layer 2 dock and bar and text over busy windows stays readable.
pub fn popover_surface(t: &Theme) -> Div {
    let radius = t.metrics.popover_radius;
    div()
        .relative()
        .bg(elevated_fill(t))
        .border_1()
        .border_color(hsla(t.color.hairline))
        .rounded(px(radius))
        .shadow(popover_shadow(t))
        .child(edge_reflex(t, radius))
        .child(left_reflex(t, radius))
}

/// Floating Layer 2 glass for chrome: the popover radius, an ice hairline and the catchlight.
pub fn island(t: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .rounded(px(t.metrics.popover_radius))
        .bg(glass_fill(t))
        .border_1()
        .border_color(hsla(t.color.hairline))
        .shadow(glass_shadow(t))
}

/// Mixes `amount` (0–1) of `tint` into `base`, keeping the base's alpha: tinted glass stays as opaque as plain glass.
pub fn mix(base: Hsla, tint: Hsla, amount: f32) -> Hsla {
    let (a, b) = (base.to_rgb(), tint.to_rgb());
    let lerp = |x: f32, y: f32| x + (y - x) * amount;
    gpui::Rgba { r: lerp(a.r, b.r), g: lerp(a.g, b.g), b: lerp(a.b, b.b), a: a.a }.into()
}

/// Each widget's identity color. It tints only the small icon well in the header; the glass itself stays neutral
/// so the desktop reads as one surface family rather than a row of colored cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    /// Projects, and anything else that is about work: the theme accent.
    Accent,
    /// Good Night: the sleep indigo.
    Sleep,
    /// System: the cyan of live telemetry.
    Signal,
}

impl Hue {
    pub fn color(self, t: &Theme) -> Hsla {
        match self {
            Hue::Accent => hsla(t.color.accent_bright),
            Hue::Sleep => hsla(t.color.sleep),
            Hue::Signal => hsla(t.color.good),
        }
    }
}

/// The selected state of a pill (the active workspace, an open drawer): a lit segment of the accent with an accent
/// hairline. No outer bloom: the accent marks the state, it does not glow.
pub fn active_pill(t: &Theme) -> Div {
    let accent = hsla(t.color.accent);
    let bright = hsla(t.color.accent_bright);
    let glass = hsla(t.color.glass_elevated).opacity(1.);
    div()
        .relative()
        .rounded(px(t.metrics.control_radius))
        .bg(mix(glass, accent, 0.26))
        .border_1()
        .border_color(bright.opacity(0.35))
        .shadow(vec![inset_line(gpui::white().opacity(0.10), 1.)])
}

/// Matching landmarks for the app grid and the widget canvas.
pub fn section_title(t: &Theme, symbol: &'static str, title: &'static str) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon(symbol, 15., hsla(t.color.accent_bright)))
        .text_size(px(t.type_scale.body))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.color.text_primary))
        .child(title)
}

/// The common matte desktop surface. Hover brightens the hairline and lifts the surface a shade.
// L0 is the wallpaper. Opaque accessibility palettes override all three surfaces.
const WIDGET_ALPHA: f32 = 0.34;
pub const CHROME_ALPHA: f32 = 0.65;
const OVERLAY_ALPHA: f32 = 0.91;

pub fn plane(t: &Theme, base: Hsla, alpha: f32) -> Hsla {
    if t.color.catchlight.alpha() == 0. || t.color.glass_base.alpha() == 1. {
        base.alpha(1.)
    } else {
        base.alpha(alpha)
    }
}

pub fn widget_surface(t: &Theme) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .rounded(px(t.metrics.card_radius))
        .p(px(t.metrics.card_padding))
        .gap(px(7.))
        .bg(plane(t, hsla(t.color.surface_matte), WIDGET_ALPHA))
        .border_1()
        .border_color(hsla(t.color.hairline))
}

/// The hover state of a widget: the hairline brightens and the glass lifts a shade.
pub fn widget_hover(t: &Theme) -> impl Fn(gpui::StyleRefinement) -> gpui::StyleRefinement + 'static {
    let rim = hsla(t.color.hairline_hover);
    let base = plane(t, hsla(t.color.surface_matte), WIDGET_ALPHA);
    let lifted = if t.color.catchlight.alpha() > 0. { mix(base, gpui::white(), 0.04) } else { base };
    move |s| s.border_color(rim).bg(lifted)
}

/// A widget surface that fills its grid slot. `hue` is kept for callers; it colors only the header's icon well.
/// Hovering brightens the hairline and lifts the glass a shade; widgets never scale or tilt.
pub fn card(t: &Theme, _hue: Hue) -> Div {
    widget_surface(t).size_full().overflow_hidden().hover(widget_hover(t))
}

/// The shared widget header: the icon in a tinted well, the title, `trailing` on the right.
pub fn card_header(t: &Theme, glyph: &'static str, title: &'static str, hue: Hue, trailing: impl IntoElement) -> Div {
    let tint = if hue == Hue::Accent { hsla(t.color.text_secondary) } else { hue.color(t) };
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        // At least 24 px, and taller when Text size scales the title past it, so a large title is not clipped.
        .min_h(px(24.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_none()
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(11.))
                        .bg(tint.opacity(0.12))
                        .child(icon(glyph, 12., tint)),
                )
                .child(
                    div()
                        .text_size(px(t.type_scale.card_title))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.color.text_body))
                        .child(title),
                ),
        )
        .child(trailing)
}

/// Small tracked uppercase text in the eyebrow tint. GPUI has no letter-spacing, so tracking is approximated by
/// hair spaces between letters (`eyebrowTracking` in em, rounded to hair-space steps of about 0.06 em).
pub fn eyebrow(t: &Theme, text: &str, size: f32) -> Div {
    div()
        .text_size(px(size))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(hsla(t.color.eyebrow))
        .whitespace_nowrap()
        .child(track(text, t.type_scale.eyebrow_tracking))
}

pub fn track(text: &str, em: f32) -> String {
    let steps = (em / 0.06).round().clamp(0.0, 4.0) as usize;
    if steps == 0 {
        return text.to_string();
    }
    let gap = "\u{200A}".repeat(steps);
    let mut out = String::with_capacity(text.len() * (1 + steps * 3));
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if previous.is_some_and(|p| p != ' ') && c != ' ' {
            out.push_str(&gap);
        }
        // A word space would vanish among the tracking gaps; an en space keeps words apart.
        out.push(if c == ' ' { '\u{2002}' } else { c });
        previous = Some(c);
    }
    out
}

/// A quiet action control (Pin folder, Task Manager): a ghost chip with a hairline that brightens when pointed
/// at. The accent is kept for state, so hover does not wash it blue.
pub fn chip(t: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(9.))
        .rounded(px(t.metrics.control_radius))
        .bg(gpui::white().opacity(0.03))
        .border_1()
        .border_color(hsla(t.color.hairline))
        .text_size(px(t.type_scale.label))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(t.color.text_body))
}

/// The hover state shared by interactive chips: a brighter hairline, a faint lift and brighter text.
pub fn chip_hover(t: &Theme) -> impl Fn(gpui::StyleRefinement) -> gpui::StyleRefinement + 'static {
    let fill = gpui::white().opacity(0.07);
    let rim = hsla(t.color.hairline_hover);
    let text = hsla(t.color.text_primary);
    move |s| s.bg(fill).border_color(rim).text_color(text)
}

/// A read-only value, like an instrument readout: a muted label, then the value in mono on a tinted inset
/// (`Wake │ 07:00`).
pub fn readout(t: &Theme, label: impl IntoElement, value: impl IntoElement, hue: Hue) -> Div {
    let tint = hue.color(t);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .pl(px(8.))
        .pr(px(2.))
        .rounded(px(t.metrics.control_radius))
        .bg(gpui::white().opacity(0.03))
        .border_1()
        .border_color(hsla(t.color.hairline))
        .text_size(px(t.type_scale.label))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(t.color.text_secondary))
        .child(label)
        .child(
            mono(t)
                .h(px(18.))
                .px(px(6.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .bg(tint.opacity(0.14))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .child(value),
        )
}

/// Swaps fonts that are not installed for ones that are, so a missing Inter never falls back to a face without
/// the weights the design needs (the hero clock is bold). A family theme.json names that is not installed falls
/// back to the bundled one: Inter for the interface, JetBrains Mono for figures.
pub fn resolve_fonts(mut theme: Theme, installed: &[String]) -> Theme {
    let has = |name: &str| installed.iter().any(|f| f.eq_ignore_ascii_case(name));
    if installed.is_empty() {
        return theme;
    }
    if !has(&theme.font.ui) {
        theme.font.ui = crate::fonts::UI.into();
    }
    if !has(&theme.font.mono) {
        theme.font.mono =
            if has(&theme.font.mono_fallback) { theme.font.mono_fallback.clone() } else { crate::fonts::MONO.into() };
    }
    theme
}

/// Watches the folder holding theme.json (editors replace files rather than writing in place) and pokes
/// `changed` for any event on that file. The UI debounces and reloads.
pub fn watch(path: &Path, changed: UnboundedSender<()>) -> notify::Result<notify::RecommendedWatcher> {
    use notify::{RecursiveMode, Watcher};
    let name = path.file_name().map(|n| n.to_os_string());
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && event.paths.iter().any(|p| p.file_name().map(|n| n.to_os_string()) == name)
        {
            let _ = changed.unbounded_send(());
        }
    })?;
    if let Some(parent) = path.parent() {
        watcher.watch(parent, RecursiveMode::NonRecursive)?;
    }
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_grid_respects_custom_dimensions_and_larger_text() {
        let mut base = Theme::default();
        let compose_at = |base: &Theme, text_scale| {
            compose(base, &[], &crate::access::System { text_scale, ..Default::default() }, None).0.metrics
        };
        assert_eq!(compose_at(&base, 1.).widget_cell, 140.);
        assert_eq!(compose_at(&base, 1.5).widget_cell, base.metrics.widget_cell);
        base.metrics.widget_cell = 182.;
        assert_eq!(compose_at(&base, 1.).widget_cell, 182.);
    }

    #[test]
    fn fallback_bar_reserves_its_inset_after_text_scaling() {
        let base = Theme::default();
        let system = crate::access::System { text_scale: 1.5, ..Default::default() };
        let (shell, bar) = compose(&base, &[], &system, None);
        assert!(bar.is_none());
        assert_eq!(shell.metrics.top_bar_height, (base.metrics.top_bar_height * 1.5).round());
    }

    fn max_lift(shadows: &[BoxShadow]) -> (f32, f32) {
        shadows
            .iter()
            .filter(|s| !s.inset)
            .fold((0., 0.), |(blur, drop), s| (blur.max(f32::from(s.blur_radius)), drop.max(f32::from(s.offset.y))))
    }

    fn luminance(color: Hsla) -> f32 {
        let c = color.to_rgb();
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    #[test]
    fn popovers_sit_above_the_matte_layer() {
        for t in [Theme::default(), Theme::preset("Blue Space").expect("Blue Space preset")] {
            let (glass_blur, glass_drop) = max_lift(&glass_shadow(&t));
            let (popover_blur, popover_drop) = max_lift(&popover_shadow(&t));
            assert!(
                popover_blur > glass_blur && popover_drop > glass_drop,
                "Layer 3 casts a deeper shadow than Layer 2"
            );
        }
    }

    #[test]
    fn desktop_planes_are_distinct_and_respect_opaque_themes() {
        let mut t = Theme::default();
        for (alpha, range) in [(WIDGET_ALPHA, 0.28..=0.38), (CHROME_ALPHA, 0.58..=0.70), (OVERLAY_ALPHA, 0.84..=0.92)] {
            assert!(range.contains(&plane(&t, gpui::black(), alpha).a));
        }
        t.color.catchlight = Color::rgba(0);
        assert_eq!(plane(&t, gpui::transparent_black(), WIDGET_ALPHA).a, 1.);
    }

    #[test]
    fn elevated_glass_is_lit_from_the_upper_left_and_never_takes_the_accent() {
        for t in [Theme::default(), Theme::preset("Blue Space").expect("Blue Space preset")] {
            let (lit, body) = elevated_stops(&t);
            assert!(luminance(lit) > luminance(body), "the lit corner is lighter");
            assert!((lit.a - body.a).abs() < 1e-4, "the tint is exactly as opaque as the glass");
            assert!(lit.a >= 0.9, "Layer 3 stays dense enough to read over busy windows");
            let reflex = reflex_color(&t);
            assert!(reflex.a > 0. && reflex.a <= 0.24, "a thin reflex, not a glow");
            let hue = |c: Hsla| (c.h, c.s, c.l);
            assert_eq!(hue(reflex), hue(hsla(t.color.text_primary)), "the reflex is the type's warm white");
            assert_ne!(hue(reflex), hue(hsla(t.color.accent)));
        }
    }

    #[test]
    fn an_opaque_catchlight_still_leaves_the_lit_surface_dark() {
        let mut t = Theme::default();
        t.color.catchlight = Color::rgb(0xFFFFFF);
        let (lit, body) = elevated_stops(&t);
        assert!(luminance(lit) > luminance(body));
        assert!(luminance(lit) < 0.25);
        assert!((lit.a - body.a).abs() < 1e-4);
    }

    #[test]
    fn a_contrast_theme_has_flat_opaque_popovers_without_a_reflex() {
        let contrast = crate::access::Contrast {
            window: 0x000000,
            text: 0xFFFFFF,
            highlight: 0x1AEBFF,
            highlight_text: 0x000000,
            hotlight: 0xFFFF00,
            gray_text: 0x3FF23F,
        };
        let t = crate::access::adapt(
            Theme::default(),
            &crate::access::System { contrast: Some(contrast), ..Default::default() },
        );
        let (lit, body) = elevated_stops(&t);
        assert_eq!(lit, body);
        assert_eq!(body.a, 1.);
        assert_eq!(reflex_color(&t).a, 0.);
    }

    #[test]
    fn tracks_text_with_hair_spaces() {
        assert_eq!(track("AB", 0.0), "AB");
        assert_eq!(track("AB C", 0.12), "A\u{200A}\u{200A}B\u{2002}C");
        let mut custom = Theme::default();
        custom.font.ui = "Not Installed Sans".into();
        custom.font.mono = "Not Installed Mono".into();
        let resolved = resolve_fonts(custom, &["Inter".to_string(), "Cascadia Code".to_string()]);
        assert_eq!((resolved.font.ui.as_str(), resolved.font.mono.as_str()), ("Inter", "Cascadia Code"));
        let bundled = resolve_fonts(Theme::default(), &["inter".to_string(), "JetBrains Mono".to_string()]);
        assert_eq!((bundled.font.ui.as_str(), bundled.font.mono.as_str()), ("Inter", "JetBrains Mono"));
        assert_eq!(track("GOOD", 0.14).chars().filter(|c| *c == '\u{200A}').count(), 6);
    }
}
