//! The OSD: a small glass pill above the dock that answers the volume keys while Helios is the shell, and says when
//! the charger is plugged in or out or the battery runs low (`crate::power`).
//!
//! Core Audio pushes every change of the default speaker (see `quick::watch_audio`). The pill shows it when nobody
//! else does: not while Explorer's taskbar is up (Windows draws its own flyout then), not for Helios's own slider
//! (the Control Center already shows that), and not while the desktop is covered. It slides in, holds for
//! 1.5 s after the last change and fades out; with Windows animations off it simply appears and disappears.

use std::time::Duration;

use gpui::{
    Context, Entity, FontWeight, IntoElement, ParentElement, Render, Styled, Subscription, Task, Window, div, px,
};

use crate::power::PowerNotice;
use crate::quick::{SEGMENTS, VolumeChange, lit_segments};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, glyph, hsla, icon, mono, popover_shadow, theme};
use crate::win32;

const HOLD: Duration = Duration::from_millis(1500);
const ENTER: Duration = Duration::from_millis(120);
const LEAVE: Duration = Duration::from_millis(90);

/// Whether a change should be shown, given who made it and what else is on screen. Pure, for the tests.
pub fn should_show(change: &VolumeChange, control_center_open: bool, taskbar_visible: bool, occluded: bool) -> bool {
    !change.from_helios && !control_center_open && !taskbar_visible && !occluded
}

/// Whether a power notice should be shown. Explorer's taskbar shows the battery itself while it is up; a low battery
/// is worth saying even over the Control Center, which does not warn.
pub fn should_show_power(
    notice: PowerNotice,
    control_center_open: bool,
    taskbar_visible: bool,
    occluded: bool,
) -> bool {
    let warning = matches!(notice, PowerNotice::Low(_) | PowerNotice::Critical(_));
    !taskbar_visible && !occluded && (warning || !control_center_open)
}

#[derive(Debug, Clone, PartialEq)]
enum Pill {
    Volume(VolumeChange),
    Power(PowerNotice),
    Brightness(u8),
    Keyboard(crate::keyboard::Layout),
}

pub struct VolumeOsd {
    shown: Option<Pill>,
    /// Retarget a fading pill when the next volume or power event arrives.
    motion: crate::glide::Glide,
    leaving: bool,

    _hide: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl VolumeOsd {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            // An island can become ready while a fallback pill is still on screen.
            cx.observe_global::<crate::pixelperch::PerchGlobal>(|this, cx| {
                if matches!(this.shown, Some(Pill::Volume(_) | Pill::Brightness(_)))
                    && crate::pixelperch::indicators_active(cx)
                {
                    this.shown = None;
                    this._hide = Task::ready(());
                    this.motion = crate::glide::Glide::at(0., std::time::Instant::now());
                    this.leaving = false;
                    cx.notify();
                }
            }),
            cx.subscribe_in(&store, window, |this, store, event, window, cx| {
                if !matches!(
                    event,
                    StoreEvent::Volume | StoreEvent::Power | StoreEvent::Brightness | StoreEvent::Keyboard
                ) {
                    return;
                }
                let (volume, power, brightness, center_open) = {
                    let store = store.read(cx);
                    (store.last_volume, store.last_power, store.last_brightness, store.control_center_open)
                };
                let shell = win32::hwnd_of(window);
                let occluded = shell.is_some_and(win32::desktop_occluded);
                let taskbar = win32::explorer_taskbar_visible(shell);
                // PixelPerch's island shows volume and brightness itself, in the bar where the pointer looks.
                let island = crate::pixelperch::indicators_active(cx);
                match event {
                    StoreEvent::Volume => {
                        if let Some(change) = volume
                            && should_show(&change, center_open, taskbar, occluded)
                            && !island
                        {
                            this.show(Pill::Volume(change), cx);
                        }
                    }
                    StoreEvent::Keyboard => {
                        // Windows' own switcher shows on Win+Space; the pill is for the other ways, and while it is
                        // the only indicator (Explorer's taskbar hidden).
                        if let Some((_, layout)) = store.read(cx).last_layout.clone()
                            && !taskbar
                            && !occluded
                        {
                            this.show(Pill::Keyboard(layout), cx);
                        }
                    }
                    StoreEvent::Brightness => {
                        // The Control Center's own slider shows its changes; otherwise the same rules as volume.
                        if let Some(level) = brightness
                            && !island
                            && !center_open
                            && !taskbar
                            && !occluded
                        {
                            this.show(Pill::Brightness(level), cx);
                        }
                    }
                    _ => {
                        if let Some(notice) = power
                            && should_show_power(notice, center_open, taskbar, occluded)
                        {
                            this.show(Pill::Power(notice), cx);
                        }
                    }
                }
            }),
        ];
        Self {
            shown: None,
            motion: crate::glide::Glide::at(0., std::time::Instant::now()),
            leaving: false,

            _hide: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    fn show(&mut self, change: Pill, cx: &mut Context<Self>) {
        self.shown = Some(change);
        self.leaving = false;
        self.motion.retarget(1., ENTER, win32::animations_enabled(), std::time::Instant::now());
        self._hide = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD).await;
            let _ = this.update(cx, |this, cx| {
                this.leaving = true;
                this.motion.retarget(0., LEAVE, win32::animations_enabled(), std::time::Instant::now());
                cx.notify();
            });
        });
        cx.notify();
    }
}

impl Render for VolumeOsd {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(shown) = self.shown.clone() else { return div().into_any_element() };
        let t = theme(cx);
        let base = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(44.))
            .px(px(16.))
            .rounded(px(22.))
            .bg(hsla(t.color.glass_elevated))
            .border_1()
            .border_color(hsla(t.color.hairline_hover))
            .shadow(popover_shadow(&t));
        let pill = match shown {
            Pill::Volume(change) => volume_pill(base, &t, change),
            Pill::Power(notice) => power_pill(base, &t, notice),
            Pill::Brightness(level) => brightness_pill(base, &t, level),
            Pill::Keyboard(layout) => keyboard_pill(base, &t, layout),
        };
        let now = std::time::Instant::now();
        if !win32::animations_enabled() {
            self.motion.settle(now);
        }
        let (p, moving) = self.motion.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        } else if self.leaving {
            self.shown = None;
            return div().into_any_element();
        }
        pill.opacity(if t.color.glass_elevated.alpha() < 1. { p } else { 1. }).mt(px(8. * (1. - p))).into_any_element()
    }
}

fn volume_pill(base: gpui::Div, t: &helios_theme::Theme, change: VolumeChange) -> gpui::Div {
    let lit = if change.muted { 0 } else { lit_segments(change.volume) };
    let accent = hsla(t.color.accent_bright);
    base.child(icon(
        if change.muted || change.volume <= 0.001 { glyph::MUTED } else { glyph::VOLUME },
        17.,
        hsla(t.color.text_primary),
    ))
    .child(div().flex().items_center().gap(px(3.)).h(px(10.)).children((0..SEGMENTS).map(move |i| {
        div().w(px(8.)).h_full().rounded(px(2.)).bg(if i < lit { accent } else { gpui::white().opacity(0.10) })
    })))
    .child(
        mono(t)
            .w(px(36.))
            .text_right()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(t.color.text_primary))
            .child(if change.muted { "mute".to_string() } else { format!("{:.0}", change.volume * 100.) }),
    )
}

fn keyboard_pill(base: gpui::Div, t: &helios_theme::Theme, layout: crate::keyboard::Layout) -> gpui::Div {
    base.child(icon(glyph::KEYBOARD, 17., hsla(t.color.text_primary)))
        .child(
            mono(t)
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(t.color.accent_bright))
                .child(layout.short),
        )
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .child(layout.name),
        )
}

fn brightness_pill(base: gpui::Div, t: &helios_theme::Theme, level: u8) -> gpui::Div {
    let lit = lit_segments(f32::from(level) / 100.);
    let accent = hsla(t.color.accent_bright);
    base.child(icon(glyph::BRIGHTNESS, 17., hsla(t.color.text_primary)))
        .child(div().flex().items_center().gap(px(3.)).h(px(10.)).children((0..SEGMENTS).map(move |i| {
            div().w(px(8.)).h_full().rounded(px(2.)).bg(if i < lit { accent } else { gpui::white().opacity(0.10) })
        })))
        .child(
            mono(t)
                .w(px(36.))
                .text_right()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .child(level.to_string()),
        )
}

fn power_pill(base: gpui::Div, t: &helios_theme::Theme, notice: PowerNotice) -> gpui::Div {
    let tint = match notice {
        PowerNotice::Critical(_) => hsla(t.color.bad),
        PowerNotice::Low(_) => hsla(t.color.warn),
        PowerNotice::Charging(_) => hsla(t.color.good),
        PowerNotice::OnBattery(_) => hsla(t.color.text_primary),
    };
    let glyph = if matches!(notice, PowerNotice::Charging(_)) { glyph::BATTERY_CHARGING } else { glyph::BATTERY };
    base.child(icon(glyph, 17., tint))
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .child(notice.label()),
        )
        .child(
            mono(t)
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_secondary))
                .child(format!("{}%", notice.percent())),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_only_when_nobody_else_does() {
        let keys = VolumeChange { volume: 0.4, muted: false, from_helios: false };
        assert!(should_show(&keys, false, false, false));
        assert!(!should_show(&VolumeChange { from_helios: true, ..keys }, false, false, false), "own slider");
        assert!(!should_show(&keys, true, false, false), "Control Center open");
        assert!(!should_show(&keys, false, true, false), "Explorer draws its flyout");
        assert!(!should_show(&keys, false, false, true), "desktop covered");
    }

    #[test]
    fn power_notices_yield_to_the_taskbar_and_warnings_beat_the_control_center() {
        assert!(should_show_power(PowerNotice::Charging(40), false, false, false));
        assert!(!should_show_power(PowerNotice::Charging(40), true, false, false), "the Control Center shows it");
        assert!(should_show_power(PowerNotice::Low(20), true, false, false), "a warning is always worth it");
        assert!(!should_show_power(PowerNotice::Critical(9), false, true, false), "Explorer's taskbar is up");
        assert!(!should_show_power(PowerNotice::Low(20), false, false, true), "desktop covered");
    }
}
