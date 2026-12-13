//! Windows accessibility settings the shell follows: a contrast theme (high contrast) and Settings > Accessibility >
//! Text size. Reduced motion (Animation effects off) is read where each animation starts
//! (`win32::animations_enabled`).
//!
//! The theme from `theme.json` is adapted, never replaced on disk: with a contrast theme on, every surface becomes
//! the theme's opaque system colors (no glass, no glow, no translucency), and the type scale grows with Text size.
//! Windows broadcasts `WM_SETTINGCHANGE` / `WM_SYSCOLORCHANGE` when either changes; the shell window's subclass
//! (`zorder.rs`) forwards those here and the theme is adapted again, so no restart is needed.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use futures::channel::mpsc::UnboundedSender;
use helios_theme::{Color, Theme};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, REG_NOTIFY_CHANGE_LAST_SET, RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW,
    RegNotifyChangeKeyValue, RegOpenKeyExW,
};
use windows::core::w;

const PERSONALIZE: windows::core::PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");

/// A contrast theme's colors, as `GetSysColor` reports them (`0xRRGGBB`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contrast {
    pub window: u32,
    pub text: u32,
    pub highlight: u32,
    pub highlight_text: u32,
    pub hotlight: u32,
    pub gray_text: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct System {
    pub contrast: Option<Contrast>,
    pub transparency: bool,
    /// Settings > Accessibility > Text size, 1.0 to 2.25.
    pub text_scale: f32,
    pub transparency: bool,
}

impl Default for System {
    fn default() -> Self {
        Self { contrast: None, transparency: true, text_scale: 1.0 }
    }
}

/// No contrast theme: glyphs on an accent fill are white.
const NO_CONTRAST: u32 = u32::MAX;
static ON_ACCENT: AtomicU32 = AtomicU32::new(NO_CONTRAST);

/// The color for a glyph drawn on an accent fill (the play button, the dock orb): white, or the contrast theme's
/// highlight text, so it never ends up the same color as the fill.
pub fn on_accent() -> Color {
    match ON_ACCENT.load(Ordering::Relaxed) {
        NO_CONTRAST => Color::rgb(0xFFFFFF),
        rgb => Color::rgb(rgb),
    }
}

/// The theme as Windows' accessibility settings ask for it.
pub fn adapt(mut theme: Theme, system: &System) -> Theme {
    ON_ACCENT.store(system.contrast.map_or(NO_CONTRAST, |c| c.highlight_text), Ordering::Relaxed);
    let scale = system.text_scale.clamp(1.0, 2.25);
    if scale > 1.0 {
        let t = &mut theme.type_scale;
        // The clock is display-size numerals sized to its widget cell (larger than any scaled body text), so Text
        // size leaves it alone; scaling it would clip it in the Small clock.
        for size in [
            &mut t.date,
            &mut t.eyebrow,
            &mut t.card_title,
            &mut t.headline,
            &mut t.body,
            &mut t.tile_label,
            &mut t.label,
        ] {
            *size = (*size * scale).round();
        }
        // The bar holds one line of label text: it grows with it so nothing clips.
        theme.metrics.top_bar_height = (theme.metrics.top_bar_height * scale).round();
    }
    if !system.transparency {
        let c = &mut theme.color;
        c.glass_base = c.glass_base.with_alpha(1.);
        c.glass_elevated = c.glass_elevated.with_alpha(1.);
        c.tile_rest = c.tile_rest.with_alpha(1.);
    }
    if let Some(contrast) = system.contrast {
        let window = Color::rgb(contrast.window);
        let text = Color::rgb(contrast.text);
        let highlight = Color::rgb(contrast.highlight);
        let hotlight = Color::rgb(contrast.hotlight);
        let clear = window.with_alpha(0.0);
        let c = &mut theme.color;
        c.accent = highlight;
        c.accent_bright = highlight;
        // No glow in a contrast theme: focus shows as a solid border instead of a blurred halo.
        c.accent_glow = clear;
        c.surface_matte = window;
        c.glass_base = window;
        c.glass_elevated = window;
        c.tile_rest = window;
        c.hairline = text;
        c.hairline_hover = highlight;
        c.divider = Color::rgb(contrast.gray_text);
        c.catchlight = clear;
        c.shadow = clear;
        c.text_primary = text;
        c.text_secondary = text;
        c.text_body = text;
        c.text_date = text;
        c.eyebrow = text;
        c.good = hotlight;
        c.warn = highlight;
        c.bad = highlight;
        c.button_from = highlight;
        c.button_to = highlight;
        c.sleep = highlight;
        c.wallpaper_top = window;
        c.wallpaper_bottom = window;
        c.nebula = clear;
        // Stars are decoration: a contrast theme's canvas is plain.
        c.star = clear;
    }
    theme
}

static CHANGED: OnceLock<UnboundedSender<()>> = OnceLock::new();

/// Where to say that an accessibility setting may have changed. Set once at start.
pub fn watch(changed: UnboundedSender<()>) {
    let _ = CHANGED.set(changed);
    // The Settings toggle may update the Personalize key without broadcasting WM_SETTINGCHANGE.
    // Block on the registry notification, with no polling while the desktop is idle.
    if let Err(error) = std::thread::Builder::new().name("helios-transparency".into()).spawn(|| {
        let mut key = HKEY::default();
        // SAFETY: this thread owns the read-only notification handle, closing it when the wait ends.
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, PERSONALIZE, None, KEY_NOTIFY, &mut key).is_err() {
                return;
            }
            on_settings_change();
            while RegNotifyChangeKeyValue(key, false, REG_NOTIFY_CHANGE_LAST_SET, None, false).is_ok() {
                on_settings_change();
            }
            let _ = RegCloseKey(key);
        }
    }) {
        eprintln!("helios-gpui-shell: cannot watch transparency settings: {error}");
    }
}

/// Called from the shell window's subclass on `WM_SETTINGCHANGE` and `WM_SYSCOLORCHANGE`.
pub fn on_settings_change() {
    if let Some(changed) = CHANGED.get() {
        let _ = changed.unbounded_send(());
    }
}

/// Reads the settings now.
pub fn system() -> System {
    use windows::Win32::Graphics::Gdi::{GetSysColor, SYS_COLOR_INDEX};
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    // SAFETY: documented queries into stack values sized for them.
    unsafe {
        let mut high = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
        let on = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            high.cbSize,
            Some((&mut high as *mut HIGHCONTRASTW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && high.dwFlags.0 & HCF_HIGHCONTRASTON.0 != 0;
        // COLORREF is 0x00BBGGRR.
        let color = |index: i32| {
            let bgr = GetSysColor(SYS_COLOR_INDEX(index));
            ((bgr & 0xFF) << 16) | (bgr & 0xFF00) | ((bgr >> 16) & 0xFF)
        };
        let contrast = on.then(|| Contrast {
            window: color(5),
            text: color(8),
            highlight: color(13),
            highlight_text: color(14),
            hotlight: color(26),
            gray_text: color(17),
        });
        let mut percent = 0u32;
        let mut size = size_of::<u32>() as u32;
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Accessibility"),
            w!("TextScaleFactor"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut percent as *mut u32).cast()),
            Some(&mut size),
        );
        let text_scale = if read.is_ok() && (100..=225).contains(&percent) { percent as f32 / 100.0 } else { 1.0 };
        let mut transparency = 1u32;
        size = size_of::<u32>() as u32;
        let read = RegGetValueW(
            HKEY_CURRENT_USER,
            PERSONALIZE,
            w!("EnableTransparency"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut transparency as *mut u32).cast()),
            Some(&mut size),
        );
        System { contrast, text_scale, transparency: read.is_err() || transparency != 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK_ON_WHITE: Contrast = Contrast {
        window: 0xFFFFFF,
        text: 0x000000,
        highlight: 0x37006E,
        highlight_text: 0xFFFFFF,
        hotlight: 0x00009F,
        gray_text: 0x600000,
    };

    #[test]
    fn disabled_transparency_keeps_cards_and_launcher_opaque() {
        let t = adapt(Theme::default(), &System { transparency: false, ..Default::default() });
        for color in [t.color.glass_base, t.color.glass_elevated, t.color.tile_rest] {
            assert_eq!(color.alpha(), 1.);
        }
    }

    #[test]
    fn the_default_system_changes_nothing() {
        assert_eq!(adapt(Theme::default(), &System::default()), Theme::default());
    }

    #[test]
    fn transparency_off_keeps_solid_glass_colors_and_the_custom_accent() {
        let mut theme = Theme::default();
        theme.color.accent = Color::rgb(0x33BB88);
        let solid = adapt(theme.clone(), &System { transparency: false, ..System::default() });
        assert_eq!(solid.color.glass_base, theme.color.glass_base.with_alpha(1.));
        assert_eq!(solid.color.glass_elevated, theme.color.glass_elevated.with_alpha(1.));
        assert_eq!(solid.color.accent, theme.color.accent);
    }

    #[test]
    fn a_contrast_theme_makes_every_surface_opaque_system_colors() {
        let theme = adapt(Theme::default(), &System { contrast: Some(BLACK_ON_WHITE), ..System::default() });
        let c = &theme.color;
        assert_eq!(c.glass_base, Color::rgb(0xFFFFFF));
        assert_eq!(c.surface_matte, c.glass_base);
        assert_eq!(c.glass_elevated, Color::rgb(0xFFFFFF));
        assert_eq!(c.text_primary, Color::rgb(0x000000));
        assert_eq!(c.text_secondary, Color::rgb(0x000000), "no dimmed text");
        assert_eq!(c.accent, Color::rgb(0x37006E));
        assert_eq!(c.hairline, Color::rgb(0x000000), "borders are visible");
        assert_eq!(c.shadow.to_rgba_u32() & 0xFF, 0, "no shadows or glows");
        assert_eq!(c.accent_glow.to_rgba_u32() & 0xFF, 0, "focus is a border, not a glow");
        assert_eq!(theme.type_scale, Theme::default().type_scale);
    }

    #[test]
    fn text_size_scales_the_type_and_the_bar() {
        let theme = adapt(Theme::default(), &System { text_scale: 1.5, ..System::default() });
        let base = Theme::default();
        assert_eq!(theme.type_scale.body, (base.type_scale.body * 1.5).round());
        assert_eq!(theme.type_scale.clock_tracking, base.type_scale.clock_tracking, "tracking is not a size");
        assert_eq!(theme.type_scale.clock, base.type_scale.clock, "the clock is sized to its cell");
        assert_eq!(theme.metrics.top_bar_height, (base.metrics.top_bar_height * 1.5).round());
        assert_eq!(theme.color, base.color);
    }

    #[test]
    fn out_of_range_text_sizes_are_clamped() {
        let theme = adapt(Theme::default(), &System { text_scale: 9.0, ..System::default() });
        assert_eq!(theme.type_scale.body, (Theme::default().type_scale.body * 2.25).round());
        assert_eq!(adapt(Theme::default(), &System { text_scale: 0.5, ..System::default() }), Theme::default());
    }
}
