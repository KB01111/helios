//! The live theme (a GPUI global reloaded from `theme.json`) and the glass building blocks every surface uses.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::channel::mpsc::UnboundedSender;
use gpui::{
    App, BoxShadow, Div, FontFallbacks, FontFeatures, FontWeight, Global, Hsla, IntoElement, ParentElement,
    SharedString, Styled, Svg, div, linear_color_stop, linear_gradient, point, px, svg,
};
use helios_theme::{Color, Theme};

pub struct ThemeGlobal {
    pub theme: Arc<Theme>,
    /// Installed font families, read once, to resolve the theme's fonts against.
    pub installed_fonts: Vec<String>,
    pub path: PathBuf,
    /// Why the last edit of theme.json was not applied, shown in the telemetry pill until a good edit.
    pub error: Option<SharedString>,
}

impl Global for ThemeGlobal {}

pub fn theme(cx: &App) -> Arc<Theme> {
    cx.global::<ThemeGlobal>().theme.clone()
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
}

pub fn ui_fallbacks() -> FontFallbacks {
    FontFallbacks::from_fonts(vec![crate::fonts::UI.into()])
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

/// The 1px top catchlight, a faint inner bottom shade (glass has thickness) and a soft drop shadow that lifts it
/// off the wallpaper.
pub fn glass_shadow(t: &Theme) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: hsla(t.color.catchlight),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        BoxShadow {
            color: gpui::black().opacity(0.28),
            offset: point(px(0.), px(-1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        BoxShadow {
            color: gpui::hsla(0.62, 0.6, 0.02, 0.50),
            offset: point(px(0.), px(12.)),
            blur_radius: px(32.),
            spread_radius: px(-8.),
            inset: false,
        },
    ]
}

/// The focus and selection halo.
pub fn glow(t: &Theme) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: hsla(t.color.accent_glow),
        offset: point(px(0.), px(0.)),
        blur_radius: px(18.),
        spread_radius: px(1.),
        inset: false,
    }]
}

/// Glass that is lit from above: the elevated tint at the top fading to the base tint at the bottom.
pub fn glass_fill(t: &Theme) -> gpui::Background {
    linear_gradient(
        180.,
        linear_color_stop(hsla(t.color.glass_elevated).opacity(0.92), 0.),
        linear_color_stop(hsla(t.color.glass_base), 1.),
    )
}

/// Floating glass for the bar islands and the dock: full pill radius, lit from above, with a faint accent rim.
pub fn island(t: &Theme) -> Div {
    div()
        .flex()
        .items_center()
        .rounded_full()
        .bg(glass_fill(t))
        .border_1()
        .border_color(hsla(t.color.accent_bright).opacity(0.10))
        .shadow(glass_shadow(t))
}

/// Mixes `amount` (0–1) of `tint` into `base`, keeping the base's alpha: tinted glass stays as opaque as plain glass.
pub fn mix(base: Hsla, tint: Hsla, amount: f32) -> Hsla {
    let (a, b) = (base.to_rgb(), tint.to_rgb());
    let lerp = |x: f32, y: f32| x + (y - x) * amount;
    gpui::Rgba { r: lerp(a.r, b.r), g: lerp(a.g, b.g), b: lerp(a.b, b.b), a: a.a }.into()
}

/// Each card's identity color, so the rail reads as three instruments rather than three identical slabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hue {
    /// Projects, and anything else that is about work: the theme accent.
    Accent,
    /// Good Night: the sleep indigo.
    Sleep,
    /// System: the cyan of good health.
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

/// The selected state of a pill (the active mode, Helios mode, an open drawer): a lit segment of solid glass with
/// a small glowing bar at its foot, the sun on the horizon of the Helios mark.
pub fn active_pill(t: &Theme) -> Div {
    let accent = hsla(t.color.accent);
    let bright = hsla(t.color.accent_bright);
    let glass = hsla(t.color.glass_elevated).opacity(1.);
    div()
        .relative()
        .rounded_full()
        .bg(linear_gradient(
            180.,
            linear_color_stop(mix(glass, accent, 0.30), 0.),
            linear_color_stop(mix(glass, accent, 0.08), 1.),
        ))
        .border_1()
        .border_color(bright.opacity(0.28))
        .shadow(vec![
            BoxShadow {
                color: gpui::white().opacity(0.14),
                offset: point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            },
            BoxShadow {
                color: accent.opacity(0.28),
                offset: point(px(0.), px(4.)),
                blur_radius: px(14.),
                spread_radius: px(-4.),
                inset: false,
            },
        ])
        .child(div().absolute().bottom(px(2.)).left_0().right_0().flex().justify_center().child(
            div().w(px(14.)).h(px(2.)).rounded_full().bg(bright).shadow(vec![BoxShadow {
                color: bright.opacity(0.9),
                offset: point(px(0.), px(0.)),
                blur_radius: px(6.),
                spread_radius: px(0.),
                inset: false,
            }]),
        ))
}

/// A widget card: glass lit from the top-left in the card's hue, with a rim light along the top edge that fades
/// out to the right (sunrise on the rim), a hue-tinted hairline and the shared drop shadow.
pub fn card(t: &Theme, hue: Hue) -> Div {
    let tint = hue.color(t);
    let radius = t.metrics.card_radius;
    let mut shadow = glass_shadow(t);
    shadow[0].color = tint.opacity(0.30); // The catchlight takes the hue too.
    div()
        .relative()
        .flex()
        .flex_col()
        .w_full()
        .flex_none()
        .rounded(px(radius))
        .p(px(t.metrics.card_padding))
        .gap(px(14.))
        .bg(linear_gradient(
            160.,
            linear_color_stop(mix(hsla(t.color.glass_elevated), tint, 0.16), 0.),
            linear_color_stop(hsla(t.color.glass_base), 0.8),
        ))
        .border_1()
        .border_color(tint.opacity(0.16))
        .shadow(shadow)
        .child(div().absolute().top(px(-1.)).left(px(radius)).right(px(radius * 6.)).h(px(1.)).bg(linear_gradient(
            90.,
            linear_color_stop(mix(gpui::white(), tint, 0.5), 0.),
            linear_color_stop(tint.opacity(0.), 1.),
        )))
}

/// The shared card header: the icon in a tinted well, the title in sentence case, `trailing` on the right.
pub fn card_header(t: &Theme, glyph: &'static str, title: &'static str, hue: Hue, trailing: impl IntoElement) -> Div {
    let tint = hue.color(t);
    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(30.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex_none()
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.))
                        .bg(tint.opacity(0.14))
                        .border_1()
                        .border_color(tint.opacity(0.30))
                        .child(icon(glyph, 15., tint)),
                )
                .child(
                    div()
                        .text_size(px(t.type_scale.body + 1.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.color.text_primary))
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

/// A quiet action pill (Pin folder, Task Manager, the app count): a ghost capsule that only takes the accent when
/// it is pointed at, so the rail is not a wall of blue.
pub fn chip(t: &Theme) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(12.))
        .rounded_full()
        .bg(gpui::white().opacity(0.04))
        .border_1()
        .border_color(gpui::white().opacity(0.10))
        .shadow(vec![BoxShadow {
            color: gpui::white().opacity(0.06),
            offset: point(px(0.), px(1.)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        }])
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(t.color.text_body))
}

/// The hover state shared by interactive chips: the accent arrives as a wash, a rim and brighter text.
pub fn chip_hover(t: &Theme) -> impl Fn(gpui::StyleRefinement) -> gpui::StyleRefinement + 'static {
    let fill = hsla(t.color.accent).opacity(0.16);
    let rim = hsla(t.color.accent_bright).opacity(0.45);
    let text = hsla(t.color.text_primary);
    move |s| s.bg(fill).border_color(rim).text_color(text)
}

/// A read-only value, like an instrument readout: a muted label, then the value in mono on a tinted inset capsule
/// (`Wake │ 07:00`).
pub fn readout(t: &Theme, label: impl IntoElement, value: impl IntoElement, hue: Hue) -> Div {
    let tint = hue.color(t);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .h(px(28.))
        .pl(px(11.))
        .pr(px(3.))
        .rounded_full()
        .bg(gpui::white().opacity(0.04))
        .border_1()
        .border_color(gpui::white().opacity(0.10))
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hsla(t.color.text_secondary))
        .child(label)
        .child(
            mono(t)
                .h(px(22.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded_full()
                .bg(tint.opacity(0.18))
                .border_1()
                .border_color(tint.opacity(0.30))
                .text_size(px(12.))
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
