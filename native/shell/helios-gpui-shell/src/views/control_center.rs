//! The Control Center: a Layer 2 popover under the top bar's status cluster, like the macOS one. Toggles for
//! Wi-Fi, Bluetooth, the Helios window mode and G-Helper, sliders for sound and the built-in display's brightness,
//! and one-click links into Windows Settings.
//!
//! System values are read on background threads each time it opens (`crate::quick`), painted from the last known
//! values meanwhile, and changed optimistically: a slider moves at once and the system catches up.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AccessibleAction, Anchor as Corner, Animation, AnimationExt, Context, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, Orientation, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, anchored, deferred, div, ease_out_quint, point, px,
};

use super::widgets::tooltip;
use crate::quick::{self, Audio, Battery, SEGMENTS, VolumeChange};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, chip_hover, glyph, hsla, icon, mono, popover_surface, theme};
use crate::win32;

pub const WIDTH: f32 = 348.;
/// The width inside the panel's 12 px padding and 1 px border.
const INNER: f32 = WIDTH - 2. * 12. - 2.;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Generations {
    refresh: u64,
    edit: u64,
}

impl Generations {
    fn begin_refresh(&mut self, writing: bool) -> Option<Self> {
        self.refresh += 1;
        // A read started during a write could return the old device state even after that write finishes.
        (!writing).then_some(*self)
    }
}

struct Writes<T> {
    active: bool,
    pending: VecDeque<T>,
}

impl<T> Default for Writes<T> {
    fn default() -> Self {
        Self { active: false, pending: VecDeque::new() }
    }
}

enum AudioEdit {
    Volume(f32),
    Mute(bool),
}

impl AudioEdit {
    fn apply(self) -> Option<Audio> {
        match self {
            Self::Volume(volume) => quick::set_volume(volume),
            Self::Mute(muted) => quick::set_muted(muted),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VolumeEventAction {
    Apply,
    DeferSync,
    Ignore,
}

fn volume_event_action(change: VolumeChange, writing: bool) -> VolumeEventAction {
    if !writing {
        VolumeEventAction::Apply
    } else if !change.from_helios {
        VolumeEventAction::DeferSync
    } else {
        VolumeEventAction::Ignore
    }
}

pub struct ControlCenter {
    store: Entity<Store>,
    focus: FocusHandle,
    trigger: FocusHandle,
    open: bool,
    /// When it last closed: a click on the trigger that closed it (as a click outside) must not reopen it.
    closed_at: Option<Instant>,
    audio: Option<Audio>,
    confirmed_audio: Option<Audio>,
    audio_unconfirmed: bool,
    audio_generation: Generations,
    audio_writes: Writes<AudioEdit>,
    /// An external volume or mute change arrived while our own audio writes were in flight; reconcile when drained.
    audio_sync_needed: bool,
    bluetooth: Option<bool>,
    bluetooth_generation: Generations,
    bluetooth_busy: bool,
    battery: Option<Battery>,
    brightness: Option<u8>,
    brightness_generation: Generations,
    brightness_writes: Writes<u8>,
    g_helper: Option<PathBuf>,
    /// Counts openings, so each one plays the entrance once.
    opened: u64,
    /// Opened from elsewhere (the dock): take keyboard focus at the next paint.
    focus_pending: bool,
    _subscriptions: Vec<Subscription>,
}

impl ControlCenter {
    pub fn new(store: Entity<Store>, trigger: FocusHandle, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, _, event, cx| {
                if matches!(event, StoreEvent::ResetView | StoreEvent::Drawer) && this.open {
                    this.set_open(false, cx);
                } else if *event == StoreEvent::Windowed && this.open {
                    cx.notify();
                } else if *event == StoreEvent::OpenControlCenter && !this.open {
                    this.set_open(true, cx);
                    this.focus_pending = true;
                    this.refresh(cx);
                } else if *event == StoreEvent::Volume && this.open {
                    // Volume keys or another app moved the volume: follow it live, or reconcile once queued writes finish.
                    if let Some(change) = this.store.read(cx).last_volume {
                        match volume_event_action(change, this.audio_writes.active) {
                            VolumeEventAction::Apply => this.apply_volume_change(change, cx),
                            VolumeEventAction::DeferSync => this.audio_sync_needed = true,
                            VolumeEventAction::Ignore => {}
                        }
                    }
                }
            }),
        ];
        // `HELIOS_SHELL_OPEN=control-center` opens it at start, for screenshots and checks.
        let open_at_start = std::env::var("HELIOS_SHELL_OPEN").is_ok_and(|v| v == "control-center");
        let mut center = Self {
            store,
            focus: cx.focus_handle(),
            trigger,
            open: false,
            closed_at: None,
            audio: None,
            confirmed_audio: None,
            audio_unconfirmed: false,
            audio_generation: Generations::default(),
            audio_writes: Writes::default(),
            audio_sync_needed: false,
            bluetooth: None,
            bluetooth_generation: Generations::default(),
            bluetooth_busy: false,
            battery: quick::battery(),
            brightness: None,
            brightness_generation: Generations::default(),
            brightness_writes: Writes::default(),
            g_helper: None,
            opened: 0,
            focus_pending: false,
            _subscriptions: subscriptions,
        };
        if open_at_start {
            center.set_open(true, cx);
            center.refresh(cx);
        }
        center
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(cx);
            window.focus(&self.trigger, cx);
        } else if self.closed_at.is_none_or(|at| at.elapsed() > Duration::from_millis(250)) {
            self.set_open(true, cx);
            window.focus(&self.focus, cx);
            self.refresh(cx);
            cx.notify();
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.set_open(false, cx);
            self.closed_at = Some(Instant::now());
        }
    }

    /// The one place the open state changes, so the store (and with it the volume OSD) always knows.
    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        if open {
            self.opened += 1;
        }
        self.store.update(cx, |store, _| store.set_control_center_open(open));
        cx.notify();
    }

    fn apply_volume_change(&mut self, change: VolumeChange, cx: &mut Context<Self>) {
        let audio = Some(Audio { volume: change.volume, muted: change.muted });
        self.confirmed_audio = audio;
        self.audio_unconfirmed = false;
        if self.audio != audio {
            self.audio = audio;
            cx.notify();
        }
    }

    /// Reads every system value again, each on its own worker so a slow one (WMI brightness) never holds up the
    /// others.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.battery = quick::battery();
        self.refresh_audio(cx);
        if let Some(generation) = self.bluetooth_generation.begin_refresh(self.bluetooth_busy) {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let bluetooth = executor.spawn(async { quick::bluetooth() }).await;
                let _ = this.update(cx, |this, cx| {
                    if this.bluetooth_generation == generation {
                        this.bluetooth = bluetooth;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        if let Some(generation) = self.brightness_generation.begin_refresh(self.brightness_writes.active) {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let brightness = executor.spawn(async { quick::brightness() }).await;
                let _ = this.update(cx, |this, cx| {
                    if this.brightness_generation == generation {
                        this.brightness = brightness;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        let targets: Vec<String> = self.store.read(cx).apps.iter().filter_map(|app| app.target.clone()).collect();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let found = executor.spawn(async move { quick::find_g_helper(&targets) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.g_helper != found {
                    this.g_helper = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh_audio(&mut self, cx: &mut Context<Self>) {
        if let Some(generation) = self.audio_generation.begin_refresh(self.audio_writes.active) {
            let executor = cx.background_executor().clone();
            cx.spawn(async move |this, cx| {
                let audio = executor.spawn(async { quick::audio() }).await;
                let _ = this.update(cx, |this, cx| {
                    if this.audio_generation == generation {
                        if let Some(audio) = audio {
                            this.audio = Some(audio);
                            this.confirmed_audio = Some(audio);
                            this.audio_unconfirmed = false;
                        } else if !this.audio_unconfirmed {
                            this.audio = None;
                            this.confirmed_audio = None;
                        } else {
                            this.audio = this.confirmed_audio;
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn finish_audio_writes(&mut self, confirmed: Option<Audio>, cx: &mut Context<Self>) {
        self.audio_unconfirmed = confirmed.is_none();
        if let Some(audio) = confirmed {
            self.audio = Some(audio);
            self.confirmed_audio = Some(audio);
        } else {
            self.audio = self.confirmed_audio;
            self.refresh_audio(cx);
        }
        if std::mem::take(&mut self.audio_sync_needed) && self.open {
            if let Some(change) = self.store.read(cx).last_volume.filter(|change| !change.from_helios) {
                self.apply_volume_change(change, cx);
            }
            self.refresh_audio(cx);
        }
    }

    /// Runs one writer per queue. Only the UI thread touches pending edits, so finishing a write and
    /// choosing the next one cannot race a new submission.
    fn queue_write<T: Send + 'static, R: Send + 'static>(
        &mut self,
        value: T,
        queue: fn(&mut Self) -> &mut Writes<T>,
        apply: fn(T) -> R,
        finish: fn(&mut Self, R, &mut Context<Self>),
        latest_only: bool,
        cx: &mut Context<Self>,
    ) {
        let writes = queue(self);
        if writes.active {
            if latest_only {
                writes.pending.clear();
            }
            writes.pending.push_back(value);
            return;
        }
        writes.active = true;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut value = value;
            loop {
                let result = executor.spawn(async move { apply(value) }).await;
                let next = this.update(cx, |this, cx| {
                    let writes = queue(this);
                    let next = writes.pending.pop_front();
                    writes.active = next.is_some();
                    if next.is_none() {
                        finish(this, result, cx);
                        cx.notify();
                    }
                    next
                });
                let Ok(Some(next)) = next else { break };
                value = next;
            }
        })
        .detach();
    }

    fn set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        let Some(audio) = self.audio.as_mut() else { return };
        if audio.volume == volume && !audio.muted && !self.audio_unconfirmed {
            return;
        }
        audio.volume = volume;
        if volume > 0. {
            audio.muted = false;
        }
        self.audio_generation.edit += 1;
        self.queue_write(
            AudioEdit::Volume(volume),
            |this| &mut this.audio_writes,
            AudioEdit::apply,
            Self::finish_audio_writes,
            false,
            cx,
        );
        cx.notify();
    }

    fn toggle_mute(&mut self, cx: &mut Context<Self>) {
        let Some(audio) = self.audio.as_mut() else { return };
        audio.muted = !audio.muted;
        let muted = audio.muted;
        self.audio_generation.edit += 1;
        self.queue_write(
            AudioEdit::Mute(muted),
            |this| &mut this.audio_writes,
            AudioEdit::apply,
            Self::finish_audio_writes,
            false,
            cx,
        );
        cx.notify();
    }

    fn set_brightness(&mut self, value: f32, cx: &mut Context<Self>) {
        let percent = (value * 100.).round() as u8;
        if self.brightness == Some(percent) || self.brightness.is_none() {
            return;
        }
        self.brightness = Some(percent);
        self.brightness_generation.edit += 1;
        self.queue_write(percent, |this| &mut this.brightness_writes, quick::set_brightness, |_, (), _| {}, true, cx);
        cx.notify();
    }

    fn toggle_bluetooth(&mut self, cx: &mut Context<Self>) {
        let Some(on) = self.bluetooth else {
            let _ = win32::shell_open("ms-settings:bluetooth", None, None, None);
            return;
        };
        if self.bluetooth_busy {
            return;
        }
        self.bluetooth_generation.edit += 1;
        self.bluetooth_busy = true;
        self.bluetooth = Some(!on);
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let state = executor.spawn(async move { quick::set_bluetooth(!on) }).await;
            let _ = this.update(cx, |this, cx| {
                this.bluetooth_busy = false;
                this.bluetooth = state.or(Some(on));
                cx.notify();
            });
        })
        .detach();
    }
}

/// A toggle tile: an icon well, a label and a state line. `active` fills the well with the accent.
fn tile(
    t: &helios_theme::Theme,
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    state: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    let accent = hsla(t.color.accent);
    div()
        .id(id)
        .tab_index(0)
        .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
        .w(px((INNER - 8.) / 2.))
        .h(px(52.))
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(t.metrics.control_radius + 2.))
        .bg(gpui::white().opacity(0.04))
        .border_1()
        .border_color(hsla(t.color.hairline))
        .cursor_pointer()
        .hover(chip_hover(t))
        .child(
            div()
                .flex_none()
                .size(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(if active { accent } else { gpui::white().opacity(0.08) })
                .child(icon(glyph, 14., if active { hsla(t.color.text_primary) } else { hsla(t.color.text_body) })),
        )
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(px(t.type_scale.label))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.color.text_primary))
                        .child(label),
                )
                .child(
                    div().truncate().text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child(state.into()),
                ),
        )
}

/// A segmented slider: click or drag across the segments. `on_set` gets the new value (0–1).
fn slider(
    t: &helios_theme::Theme,
    id: &'static str,
    label: &'static str,
    value: f32,
    value_text: impl Into<SharedString>,
    dimmed: bool,
    on_set: impl Fn(f32, &mut Window, &mut gpui::App) + Clone + 'static,
) -> impl IntoElement {
    let lit = quick::lit_segments(value);
    let on = if dimmed { hsla(t.color.text_secondary) } else { hsla(t.color.text_primary) };
    let set_key = on_set.clone();
    let set_inc = on_set.clone();
    let set_dec = on_set.clone();
    let set_val = on_set.clone();
    div()
        .id(id)
        .tab_index(0)
        .role(Role::Slider)
        .aria_label(label)
        .aria_orientation(Orientation::Horizontal)
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .aria_numeric_value_step(5.)
        .aria_numeric_value(f64::from((value * 100.).round()))
        .aria_value(value_text)
        .focus_visible(|s| s.border_1().border_color(hsla(t.color.accent_bright)))
        .on_key_down(move |event, window, cx| {
            let next = match event.keystroke.key.as_str() {
                "left" | "down" => value - 0.05,
                "right" | "up" => value + 0.05,
                "home" => 0.,
                "end" => 1.,
                _ => return,
            };
            cx.stop_propagation();
            set_key(next.clamp(0., 1.), window, cx);
        })
        .on_a11y_action(AccessibleAction::Increment, move |_, window, cx| {
            set_inc((value + 0.05).clamp(0., 1.), window, cx);
        })
        .on_a11y_action(AccessibleAction::Decrement, move |_, window, cx| {
            set_dec((value - 0.05).clamp(0., 1.), window, cx);
        })
        .on_a11y_action(AccessibleAction::SetValue, move |data, window, cx| {
            if let Some(level) = data.and_then(parse_slider_percent) {
                set_val(level, window, cx);
            }
        })
        .flex_1()
        .h(px(24.))
        .mx(px(-1.))
        .flex()
        .items_center()
        .children((0..SEGMENTS).map(move |index| {
            let set_down = on_set.clone();
            let set_drag = on_set.clone();
            let value = quick::segment_value(index);
            div()
                .id(ElementId::NamedInteger(id.into(), index as u64))
                .flex_1()
                .h_full()
                .px(px(1.))
                .flex()
                .items_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| set_down(value, window, cx))
                .on_mouse_move(move |event, window, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        set_drag(value, window, cx);
                    }
                })
                .child(div().w_full().h(px(6.)).rounded(px(2.)).bg(if index < lit {
                    on
                } else {
                    gpui::white().opacity(0.10)
                }))
        }))
}

/// A Settings shortcut: icon over a short label.
fn link(
    t: &helios_theme::Theme,
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    target: &'static str,
) -> impl IntoElement {
    div()
        .id(id)
        .tab_index(0)
        .focus_visible(|s| s.border_1().border_color(hsla(t.color.accent_bright)))
        .w(px((INNER - 12.) / 3.))
        .h(px(52.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .rounded(px(t.metrics.control_radius))
        .cursor_pointer()
        .hover(|s| s.bg(gpui::white().opacity(0.06)))
        .tooltip(tooltip(format!("Open {label} settings")))
        .on_click(move |_, _, _| {
            let _ = win32::shell_open(target, None, None, None);
        })
        .child(icon(glyph, 15., hsla(t.color.text_body)))
        .child(div().text_size(px(11.)).text_color(hsla(t.color.text_body)).child(label))
}

fn section(t: &helios_theme::Theme) -> gpui::Div {
    div()
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .rounded(px(t.metrics.control_radius + 4.))
        .bg(gpui::white().opacity(0.03))
        .border_1()
        .border_color(hsla(t.color.hairline))
}

impl Render for ControlCenter {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        if std::mem::take(&mut self.focus_pending) {
            window.focus(&self.focus, cx);
        }
        let t = theme(cx);
        let windowed = self.store.read(cx).state.windowed;
        let entity = cx.entity();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(t.type_scale.body))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.text_primary))
                    .child("Control Center"),
            )
            .children(self.battery.map(|battery| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon(
                        if battery.charging { glyph::BATTERY_CHARGING } else { glyph::BATTERY },
                        15.,
                        hsla(if battery.percent <= 15 && !battery.charging { t.color.warn } else { t.color.text_body }),
                    ))
                    .child(
                        mono(&t)
                            .text_size(px(t.type_scale.label))
                            .text_color(hsla(t.color.text_body))
                            .child(format!("{} %", battery.percent)),
                    )
            }));

        let bluetooth_state = match (self.bluetooth, self.bluetooth_busy) {
            (_, true) => "Switching…",
            (Some(true), _) => "On",
            (Some(false), _) => "Off",
            (None, _) => "Settings",
        };
        let toggle_bluetooth = entity.clone();
        let toggle_window = self.store.clone();
        let mut tiles = vec![
            tile(&t, "cc-wifi", glyph::WIFI, "Wi-Fi", "Networks", false)
                .tooltip(tooltip("Choose a network"))
                .on_click(|_, _, _| {
                    let _ = win32::shell_open("ms-availablenetworks:", None, None, None);
                })
                .into_any_element(),
            tile(&t, "cc-bluetooth", glyph::BLUETOOTH, "Bluetooth", bluetooth_state, self.bluetooth == Some(true))
                .on_click(move |_, _, cx| toggle_bluetooth.update(cx, |this, cx| this.toggle_bluetooth(cx)))
                .into_any_element(),
            tile(
                &t,
                "cc-window",
                if windowed { glyph::FULL_SCREEN } else { glyph::WINDOWED },
                "Desktop view",
                if windowed { "Windowed" } else { "Full screen" },
                !windowed,
            )
            .on_click(move |_, window, cx| toggle_window.update(cx, |store, cx| store.toggle_windowed(window, cx)))
            .into_any_element(),
        ];
        match self.g_helper.clone() {
            Some(path) => tiles.push(
                tile(&t, "cc-g-helper", glyph::GAUGE, "G-Helper", "Fans, power, GPU", false)
                    .tooltip(tooltip(path.display().to_string()))
                    .on_click(move |_, _, _| {
                        let _ = quick::open_g_helper(&path);
                    })
                    .into_any_element(),
            ),
            None => tiles.push(
                tile(&t, "cc-power", glyph::BATTERY, "Power", "Battery and sleep", false)
                    .on_click(|_, _, _| {
                        let _ = win32::shell_open("ms-settings:powersleep", None, None, None);
                    })
                    .into_any_element(),
            ),
        }

        let mut sliders = section(&t);
        if self.audio_unconfirmed {
            sliders = sliders.child(
                div().text_size(px(11.)).text_color(hsla(t.color.warn)).child("Could not confirm audio settings."),
            );
        }
        if let Some(audio) = self.audio {
            let mute = entity.clone();
            let set = entity.clone();
            let volume_text = if audio.muted {
                format!("{:.0}%, muted", audio.volume * 100.)
            } else {
                format!("{:.0}%", audio.volume * 100.)
            };
            sliders = sliders.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("cc-mute")
                            .tab_index(0)
                            .focus_visible(|s| s.border_1().border_color(hsla(t.color.accent_bright)))
                            .flex_none()
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(t.metrics.control_radius))
                            .cursor_pointer()
                            .hover(|s| s.bg(gpui::white().opacity(0.08)))
                            .tooltip(tooltip(if audio.muted { "Unmute" } else { "Mute" }))
                            .on_click(move |_, _, cx| mute.update(cx, |this, cx| this.toggle_mute(cx)))
                            .child(icon(
                                if audio.muted { glyph::MUTED } else { glyph::VOLUME },
                                15.,
                                hsla(t.color.text_body),
                            )),
                    )
                    .child(slider(
                        &t,
                        "cc-volume",
                        "Volume",
                        audio.volume,
                        volume_text,
                        audio.muted,
                        move |value, _, cx| {
                            set.update(cx, |this, cx| this.set_volume(value, cx));
                        },
                    ))
                    .child(
                        mono(&t)
                            .w(px(34.))
                            .flex_none()
                            .text_right()
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child(if audio.muted {
                                "mute".to_string()
                            } else {
                                format!("{:.0}", audio.volume * 100.)
                            }),
                    ),
            );
        }
        if let Some(percent) = self.brightness {
            let set = entity.clone();
            sliders = sliders.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_none().size(px(26.)).flex().items_center().justify_center().child(icon(
                        glyph::BRIGHTNESS,
                        15.,
                        hsla(t.color.text_body),
                    )))
                    .child(slider(
                        &t,
                        "cc-brightness",
                        "Brightness",
                        f32::from(percent) / 100.,
                        format!("{percent}%"),
                        false,
                        move |value, _, cx| {
                            set.update(cx, |this, cx| this.set_brightness(value, cx));
                        },
                    ))
                    .child(
                        mono(&t)
                            .w(px(34.))
                            .flex_none()
                            .text_right()
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child(percent.to_string()),
                    ),
            );
        }
        let has_sliders = self.audio.is_some() || self.brightness.is_some();

        let hub_store = self.store.clone();
        let links = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(link(&t, "cc-settings", glyph::SETTINGS, "Settings", "ms-settings:"))
            .child(link(&t, "cc-display", glyph::MONITOR, "Display", "ms-settings:display"))
            .child(link(&t, "cc-sound", glyph::VOLUME, "Sound", "ms-settings:sound"))
            .child(link(&t, "cc-devices", glyph::BLUETOOTH, "Devices", "ms-settings:bluetooth"))
            .child(link(&t, "cc-battery", glyph::BATTERY, "Power", "ms-settings:powersleep"))
            .child(link(&t, "cc-network", glyph::WIFI, "Network", "ms-settings:network"))
            .child(link(&t, "cc-personalize", glyph::PALETTE, "Personalize", "ms-settings:personalization"))
            .child(link(&t, "cc-apps", glyph::ALL_APPS, "Apps", "ms-settings:appsfeatures"))
            .child(
                div()
                    .id("cc-helios")
                    .tab_index(0)
                    .focus_visible(|s| s.border_1().border_color(hsla(t.color.accent_bright)))
                    .w(px((INNER - 12.) / 3.))
                    .h(px(52.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .rounded(px(t.metrics.control_radius))
                    .cursor_pointer()
                    .hover(|s| s.bg(gpui::white().opacity(0.06)))
                    .tooltip(tooltip("Open Settings in the Helios hub"))
                    .on_click(move |_, _, cx| hub_store.update(cx, |store, cx| store.open_settings(None, cx)))
                    .child(icon(glyph::LOGO, 15., hsla(t.color.accent_bright)))
                    .child(div().text_size(px(11.)).text_color(hsla(t.color.text_body)).child("Helios")),
            );

        let close_outside = entity.clone();
        let close_escape = entity.clone();
        let viewport = window.viewport_size();
        let m = &t.metrics;
        deferred(
            anchored()
                .anchor(Corner::TopRight)
                .position(point(viewport.width - px(m.margin_x - 8.), px(m.top_bar_height + 6.)))
                .snap_to_window_with_margin(px(8.))
                .child(
                    popover_surface(&t)
                        .id("control-center")
                        .track_focus(&self.focus)
                        .tab_group()
                        .occlude()
                        .w(px(WIDTH))
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .on_action(move |_: &crate::CloseOverlay, window, cx| {
                            cx.stop_propagation();
                            close_escape.update(cx, |this, cx| {
                                this.close(cx);
                                window.focus(&this.trigger, cx);
                            });
                        })
                        .on_mouse_down_out(move |_, _, cx| close_outside.update(cx, |this, cx| this.close(cx)))
                        .child(header)
                        .child(div().flex().flex_wrap().gap(px(8.)).children(tiles))
                        .when(has_sliders, |this| this.child(sliders))
                        .child(div().h(px(1.)).bg(hsla(t.color.divider)))
                        .child(links)
                        // Drops in from the status cluster: a short fade and an 8 px slide, once per opening.
                        .with_animation(
                            ElementId::NamedInteger("control-center-enter".into(), self.opened),
                            Animation::new(Duration::from_millis(if win32::animations_enabled() { 180 } else { 1 }))
                                .with_easing(ease_out_quint()),
                            |panel, delta| panel.opacity(delta).mt(px(-8. * (1. - delta))),
                        ),
                ),
        )
        .with_priority(2)
        .into_any_element()
    }
}
fn parse_slider_percent(data: &gpui::accesskit::ActionData) -> Option<f32> {
    match data {
        gpui::accesskit::ActionData::NumericValue(percent) if percent.is_finite() => {
            Some(((*percent as f32) / 100.).clamp(0., 1.))
        }
        gpui::accesskit::ActionData::Value(text) => {
            let value = text.trim().trim_end_matches('%').trim().parse::<f32>().ok()?;
            value.is_finite().then_some((value / 100.).clamp(0., 1.))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::accesskit::ActionData;

    #[test]
    fn generations_skip_refresh_while_writing_and_invalidate_on_edit() {
        let mut generations = Generations::default();
        assert_eq!(generations.begin_refresh(true), None);
        let first = generations.begin_refresh(false).expect("refresh starts when idle");
        generations.edit += 1;
        assert_ne!(generations, first, "local edit supersedes in-flight refresh");
    }

    #[test]
    fn external_volume_changes_during_writes_are_deferred_for_reconciliation() {
        let external = VolumeChange { volume: 0.8, muted: false, from_helios: false };
        let own = VolumeChange { volume: 0.4, muted: false, from_helios: true };
        assert_eq!(volume_event_action(external, false), VolumeEventAction::Apply);
        assert_eq!(volume_event_action(external, true), VolumeEventAction::DeferSync);
        assert_eq!(volume_event_action(own, true), VolumeEventAction::Ignore);
    }

    #[test]
    fn slider_a11y_set_value_parses_numeric_and_string_percentages() {
        assert_eq!(parse_slider_percent(&ActionData::NumericValue(75.0)), Some(0.75));
        assert_eq!(parse_slider_percent(&ActionData::NumericValue(140.0)), Some(1.0));
        assert_eq!(parse_slider_percent(&ActionData::Value("75".into())), Some(0.75));
        assert_eq!(parse_slider_percent(&ActionData::Value(" 40% ".into())), Some(0.4));
        assert_eq!(parse_slider_percent(&ActionData::Value("not-a-number".into())), None);
        assert_eq!(parse_slider_percent(&ActionData::Value("NaN".into())), None);
    }
}
