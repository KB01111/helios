//! The Control Center: a Layer 2 popover under the top bar's status cluster, like the macOS one. Toggles for
//! Wi-Fi, Bluetooth, the Helios window mode and G-Helper, sliders for sound and the built-in display's brightness,
//! and one-click links into Windows Settings.
//!
//! System values are read on background threads each time it opens (`crate::quick`), painted from the last known
//! values meanwhile, and changed optimistically: a slider moves at once and the system catches up.
//!
//! Keyboard: every tile, slider and link is a focus stop. Tab and Shift+Tab cycle inside the panel, the arrow keys
//! move between controls and change a focused slider by one segment (Home/End: off/full, Page Up/Down: four
//! segments), Enter or Space presses the focused tile, and Escape closes the panel and gives focus back to where
//! it came from (the app Quick Access was summoned from, when that is how it opened).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AccessibleAction, Anchor as Corner, Context, ElementId, Entity, FocusHandle, FontWeight, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, Orientation, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Toggled, Window, anchored, deferred, div, img, point, px,
};

use super::widgets::tooltip;
use crate::quick::{self, Audio, Battery, SEGMENTS, VolumeChange};
use crate::store::{ControlCenterFocus, Store, StoreEvent};
use crate::theme::{ThemeGlobal, bar_theme, chip_hover, glyph, hsla, icon, mono, popover_surface};

/// One keyboard stop in the panel, in Tab order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    WiFi,
    Bluetooth,
    Window,
    /// G-Helper, or the Power settings tile when there is no G-Helper.
    Power,
    Microphone,
    Tiling,
    /// The Wi-Fi panel (open from the Wi-Fi tile): its on/off switch, the networks, and Windows' own list.
    WifiRadio,
    Network(u8),
    WifiMore,
    Mute,
    Volume,
    /// The output row, which opens the list of outputs.
    Output,
    /// One output in the open list.
    Device(u8),
    Brightness,
    Link(u8),
    /// The app volume row, which opens the per-app list.
    Apps,
    /// One app's mute button and slider in the open list.
    AppMute(u8),
    AppLevel(u8),
    /// The Bluetooth panel (open from the Bluetooth tile): its on/off switch, the paired devices, and Settings.
    BtRadio,
    BtDevice(u8),
    BtMore,
    /// HDR on the displays (shown when one can show HDR).
    Hdr,
    /// Windows 11's power mode (shown when this Windows has power modes).
    PowerMode,
    AdvancedDisplay,
}

const LINKS: u8 = 9;
/// At most this many outputs are listed.
const DEVICES: u8 = 8;
/// At most this many networks are listed.
const NETWORKS: u8 = 8;
/// At most this many apps are listed under App volume.
const APPS: u8 = 6;
/// At most this many paired Bluetooth devices are listed.
const BT_DEVICES: u8 = 8;

impl Slot {
    fn index(self) -> usize {
        let (devices, networks) = (usize::from(DEVICES), usize::from(NETWORKS));
        match self {
            Self::WiFi => 0,
            Self::Bluetooth => 1,
            Self::Window => 2,
            Self::Power => 3,
            Self::Microphone => 4,
            Self::Tiling => 5,
            Self::WifiRadio => 6,
            Self::Network(i) => 7 + usize::from(i.min(NETWORKS - 1)),
            Self::WifiMore => 7 + networks,
            Self::Mute => 8 + networks,
            Self::Volume => 9 + networks,
            Self::Output => 10 + networks,
            Self::Device(i) => 11 + networks + usize::from(i.min(DEVICES - 1)),
            Self::Brightness => 11 + networks + devices,
            Self::Link(i) => 12 + networks + devices + usize::from(i),
            Self::Apps => 12 + networks + devices + usize::from(LINKS),
            Self::AppMute(i) => 13 + networks + devices + usize::from(LINKS) + usize::from(i.min(APPS - 1)),
            Self::AppLevel(i) => {
                13 + networks + devices + usize::from(LINKS) + usize::from(APPS) + usize::from(i.min(APPS - 1))
            }
            Self::BtRadio => 13 + networks + devices + usize::from(LINKS) + 2 * usize::from(APPS),
            Self::BtDevice(i) => {
                14 + networks
                    + devices
                    + usize::from(LINKS)
                    + 2 * usize::from(APPS)
                    + usize::from(i.min(BT_DEVICES - 1))
            }
            Self::BtMore => {
                14 + networks + devices + usize::from(LINKS) + 2 * usize::from(APPS) + usize::from(BT_DEVICES)
            }
            Self::Hdr => 15 + networks + devices + usize::from(LINKS) + 2 * usize::from(APPS) + usize::from(BT_DEVICES),
            Self::PowerMode => {
                16 + networks + devices + usize::from(LINKS) + 2 * usize::from(APPS) + usize::from(BT_DEVICES)
            }
            Self::AdvancedDisplay => {
                17 + networks + devices + usize::from(LINKS) + 2 * usize::from(APPS) + usize::from(BT_DEVICES)
            }
        }
    }
}

const SLOTS: usize =
    18 + NETWORKS as usize + DEVICES as usize + LINKS as usize + 2 * APPS as usize + BT_DEVICES as usize;

/// The stops that are on screen for the current audio and brightness state, in Tab order. `outputs`: the output row
/// is shown (`Some`), with this many outputs listed under it.
/// `wifi`: the Wi-Fi panel is open (`Some`), listing this many networks. `apps`: the App volume row is shown, with
/// this many apps listed under it. `bluetooth`: the Bluetooth panel is open, listing this many devices. `extra`: the
/// optional tiles shown after Tiling (HDR, power mode).
fn slots(
    extra: &[Slot],
    has_audio: bool,
    has_brightness: bool,
    outputs: Option<usize>,
    wifi: Option<usize>,
    apps: Option<usize>,
    bluetooth: Option<usize>,
) -> Vec<Slot> {
    let mut order = vec![Slot::WiFi, Slot::Bluetooth, Slot::Window, Slot::Power, Slot::Microphone, Slot::Tiling];
    order.extend_from_slice(extra);
    if let Some(listed) = wifi {
        order.push(Slot::WifiRadio);
        order.extend((0..listed.min(usize::from(NETWORKS)) as u8).map(Slot::Network));
        order.push(Slot::WifiMore);
    }
    if let Some(listed) = bluetooth {
        order.push(Slot::BtRadio);
        order.extend((0..listed.min(usize::from(BT_DEVICES)) as u8).map(Slot::BtDevice));
        order.push(Slot::BtMore);
    }
    if has_audio {
        order.extend([Slot::Mute, Slot::Volume]);
        if let Some(listed) = outputs {
            order.push(Slot::Output);
            order.extend((0..listed.min(usize::from(DEVICES)) as u8).map(Slot::Device));
        }
        if let Some(listed) = apps {
            order.push(Slot::Apps);
            for index in 0..listed.min(usize::from(APPS)) as u8 {
                order.extend([Slot::AppMute(index), Slot::AppLevel(index)]);
            }
        }
    }
    if has_brightness {
        order.push(Slot::Brightness);
    }
    order.push(Slot::AdvancedDisplay);
    order.extend((0..LINKS).map(Slot::Link));
    order
}

/// Restores cached audio before resolving `focus_target`, so opening on the Sound command focuses the cached volume
/// slider immediately even before (or if) the async Core Audio read completes.
fn prepare_audio_and_focus(
    audio: &mut Option<Audio>,
    cached: Option<quick::VolumeChange>,
    has_brightness: bool,
    focus_target: &mut Option<Slot>,
) -> Option<Slot> {
    if audio.is_none()
        && let Some(change) = cached
    {
        *audio = Some(Audio { volume: change.volume, muted: change.muted });
    }
    let target = (*focus_target)?;
    if slots(&[], audio.is_some(), has_brightness, None, None, None, None).contains(&target) {
        *focus_target = None;
        Some(target)
    } else {
        None
    }
}

/// The next stop for Tab (`forward`) or Shift+Tab, wrapping; from no stop, the first or the last.
fn cycle(count: usize, current: Option<usize>, forward: bool) -> usize {
    match (current, forward) {
        _ if count == 0 => 0,
        (None, true) => 0,
        (None, false) => count - 1,
        (Some(i), true) => (i + 1) % count,
        (Some(i), false) => (i + count - 1) % count,
    }
}

/// A slider's new value (0–1) for `key`, snapped to the segment grid, or `None` for keys that are not slider keys.
pub(super) fn nudge(value: f32, key: &str) -> Option<f32> {
    let step = 1. / SEGMENTS as f32;
    let snapped = (value.clamp(0., 1.) * SEGMENTS as f32).round() / SEGMENTS as f32;
    let next = match key {
        "right" | "up" => snapped + step,
        "left" | "down" => snapped - step,
        "pageup" => snapped + 4. * step,
        "pagedown" => snapped - 4. * step,
        "home" => 0.,
        "end" => 1.,
        _ => return None,
    };
    Some((next.clamp(0., 1.) * 100.).round() / 100.)
}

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
    ToggleMute,
}

impl AudioEdit {
    fn apply(self) -> Option<Audio> {
        match self {
            Self::Volume(volume) => quick::set_volume(volume),
            Self::ToggleMute => quick::toggle_muted_audio(),
        }
    }
}

/// A per-app volume write: the app's process, whether it is System sounds, and the value.
#[derive(Debug, Clone)]
enum AppEdit {
    Volume(Vec<u32>, bool, f32),
    Mute(Vec<u32>, bool, bool),
}

impl AppEdit {
    fn apply(self) {
        match self {
            Self::Volume(pids, system, level) => crate::mixer::set_volume(&pids, system, level),
            Self::Mute(pids, system, muted) => crate::mixer::set_muted(&pids, system, muted),
        }
    }

    /// Whether this edit makes `other` pointless: the same kind of edit to the same app.
    fn supersedes(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Volume(a, s, _), Self::Volume(b, t, _)) | (Self::Mute(a, s, _), Self::Mute(b, t, _)) => {
                a == b && s == t
            }
            _ => false,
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
    main_window: gpui::AnyWindowHandle,
    panel_bounds: gpui::ScrollHandle,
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
    /// The default microphone is muted; `None` when there is no microphone.
    microphone: Option<bool>,
    microphone_busy: bool,
    microphone_generation: Generations,
    /// HDR on the displays; `None` until read.
    hdr: Option<crate::hdr::State>,
    hdr_busy: bool,
    hdr_generation: Generations,
    /// The power mode; `None` until read, or when this Windows has none.
    power_mode: Option<crate::power_mode::Mode>,
    power_mode_busy: bool,
    power_mode_generation: Generations,
    /// A snapshot of active desktop-source modes, read only on opening the panel (None while reading).
    display_modes: Option<Vec<quick::DisplayMode>>,
    display_generation: Generations,
    /// The outputs Windows can play to, default first.
    outputs: Vec<quick::OutputDevice>,
    outputs_open: bool,
    output_busy: bool,
    output_generation: Generations,
    /// The apps playing (or able to play) on the default speaker.
    apps: Vec<crate::mixer::AppVolume>,
    apps_open: bool,
    apps_generation: Generations,
    /// An app volume write is running; edits made meanwhile wait here, one per app and kind (a drag sends many).
    app_writing: bool,
    app_pending: VecDeque<AppEdit>,
    /// The Bluetooth panel is open.
    bt_open: bool,
    /// The paired devices; `None` until read.
    bt_devices: Option<Vec<crate::bluetooth::Device>>,
    /// The device (its container) being connected or disconnected, until the list shows the change.
    bt_switching: Option<String>,
    /// The Wi-Fi panel is open.
    wifi_open: bool,
    wifi_scan: Option<crate::wifi::Scan>,
    /// The Wi-Fi radio; `None` without one.
    wifi_radio: Option<bool>,
    wifi_busy: bool,
    /// The connection Windows uses for the internet, for the tile.
    wifi_name: Option<String>,
    /// The VPN connections that are up.
    vpns: Vec<String>,
    /// The network being joined, until the list says it is connected.
    joining: Option<String>,
    /// One focus handle per [`Slot`].
    handles: Vec<FocusHandle>,
    /// Where focus was before the panel opened; Escape puts it back.
    previous_focus: Option<FocusHandle>,
    /// Opened from elsewhere (the dock, Quick Access): the control to focus at the next paint that shows it.
    focus_target: Option<Slot>,
    _subscriptions: Vec<Subscription>,
}

impl ControlCenter {
    pub fn new(
        store: Entity<Store>,
        trigger: FocusHandle,
        main_window: gpui::AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_main_host = window.window_handle().window_id() == main_window.window_id();
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe_in(&store, window, move |this, store, event, window, cx| {
                let palette = *event == StoreEvent::Palette && store.read(cx).palette_open;
                if (matches!(event, StoreEvent::ResetView | StoreEvent::Drawer) || palette) && this.open {
                    this.close_restoring_focus(window, cx);
                } else if *event == StoreEvent::Windowed && this.open {
                    cx.notify();
                } else if is_main_host && *event == StoreEvent::OpenControlCenter {
                    let target = match store.read(cx).control_center_focus {
                        ControlCenterFocus::First => Slot::WiFi,
                        ControlCenterFocus::Volume => Slot::Volume,
                    };
                    if !this.open {
                        this.previous_focus = window.focused(cx);
                        this.set_open(true, cx);
                        this.refresh(cx);
                    }
                    this.focus_target = Some(target);
                    cx.notify();
                } else if *event == StoreEvent::Icons && this.open && this.apps_open {
                    // An app's icon for the App volume list arrived.
                    cx.notify();
                } else if *event == StoreEvent::Power && this.open {
                    // The charger or the battery level changed: show the same reading as the top bar.
                    this.battery = this.store.read(cx).battery;
                    cx.notify();
                } else if *event == StoreEvent::Brightness && this.open && !this.brightness_writes.active {
                    // Windows (keys, a sensor, another app) changed the brightness: move the slider with it.
                    let level = store.read(cx).last_brightness;
                    if level.is_some() && this.brightness != level {
                        this.brightness_generation.edit += 1;
                        this.brightness = level;
                        cx.notify();
                    }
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
        // `wifi` opens it with the Wi-Fi panel showing, `apps` with the App volume list, `bluetooth` with the
        // Bluetooth panel.
        let open_with = std::env::var("HELIOS_SHELL_OPEN").unwrap_or_default();
        let open_at_start =
            is_main_host && matches!(open_with.as_str(), "control-center" | "wifi" | "apps" | "bluetooth");
        let mut center = Self {
            main_window,
            store,
            panel_bounds: gpui::ScrollHandle::new(),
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
            microphone: None,
            microphone_busy: false,
            microphone_generation: Generations::default(),
            hdr: None,
            hdr_busy: false,
            hdr_generation: Generations::default(),
            power_mode: None,
            power_mode_busy: false,
            power_mode_generation: Generations::default(),
            display_modes: None,
            display_generation: Generations::default(),
            outputs: Vec::new(),
            outputs_open: false,
            output_busy: false,
            output_generation: Generations::default(),
            apps: Vec::new(),
            apps_open: false,
            apps_generation: Generations::default(),
            app_writing: false,
            app_pending: VecDeque::new(),
            bt_open: false,
            bt_devices: None,
            bt_switching: None,
            wifi_open: false,
            wifi_scan: None,
            wifi_radio: None,
            wifi_busy: false,
            wifi_name: None,
            vpns: Vec::new(),
            joining: None,
            handles: (0..SLOTS).map(|_| cx.focus_handle()).collect(),
            previous_focus: None,
            focus_target: None,
            _subscriptions: subscriptions,
        };
        if open_at_start {
            center.wifi_open = open_with == "wifi";
            center.apps_open = open_with == "apps";
            center.bt_open = open_with == "bluetooth";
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
            self.close_restoring_focus(window, cx);
        } else if self.closed_at.is_none_or(|at| at.elapsed() > Duration::from_millis(250)) {
            self.previous_focus = window.focused(cx).or_else(|| Some(self.trigger.clone()));
            self.set_open(true, cx);
            window.focus(&self.focus, cx);
            self.focus_target = Some(Slot::WiFi);
            self.refresh(cx);
            cx.notify();
        }
    }

    fn handle(&self, slot: Slot) -> &FocusHandle {
        &self.handles[slot.index()]
    }

    /// The optional tiles on screen, in order.
    fn extra_tiles(&self) -> Vec<Slot> {
        let mut extra = Vec::new();
        if self.hdr.is_some_and(crate::hdr::State::supported) {
            extra.push(Slot::Hdr);
        }
        if self.power_mode.is_some() {
            extra.push(Slot::PowerMode);
        }
        extra
    }

    /// The stops that are on screen, in Tab order.
    fn order(&self) -> Vec<Slot> {
        let outputs = (!self.outputs.is_empty()).then_some(if self.outputs_open { self.outputs.len() } else { 0 });
        let wifi = self.wifi_open.then(|| self.listed_networks().len());
        let apps = (!self.apps.is_empty()).then_some(if self.apps_open { self.apps.len() } else { 0 });
        let bluetooth = self.bt_open.then(|| self.listed_bt_devices().len());
        slots(&self.extra_tiles(), self.audio.is_some(), self.brightness.is_some(), outputs, wifi, apps, bluetooth)
    }

    /// The paired devices the Bluetooth panel lists (none while the radio is off).
    fn listed_bt_devices(&self) -> &[crate::bluetooth::Device] {
        match &self.bt_devices {
            Some(list) if self.bluetooth != Some(false) => &list[..list.len().min(usize::from(BT_DEVICES))],
            _ => &[],
        }
    }

    /// The networks the panel lists (none while the radio is off).
    fn listed_networks(&self) -> &[crate::wifi::Network] {
        match &self.wifi_scan {
            Some(crate::wifi::Scan::Networks(list)) if self.wifi_radio != Some(false) => {
                &list[..list.len().min(usize::from(NETWORKS))]
            }
            _ => &[],
        }
    }

    /// Closes the panel and, when focus was inside it, returns focus to where it was before it opened.
    fn close_restoring_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inside = self.focus.contains_focused(window, cx);
        self.close(cx);
        if inside {
            match self.previous_focus.take() {
                Some(previous) => window.focus(&previous, cx),
                None => window.blur(cx),
            }
        }
        self.focus_target = None;
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        let key = keystroke.key.as_str();
        let order = self.order();
        let current = order.iter().position(|slot| self.handle(*slot).is_focused(window));
        let focused = current.map(|index| order[index]);
        let slider = match focused {
            Some(Slot::Volume) => self.audio.map(|audio| (Slot::Volume, audio.volume)),
            Some(Slot::Brightness) => self.brightness.map(|percent| (Slot::Brightness, f32::from(percent) / 100.)),
            Some(Slot::AppLevel(index)) => {
                self.apps.get(usize::from(index)).map(|app| (Slot::AppLevel(index), app.volume))
            }
            _ => None,
        };
        if let Some((slot, value)) = slider
            && let Some(next) = nudge(value, key)
        {
            match slot {
                Slot::Volume => self.set_volume(next, cx),
                Slot::AppLevel(index) => self.set_app_volume(usize::from(index), next, cx),
                _ => self.set_brightness(next, cx),
            }
            cx.stop_propagation();
            return;
        }
        let next = match key {
            "tab" => cycle(order.len(), current, !modifiers.shift),
            "right" | "down" => cycle(order.len(), current, true),
            "left" | "up" => cycle(order.len(), current, false),
            "home" => 0,
            "end" => order.len().saturating_sub(1),
            // Enter and Space are intentionally not intercepted here: gpui-fast synthesizes ClickEvent::Keyboard on
            // focused `.id().track_focus().on_click()` controls (every tile, mute button and link), and handling them
            // again in this bubble-phase parent listener would double-activate the focused control.
            _ => return,
        };
        if let Some(slot) = order.get(next) {
            self.focus_target = None;
            window.focus(self.handle(*slot), cx);
        }
        cx.stop_propagation();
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
        if !open {
            // Never publish a worker completion after this opening has closed.
            self.display_generation.refresh = self.display_generation.refresh.wrapping_add(1);
        }
        if open
            && !self.audio_writes.active
            && let Some(change) = self.store.read(cx).last_volume
        {
            let audio = Some(Audio { volume: change.volume, muted: change.muted });
            self.audio = audio;
            self.confirmed_audio = audio;
            self.audio_unconfirmed = false;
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
        // Windows reports the panel's brightness to the shell (`power.rs`); the WMI read is only for PCs that do not.
        let reported = self.store.read(cx).last_brightness;
        if let Some(level) = reported
            && !self.brightness_writes.active
        {
            self.brightness = Some(level);
        }
        if reported.is_none()
            && let Some(generation) = self.brightness_generation.begin_refresh(self.brightness_writes.active)
        {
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
        self.refresh_microphone(cx);
        self.refresh_display_and_power(cx);
        self.refresh_display_modes(cx);
        self.refresh_outputs(cx);
        self.refresh_apps(cx);
        self.refresh_wifi(false, cx);
        self.refresh_bt_devices(cx);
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

    fn refresh_microphone(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.microphone_generation.begin_refresh(self.microphone_busy) else { return };
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let muted = executor.spawn(async { quick::microphone_muted() }).await;
            let _ = this.update(cx, |this, cx| {
                if this.microphone_generation == generation && this.microphone != muted {
                    this.microphone = muted;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh_outputs(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.output_generation.begin_refresh(self.output_busy) else { return };
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let outputs = executor.spawn(async { quick::output_devices() }).await;
            let _ = this.update(cx, |this, cx| {
                if this.output_generation == generation && this.outputs != outputs {
                    this.outputs = outputs;
                    if this.outputs.len() < 2 {
                        this.outputs_open = false;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh_apps(&mut self, cx: &mut Context<Self>) {
        let Some(generation) = self.apps_generation.begin_refresh(self.app_writing) else { return };
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let apps = executor.spawn(async { crate::mixer::apps() }).await;
            let _ = this.update(cx, |this, cx| {
                if this.apps_generation == generation && this.apps != apps {
                    this.apps = apps;
                    if this.apps.is_empty() {
                        this.apps_open = false;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn set_app_volume(&mut self, index: usize, level: f32, cx: &mut Context<Self>) {
        let Some(app) = self.apps.get_mut(index) else { return };
        app.volume = level;
        if level > 0. {
            app.muted = false;
        }
        let edit = AppEdit::Volume(app.pids.clone(), app.system, level);
        self.write_app(edit, cx);
    }

    fn toggle_app_mute(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(app) = self.apps.get_mut(index) else { return };
        app.muted = !app.muted;
        let edit = AppEdit::Mute(app.pids.clone(), app.system, app.muted);
        self.write_app(edit, cx);
    }

    /// Writes on a worker, one at a time. While one runs, further edits queue; a newer edit of the same kind to the
    /// same app replaces the queued one (a drag sends many).
    fn write_app(&mut self, edit: AppEdit, cx: &mut Context<Self>) {
        self.apps_generation.edit += 1;
        cx.notify();
        if self.app_writing {
            self.app_pending.retain(|queued| !edit.supersedes(queued));
            self.app_pending.push_back(edit);
            return;
        }
        self.app_writing = true;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut next = Some(edit);
            while let Some(edit) = next.take() {
                executor.spawn(async move { edit.apply() }).await;
                next = this.update(cx, |this, _| this.app_pending.pop_front()).ok().flatten();
            }
            let _ = this.update(cx, |this, cx| {
                this.app_writing = false;
                this.refresh_apps(cx);
            });
        })
        .detach();
    }

    /// Reads the radio, the connection name and (with the panel open) the networks. `rescan` asks the adapter for a
    /// fresh scan and reads the list again once it has had time to finish.
    fn refresh_wifi(&mut self, rescan: bool, cx: &mut Context<Self>) {
        let list = self.wifi_open;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let read = |rescan: bool| async move {
                let radio = crate::wifi::radio_on();
                let name = crate::wifi::connection_name();
                let scan = (list && radio != Some(false)).then(|| crate::wifi::networks(rescan));
                (radio, (name, crate::vpn::connected()), scan)
            };
            let (radio, name, scan) = executor.spawn(read(rescan)).await;
            let apply = |this: &mut Self,
                         radio,
                         (name, vpns): (Option<String>, Vec<String>),
                         scan: Option<crate::wifi::Scan>,
                         cx: &mut Context<Self>| {
                this.vpns = vpns;
                if !this.wifi_busy {
                    this.wifi_radio = radio;
                }
                this.wifi_name = name;
                if let Some(scan) = scan {
                    if let crate::wifi::Scan::Networks(list) = &scan
                        && list.iter().any(|n| n.connected && Some(&n.ssid) == this.joining.as_ref())
                    {
                        this.joining = None;
                    }
                    this.wifi_scan = Some(scan);
                }
                cx.notify();
            };
            if this.update(cx, |this, cx| apply(this, radio, name, scan, cx)).is_err() || !rescan {
                return;
            }
            // A scan takes a few seconds; read what it found.
            cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
            let open = this.update(cx, |this, _| this.open && this.wifi_open).unwrap_or(false);
            if open {
                let (radio, name, scan) = executor.spawn(read(false)).await;
                let _ = this.update(cx, |this, cx| apply(this, radio, name, scan, cx));
            }
        })
        .detach();
    }

    fn toggle_wifi_panel(&mut self, cx: &mut Context<Self>) {
        self.wifi_open = !self.wifi_open;
        if self.wifi_open {
            self.bt_open = false;
            self.refresh_wifi(true, cx);
        }
        cx.notify();
    }

    fn toggle_bt_panel(&mut self, cx: &mut Context<Self>) {
        self.bt_open = !self.bt_open;
        if self.bt_open {
            self.wifi_open = false;
            self.refresh_bt_devices(cx);
        }
        cx.notify();
    }

    fn refresh_bt_devices(&mut self, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let devices = executor.spawn(async { crate::bluetooth::devices() }).await;
            let _ = this.update(cx, |this, cx| this.bt_devices_read(devices, cx));
        })
        .detach();
    }

    fn bt_devices_read(&mut self, devices: Vec<crate::bluetooth::Device>, cx: &mut Context<Self>) {
        if self.bt_devices.as_ref() != Some(&devices) {
            self.bt_devices = Some(devices);
            cx.notify();
        }
    }

    /// An audio device connects or disconnects in place; any other device (Windows connects those itself) opens
    /// Bluetooth settings.
    fn bt_device_clicked(&mut self, device: crate::bluetooth::Device, cx: &mut Context<Self>) {
        if !device.audio {
            super::open_windows(&self.store, "ms-settings:bluetooth", cx);
            return;
        }
        if self.bt_switching.is_some() {
            return;
        }
        let connect = !device.connected;
        let container = device.container.clone();
        self.bt_switching = Some(container.clone());
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let asked = {
                let container = container.clone();
                executor.spawn(async move { crate::bluetooth::set_connected(&container, connect) }).await
            };
            // A connection takes a few seconds; look again until it shows (or give up after about 12 s).
            for wait in [1_500, 2_500, 3_000, 5_000] {
                if !asked {
                    break;
                }
                executor.timer(Duration::from_millis(wait)).await;
                let devices = executor.spawn(async { crate::bluetooth::devices() }).await;
                let done = devices.iter().any(|d| d.container == container && d.connected == connect);
                let Ok(()) = this.update(cx, |this, cx| this.bt_devices_read(devices, cx)) else { return };
                if done {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.bt_switching = None;
                if !asked {
                    this.store.update(cx, |store, cx| {
                        store.notice = Some(format!(
                            "Windows did not {} the device. Try Bluetooth settings.",
                            if connect { "connect" } else { "disconnect" }
                        ));
                        cx.emit(crate::store::StoreEvent::Hub);
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_wifi_radio(&mut self, cx: &mut Context<Self>) {
        let Some(on) = self.wifi_radio else {
            super::open_windows(&self.store, "ms-settings:network-wifi", cx);
            return;
        };
        if self.wifi_busy {
            return;
        }
        self.wifi_busy = true;
        self.wifi_radio = Some(!on);
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let state = executor.spawn(async move { crate::wifi::set_radio(!on) }).await;
            let _ = this.update(cx, |this, cx| {
                this.wifi_busy = false;
                this.wifi_radio = state.or(Some(on));
                this.refresh_wifi(state == Some(true), cx);
            });
        })
        .detach();
    }

    /// Joins `network`: with its saved profile from here, or through Windows' own list for a new one (which asks for
    /// the password).
    fn join(&mut self, network: crate::wifi::Network, cx: &mut Context<Self>) {
        if network.connected {
            return;
        }
        let Some(profile) = network.profile.clone() else {
            super::open_windows(&self.store, "ms-availablenetworks:", cx);
            return;
        };
        self.joining = Some(network.ssid.clone());
        let adapter = network.adapter;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result = executor.spawn(async move { crate::wifi::connect(&profile, adapter) }).await;
            let _ = this.update(cx, |this, cx| {
                if result.is_err() {
                    this.joining = None;
                    super::open_windows(&this.store, "ms-availablenetworks:", cx);
                }
                this.refresh_wifi(false, cx);
            });
            // Joining takes a moment: read the list again.
            cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
            let _ = this.update(cx, |this, cx| {
                this.joining = None;
                this.refresh_wifi(false, cx);
            });
        })
        .detach();
    }

    /// Reads HDR and the power mode (quick DisplayConfig and powrprof calls) unless a switch is running.
    fn refresh_display_and_power(&mut self, cx: &mut Context<Self>) {
        let hdr_generation = self.hdr_generation.begin_refresh(self.hdr_busy);
        let power_generation = self.power_mode_generation.begin_refresh(self.power_mode_busy);
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let (hdr, mode) = executor.spawn(async { (crate::hdr::read(), crate::power_mode::read()) }).await;
            let _ = this.update(cx, |this, cx| {
                // A read that started before a switch (or another read) is out of date.
                if hdr_generation == Some(this.hdr_generation) {
                    this.hdr = Some(hdr);
                }
                if power_generation == Some(this.power_mode_generation) {
                    this.power_mode = mode;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The WinRust-inspired display snapshot never changes display modes and has no recurring work.
    fn refresh_display_modes(&mut self, cx: &mut Context<Self>) {
        self.display_modes = None;
        let Some(generation) = self.display_generation.begin_refresh(false) else { return };
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let modes = executor.spawn(async { quick::display_modes() }).await;
            let _ = this.update(cx, |this, cx| {
                if this.open && this.display_generation == generation {
                    this.display_modes = Some(modes);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Turns HDR on (or off when every capable display is in HDR) on all HDR-capable displays.
    fn toggle_hdr(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.hdr.filter(|s| s.supported()) else { return };
        if self.hdr_busy {
            return;
        }
        let enable = !state.all_on();
        self.hdr_generation.edit += 1;
        self.hdr_busy = true;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            // Displays take a moment to switch modes; read back after the switch settles.
            let after = executor
                .spawn(async move {
                    crate::hdr::set(enable);
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    crate::hdr::read()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.hdr_busy = false;
                this.hdr = Some(after);
                cx.notify();
            });
        })
        .detach();
    }

    /// Steps the power mode: Balanced, Performance, Efficiency.
    fn cycle_power_mode(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = self.power_mode else { return };
        if self.power_mode_busy {
            return;
        }
        let next = mode.next();
        self.power_mode_generation.edit += 1;
        self.power_mode_busy = true;
        self.power_mode = Some(next);
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let (written, confirmed) =
                executor.spawn(async move { (crate::power_mode::set(next), crate::power_mode::read()) }).await;
            let _ = this.update(cx, |this, cx| {
                this.power_mode_busy = false;
                // Without a read back, trust the write: Windows took the new mode, or kept the old one.
                this.power_mode = confirmed.or(Some(if written { next } else { mode }));
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_microphone(&mut self, cx: &mut Context<Self>) {
        let Some(muted) = self.microphone else {
            super::open_windows(&self.store, "ms-settings:sound", cx);
            return;
        };
        if self.microphone_busy {
            return;
        }
        self.microphone_generation.edit += 1;
        self.microphone_busy = true;
        self.microphone = Some(!muted);
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let confirmed = executor.spawn(async move { quick::set_microphone_muted(!muted) }).await;
            let _ = this.update(cx, |this, cx| {
                this.microphone_busy = false;
                this.microphone = confirmed.or(Some(muted));
                cx.notify();
            });
        })
        .detach();
    }

    /// Makes `id` the default output for every role (choosing the device already shown as default sets the roles that
    /// may differ). The volume watcher follows the new device on its own; the outputs and the apps, which belong to
    /// the default output, are read again.
    fn choose_output(&mut self, id: String, cx: &mut Context<Self>) {
        if self.output_busy {
            return;
        }
        self.output_generation.edit += 1;
        self.output_busy = true;
        for device in &mut self.outputs {
            device.default = device.id == id;
        }
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let done = executor.spawn(async move { quick::set_default_output(&id) }).await;
            let _ = this.update(cx, |this, cx| {
                this.output_busy = false;
                if !done {
                    // Windows would not switch from here: its own Sound settings can.
                    super::open_windows(&this.store, "ms-settings:sound", cx);
                }
                this.refresh_outputs(cx);
                this.refresh_audio(cx);
                this.refresh_apps(cx);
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
                            if this.focus_target == Some(Slot::Volume) {
                                this.focus_target = Some(Slot::WiFi);
                            }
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
        self.audio_generation.edit += 1;
        self.queue_write(
            AudioEdit::ToggleMute,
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
            super::open_windows(&self.store, "ms-settings:bluetooth", cx);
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
    focus: &FocusHandle,
    glyph: &'static str,
    label: &'static str,
    state: impl Into<SharedString>,
    active: bool,
) -> gpui::Stateful<gpui::Div> {
    let accent = hsla(t.color.accent);
    let ring = hsla(t.color.accent_bright);
    let state = state.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .aria_description(state.clone())
        .track_focus(focus)
        .focus_visible(move |s| s.border_color(ring))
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
                .child(div().truncate().text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child(state)),
        )
}

/// A segmented slider: click or drag across the segments, or use arrow/Page/Home/End keys via [`ControlCenter::on_key`].
/// `on_set` gets the new value (0–1).
#[allow(clippy::too_many_arguments)]
fn slider(
    t: &helios_theme::Theme,
    id: impl Into<SharedString>,
    focus: &FocusHandle,
    label: impl Into<SharedString>,
    value: f32,
    value_text: impl Into<SharedString>,
    dimmed: bool,
    on_set: impl Fn(f32, &mut Window, &mut gpui::App) + Clone + 'static,
) -> impl IntoElement {
    let lit = quick::lit_segments(value);
    let on = if dimmed { hsla(t.color.text_secondary) } else { hsla(t.color.text_primary) };
    let ring = hsla(t.color.accent_bright);
    let set_inc = on_set.clone();
    let set_dec = on_set.clone();
    let set_val = on_set.clone();
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .track_focus(focus)
        .role(Role::Slider)
        .aria_label(label)
        .aria_orientation(Orientation::Horizontal)
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .aria_numeric_value_step(5.)
        .aria_numeric_value(f64::from((value * 100.).round()))
        .aria_value(value_text)
        .px(px(4.))
        .rounded(px(t.metrics.control_radius))
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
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
        .flex()
        .items_center()
        .children((0..SEGMENTS).map(move |index| {
            let set_down = on_set.clone();
            let set_drag = on_set.clone();
            let value = quick::segment_value(index);
            div()
                .id(ElementId::NamedInteger(id.clone(), index as u64))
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
    store: Entity<Store>,
    t: &helios_theme::Theme,
    id: &'static str,
    focus: &FocusHandle,
    glyph: &'static str,
    label: &'static str,
    target: &'static str,
) -> impl IntoElement {
    let ring = hsla(t.color.accent_bright);
    div()
        .id(id)
        .role(Role::Link)
        .aria_label(format!("{label} settings"))
        .track_focus(focus)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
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
        .on_click(move |_, _, cx| {
            super::open_windows(&store, target, cx);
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

impl ControlCenter {
    /// The App volume row and, when open, a mute button (with the app's icon) and a slider per app.
    fn app_rows(&self, mut section: gpui::Div, t: &helios_theme::Theme, cx: &mut Context<Self>) -> gpui::Div {
        let entity = cx.entity();
        let ring = hsla(t.color.accent_bright);
        let open = self.apps_open;
        let playing = self.apps.iter().filter(|app| app.active && !app.system).count();
        let toggle = entity.clone();
        section = section.child(
            div()
                .id("cc-apps")
                .role(Role::Button)
                .aria_label("App volume")
                .aria_expanded(open)
                .track_focus(self.handle(Slot::Apps))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .h(px(28.))
                .px(px(4.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(t.metrics.control_radius))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
                .tooltip(tooltip("Set each app's volume"))
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |this, cx| {
                        this.apps_open = !this.apps_open;
                        if this.apps_open {
                            this.refresh_apps(cx);
                        }
                        cx.notify();
                    })
                })
                .child(div().flex_none().w(px(18.)).flex().justify_center().child(icon(
                    glyph::MIXER,
                    14.,
                    hsla(t.color.text_body),
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(t.type_scale.label))
                        .text_color(hsla(t.color.text_body))
                        .child(match playing {
                            0 => "App volume".to_string(),
                            1 => "App volume · 1 playing".to_string(),
                            n => format!("App volume · {n} playing"),
                        }),
                )
                .child(div().flex_none().child(icon(
                    if open { glyph::TRAY } else { glyph::CHEVRON },
                    13.,
                    hsla(t.color.text_secondary),
                ))),
        );
        if !open {
            return section;
        }
        for (index, app) in self.apps.iter().take(usize::from(APPS)).enumerate() {
            let image = (!app.icon.is_empty())
                .then(|| self.store.update(cx, |store, _| store.icon(&app.icon, &app.icon)))
                .flatten();
            let mute = entity.clone();
            let set = entity.clone();
            let name = app.name.clone();
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pl(px(14.))
                    .child(
                        div()
                            .id(ElementId::NamedInteger("cc-app-mute".into(), index as u64))
                            .role(Role::Switch)
                            .aria_label(format!("Mute {name}"))
                            .aria_toggled(if app.muted { Toggled::True } else { Toggled::False })
                            .track_focus(self.handle(Slot::AppMute(index as u8)))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .focus_visible(move |s| s.border_color(ring))
                            .relative()
                            .flex_none()
                            .size(px(26.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(t.metrics.control_radius))
                            .cursor_pointer()
                            .hover(|s| s.bg(gpui::white().opacity(0.08)))
                            .tooltip(tooltip(if app.muted { format!("Unmute {name}") } else { format!("Mute {name}") }))
                            .on_click(move |_, _, cx| mute.update(cx, |this, cx| this.toggle_app_mute(index, cx)))
                            .child(match image {
                                Some(image) => img(ImageSource::Render(image))
                                    .size(px(16.))
                                    .flex_none()
                                    .when(app.muted, |image| image.opacity(0.35))
                                    .into_any_element(),
                                None => icon(
                                    if app.system { glyph::BELL } else { glyph::MUSIC },
                                    14.,
                                    hsla(if app.muted { t.color.text_secondary } else { t.color.text_body }),
                                )
                                .into_any_element(),
                            })
                            .when(app.muted, |button| {
                                button.child(div().absolute().right(px(1.)).bottom(px(1.)).child(icon(
                                    glyph::MUTED,
                                    10.,
                                    hsla(t.color.text_primary),
                                )))
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .px(px(4.))
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(hsla(if app.active {
                                        t.color.text_body
                                    } else {
                                        t.color.text_secondary
                                    }))
                                    .child(name.clone()),
                            )
                            .child(slider(
                                t,
                                format!("cc-app-{index}"),
                                self.handle(Slot::AppLevel(index as u8)),
                                format!("{name} volume"),
                                app.volume,
                                if app.muted {
                                    format!("{:.0}%, muted", app.volume * 100.)
                                } else {
                                    format!("{:.0}%", app.volume * 100.)
                                },
                                app.muted,
                                move |value, _, cx| set.update(cx, |this, cx| this.set_app_volume(index, value, cx)),
                            )),
                    )
                    .child(
                        mono(t)
                            .w(px(34.))
                            .flex_none()
                            .text_right()
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child(if app.muted { "mute".to_string() } else { format!("{:.0}", app.volume * 100.) }),
                    ),
            );
        }
        section
    }

    fn bt_panel(&self, t: &helios_theme::Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let entity = cx.entity();
        let ring = hsla(t.color.accent_bright);
        let row = |id: ElementId, slot: Slot| {
            div()
                .id(id)
                .track_focus(self.handle(slot))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .h(px(30.))
                .px(px(6.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(t.metrics.control_radius))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
        };
        let label = |text: String, strong: bool| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(t.type_scale.label))
                .text_color(hsla(if strong { t.color.text_primary } else { t.color.text_body }))
                .child(text)
        };
        let quiet = |text: &'static str| {
            div().px(px(6.)).text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child(text)
        };
        let on = self.bluetooth == Some(true);
        let radio = entity.clone();
        let mut panel = section(t).child(
            row("cc-bt-radio".into(), Slot::BtRadio)
                .role(Role::Switch)
                .aria_label("Bluetooth")
                .aria_toggled(match (self.bluetooth_busy, on) {
                    (true, _) => Toggled::Mixed,
                    (false, true) => Toggled::True,
                    (false, false) => Toggled::False,
                })
                .on_click(move |_, _, cx| radio.update(cx, |this, cx| this.toggle_bluetooth(cx)))
                .child(label(if self.bluetooth_busy { "Switching…".into() } else { "Bluetooth".into() }, true))
                .child(
                    div()
                        .w(px(30.))
                        .h(px(16.))
                        .p(px(2.))
                        .flex()
                        .when(on, |track| track.justify_end())
                        .rounded_full()
                        .bg(if on { hsla(t.color.accent) } else { gpui::white().opacity(0.14) })
                        .child(div().size(px(12.)).rounded_full().bg(hsla(t.color.text_primary))),
                ),
        );
        if on {
            match &self.bt_devices {
                None => panel = panel.child(quiet("Looking…")),
                Some(list) if list.is_empty() => panel = panel.child(quiet("No paired devices. Pair one in Settings.")),
                Some(_) => {}
            }
            for (index, device) in self.listed_bt_devices().iter().enumerate() {
                let click = entity.clone();
                let chosen = device.clone();
                let switching = self.bt_switching.as_deref() == Some(device.container.as_str());
                let state = match (switching, device.connected) {
                    (true, true) => "Disconnecting…",
                    (true, false) => "Connecting…",
                    (false, true) => "Connected",
                    (false, false) => "Not connected",
                };
                panel = panel.child(
                    row(ElementId::NamedInteger("cc-bt-device".into(), index as u64), Slot::BtDevice(index as u8))
                        .role(Role::Button)
                        .aria_label(device.name.clone())
                        .aria_description(state)
                        .tooltip(tooltip(match (device.audio, device.connected) {
                            (true, true) => format!("Disconnect {}", device.name),
                            (true, false) => format!("Connect {}", device.name),
                            (false, _) => "Bluetooth settings".to_string(),
                        }))
                        .on_click(move |_, _, cx| {
                            let chosen = chosen.clone();
                            click.update(cx, |this, cx| this.bt_device_clicked(chosen, cx))
                        })
                        .child(icon(
                            if device.audio { glyph::HEADPHONES } else { glyph::BLUETOOTH },
                            14.,
                            hsla(if device.connected { t.color.accent_bright } else { t.color.text_body }),
                        ))
                        .child(label(device.name.clone(), device.connected))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(hsla(if device.connected {
                                    t.color.accent_bright
                                } else {
                                    t.color.text_secondary
                                }))
                                .child(state),
                        ),
                );
            }
        }
        panel
            .child(
                row("cc-bt-more".into(), Slot::BtMore)
                    .role(Role::Link)
                    .aria_label("Bluetooth settings")
                    .on_click({
                        let store = self.store.clone();
                        move |_, _, cx| {
                            super::open_windows(&store, "ms-settings:bluetooth", cx);
                        }
                    })
                    .child(div().flex_none().w(px(14.)).flex().justify_center().child(icon(
                        glyph::CHEVRON,
                        12.,
                        hsla(t.color.text_secondary),
                    )))
                    .child(label("Pair a device and more…".into(), false)),
            )
            .into_any_element()
    }

    fn wifi_panel(&self, t: &helios_theme::Theme, cx: &mut Context<Self>) -> gpui::AnyElement {
        let entity = cx.entity();
        let ring = hsla(t.color.accent_bright);
        let row = |id: ElementId, slot: Slot| {
            div()
                .id(id)
                .track_focus(self.handle(slot))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .h(px(30.))
                .px(px(6.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(t.metrics.control_radius))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
        };
        let label = |text: String, strong: bool| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(t.type_scale.label))
                .text_color(hsla(if strong { t.color.text_primary } else { t.color.text_body }))
                .child(text)
        };
        let on = self.wifi_radio != Some(false);
        let radio = entity.clone();
        let mut panel = section(t).child(
            row("cc-wifi-radio".into(), Slot::WifiRadio)
                .role(Role::Switch)
                .aria_label("Wi-Fi")
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .on_click(move |_, _, cx| radio.update(cx, |this, cx| this.toggle_wifi_radio(cx)))
                .child(label(if self.wifi_busy { "Switching…".into() } else { "Wi-Fi".into() }, true))
                .child(
                    div()
                        .w(px(30.))
                        .h(px(16.))
                        .p(px(2.))
                        .flex()
                        .when(on, |track| track.justify_end())
                        .rounded_full()
                        .bg(if on { hsla(t.color.accent) } else { gpui::white().opacity(0.14) })
                        .child(div().size(px(12.)).rounded_full().bg(hsla(t.color.text_primary))),
                ),
        );
        if on {
            match &self.wifi_scan {
                None => {
                    panel = panel.child(
                        div().px(px(6.)).text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child("Looking…"),
                    )
                }
                Some(crate::wifi::Scan::Denied) => {
                    panel = panel.child(
                        div()
                            .px(px(6.))
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child("Windows lists networks only to apps with location access. Turn on \"Let desktop apps access your location\" in Location settings, or choose below."),
                    )
                }
                Some(crate::wifi::Scan::NoAdapter) => {
                    panel = panel.child(
                        div()
                            .px(px(6.))
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child("This PC has no Wi-Fi adapter."),
                    )
                }
                Some(crate::wifi::Scan::Failed(error)) => {
                    panel = panel.child(
                        div()
                            .px(px(6.))
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child(format!("Windows could not list networks (error {error}). Choose below.")),
                    )
                }
                Some(crate::wifi::Scan::Networks(_)) => {}
            }
            for (index, network) in self.listed_networks().iter().enumerate() {
                let join = entity.clone();
                let chosen = network.clone();
                let joining = self.joining.as_deref() == Some(network.ssid.as_str());
                let state = if network.connected {
                    "Connected"
                } else if joining {
                    "Connecting…"
                } else if network.profile.is_some() {
                    "Saved"
                } else if network.secured {
                    "Secured"
                } else {
                    "Open"
                };
                let signal = match crate::wifi::bars(network.signal) {
                    3 => glyph::WIFI,
                    2 => glyph::WIFI_HIGH,
                    _ => glyph::WIFI_LOW,
                };
                panel = panel.child(
                    row(ElementId::NamedInteger("cc-network".into(), index as u64), Slot::Network(index as u8))
                        .role(Role::Button)
                        .aria_label(network.ssid.clone())
                        .aria_description(format!("{state}, signal {}%", network.signal))
                        .tooltip(tooltip(if network.connected {
                            "Connected".to_string()
                        } else if network.profile.is_some() {
                            format!("Connect to {}", network.ssid)
                        } else {
                            format!("Join {} in Windows' network list", network.ssid)
                        }))
                        .on_click(move |_, _, cx| {
                            let chosen = chosen.clone();
                            join.update(cx, |this, cx| this.join(chosen, cx))
                        })
                        .child(icon(
                            signal,
                            14.,
                            hsla(if network.connected { t.color.accent_bright } else { t.color.text_body }),
                        ))
                        .child(label(network.ssid.clone(), network.connected))
                        .when(network.secured, |row| row.child(icon(glyph::SECURE, 11., hsla(t.color.text_secondary))))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(hsla(if network.connected {
                                    t.color.accent_bright
                                } else {
                                    t.color.text_secondary
                                }))
                                .child(state),
                        ),
                );
            }
        }
        for (index, name) in self.vpns.iter().enumerate() {
            panel = panel.child(
                div()
                    .id(ElementId::NamedInteger("cc-vpn".into(), index as u64))
                    .role(Role::Label)
                    .aria_label(format!("VPN {name}, connected"))
                    .h(px(30.))
                    .px(px(7.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(glyph::SECURE, 14., hsla(t.color.accent_bright)))
                    .child(label(format!("VPN · {name}"), true))
                    .child(
                        div().flex_none().text_size(px(11.)).text_color(hsla(t.color.accent_bright)).child("Connected"),
                    ),
            );
        }
        panel
            .child(
                row("cc-wifi-more".into(), Slot::WifiMore)
                    .role(Role::Link)
                    .aria_label("More networks in Windows")
                    .on_click({
                        let store = self.store.clone();
                        move |_, _, cx| {
                            super::open_windows(&store, "ms-availablenetworks:", cx);
                        }
                    })
                    .child(div().flex_none().w(px(14.)).flex().justify_center().child(icon(
                        glyph::CHEVRON,
                        12.,
                        hsla(t.color.text_secondary),
                    )))
                    .child(label("More networks and VPN…".into(), false)),
            )
            .into_any_element()
    }
}

impl super::bar_popup::Panel for ControlCenter {
    const SIDE: bool = true;
    fn active(&self) -> Option<(&gpui::ScrollHandle, &FocusHandle)> {
        self.open.then_some((&self.panel_bounds, &self.focus))
    }
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.close(cx);
    }
    fn body(&mut self, progress: f32, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.open {
            // Before the first audio read lands, restore the last level Core Audio reported so `focus_target` can land
            // on the volume slider immediately.
            let cached_volume = self.store.read(cx).last_volume;
            if let Some(target) = prepare_audio_and_focus(
                &mut self.audio,
                cached_volume,
                self.brightness.is_some(),
                &mut self.focus_target,
            ) {
                window.focus(&self.handles[target.index()], cx);
            } else if self.focus_target.is_some() && !self.focus.contains_focused(window, cx) {
                // The control is not on screen yet (the first audio read is still running): hold the panel itself.
                window.focus(&self.focus, cx);
            }
        }
        let t = bar_theme(cx);
        let ring = hsla(t.color.accent_bright);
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

        let connected_device = self.listed_bt_devices().iter().find(|d| d.connected).map(|d| d.name.clone());
        let bluetooth_state = match (self.bluetooth, self.bluetooth_busy) {
            (_, true) => "Switching…".to_string(),
            (Some(true), _) => connected_device.unwrap_or_else(|| "On".into()),
            (Some(false), _) => "Off".into(),
            (None, _) => "Settings".into(),
        };
        let toggle_bluetooth = entity.clone();
        let main_window = self.main_window;
        let toggle_window = self.store.clone();
        let mut tiles = vec![
            tile(
                &t,
                "cc-wifi",
                self.handle(Slot::WiFi),
                if self.wifi_radio == Some(false) { glyph::WIFI_OFF } else { glyph::WIFI },
                "Wi-Fi",
                match (self.wifi_radio, &self.wifi_name) {
                    (Some(false), _) => "Off".to_string(),
                    (_, Some(name)) => name.clone(),
                    (_, None) => "Not connected".to_string(),
                },
                self.wifi_radio != Some(false) && self.wifi_name.is_some(),
            )
            .aria_expanded(self.wifi_open)
            .tooltip(tooltip("Networks"))
            .on_click({
                let panel = entity.clone();
                move |_, _, cx| panel.update(cx, |this, cx| this.toggle_wifi_panel(cx))
            })
            .into_any_element(),
            tile(
                &t,
                "cc-bluetooth",
                self.handle(Slot::Bluetooth),
                glyph::BLUETOOTH,
                "Bluetooth",
                bluetooth_state,
                self.bluetooth == Some(true),
            )
            // The tile opens the Bluetooth panel (its switch, the paired devices); with no radio, Settings.
            .aria_expanded(self.bt_open)
            .tooltip(tooltip("Bluetooth devices"))
            .on_click(move |_, _, cx| {
                toggle_bluetooth.update(cx, |this, cx| {
                    if this.bluetooth.is_some() {
                        this.toggle_bt_panel(cx);
                    } else {
                        this.toggle_bluetooth(cx);
                    }
                })
            })
            .into_any_element(),
            tile(
                &t,
                "cc-window",
                self.handle(Slot::Window),
                if windowed { glyph::FULL_SCREEN } else { glyph::WINDOWED },
                "Desktop view",
                if windowed { "Windowed" } else { "Full screen" },
                !windowed,
            )
            .on_click(move |_, _, cx| {
                let _ = main_window.update(cx, |_, window, cx| {
                    toggle_window.update(cx, |store, cx| store.toggle_windowed(window, cx))
                });
            })
            .into_any_element(),
        ];
        match self.g_helper.clone() {
            Some(path) => tiles.push(
                tile(&t, "cc-g-helper", self.handle(Slot::Power), glyph::GAUGE, "G-Helper", "Fans, power, GPU", false)
                    .tooltip(tooltip(path.display().to_string()))
                    .on_click(move |_, _, _| {
                        let _ = quick::open_g_helper(&path);
                    })
                    .into_any_element(),
            ),
            None => tiles.push(
                tile(&t, "cc-power", self.handle(Slot::Power), glyph::BATTERY, "Power", "Battery and sleep", false)
                    .on_click({
                        let store = self.store.clone();
                        move |_, _, cx| {
                            super::open_windows(&store, "ms-settings:powersleep", cx);
                        }
                    })
                    .into_any_element(),
            ),
        }

        let (mic_glyph, mic_state, mic_on) = match (self.microphone, self.microphone_busy) {
            (Some(true), _) => (glyph::MIC_OFF, "Muted", false),
            (Some(false), true) => (glyph::MIC, "Switching…", true),
            (Some(false), false) => (glyph::MIC, "On", true),
            (None, _) => (glyph::MIC_OFF, "No microphone", false),
        };
        let toggle_mic = entity.clone();
        tiles.push(
            tile(&t, "cc-microphone", self.handle(Slot::Microphone), mic_glyph, "Microphone", mic_state, mic_on)
                .when_some(self.microphone, |tile, muted| {
                    tile.role(Role::Switch).aria_toggled(if muted { Toggled::False } else { Toggled::True })
                })
                .tooltip(tooltip(if self.microphone == Some(true) {
                    "Unmute the microphone"
                } else {
                    "Mute the microphone"
                }))
                .on_click(move |_, _, cx| toggle_mic.update(cx, |this, cx| this.toggle_microphone(cx)))
                .into_any_element(),
        );
        let tiling = self.store.read(cx).state.tiling;
        let waiting = self.store.read(cx).tiling_waiting;
        let toggle_tiling = self.store.clone();
        tiles.push(
            tile(
                &t,
                "cc-tiling",
                self.handle(Slot::Tiling),
                glyph::TILING,
                "Tiling",
                if waiting {
                    "Waiting for the hub"
                } else if tiling {
                    "On (Ctrl+Alt+Win)"
                } else {
                    "Off"
                },
                tiling,
            )
            .role(Role::Switch)
            .aria_toggled(if tiling { Toggled::True } else { Toggled::False })
            .tooltip(tooltip("Tile app windows: a main window and a stack"))
            .on_click(move |_, _, cx| toggle_tiling.update(cx, |store, cx| store.toggle_tiling(cx)))
            .into_any_element(),
        );
        if let Some(hdr) = self.hdr.filter(|s| s.supported()) {
            let toggle_hdr = entity.clone();
            tiles.push(
                tile(
                    &t,
                    "cc-hdr",
                    self.handle(Slot::Hdr),
                    glyph::MONITOR,
                    "HDR",
                    if self.hdr_busy { "Switching…" } else { hdr.describe() },
                    hdr.on > 0,
                )
                .role(Role::Switch)
                .aria_toggled(if hdr.all_on() { Toggled::True } else { Toggled::False })
                .tooltip(tooltip("High dynamic range on HDR displays, for games and video"))
                .on_click(move |_, _, cx| toggle_hdr.update(cx, |this, cx| this.toggle_hdr(cx)))
                .into_any_element(),
            );
        }
        if let Some(mode) = self.power_mode {
            let cycle_mode = entity.clone();
            tiles.push(
                tile(
                    &t,
                    "cc-power-mode",
                    self.handle(Slot::PowerMode),
                    glyph::BOLT,
                    "Power mode",
                    mode.label(),
                    mode == crate::power_mode::Mode::Performance,
                )
                .tooltip(tooltip("Balanced, best performance or best power efficiency"))
                .on_click(move |_, _, cx| cycle_mode.update(cx, |this, cx| this.cycle_power_mode(cx)))
                .into_any_element(),
            );
        }

        let wifi_panel = self.wifi_open.then(|| self.wifi_panel(&t, cx));
        let bt_panel = self.bt_open.then(|| self.bt_panel(&t, cx));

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
                            .role(Role::Switch)
                            .aria_label("Mute")
                            .aria_toggled(if audio.muted { Toggled::True } else { Toggled::False })
                            .track_focus(self.handle(Slot::Mute))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .focus_visible(move |s| s.border_color(ring))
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
                        self.handle(Slot::Volume),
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
        if self.audio.is_some() && !self.outputs.is_empty() {
            let current = self.outputs.iter().find(|d| d.default).map(|d| d.name.clone());
            let several = self.outputs.len() > 1;
            let open = self.outputs_open && several;
            let toggle = entity.clone();
            sliders = sliders.child(
                div()
                    .id("cc-output")
                    .role(Role::Button)
                    .aria_label("Output")
                    .aria_description(current.clone().unwrap_or_default())
                    .aria_expanded(open)
                    .track_focus(self.handle(Slot::Output))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |s| s.border_color(ring))
                    .h(px(28.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(t.metrics.control_radius))
                    .cursor_pointer()
                    .hover(|s| s.bg(gpui::white().opacity(0.06)))
                    .tooltip(tooltip(if several { "Choose where sound plays" } else { "Sound settings" }))
                    .on_click(move |_, _, cx| {
                        toggle.update(cx, |this, cx| {
                            if this.outputs.len() > 1 {
                                this.outputs_open = !this.outputs_open;
                                cx.notify();
                            } else {
                                super::open_windows(&this.store, "ms-settings:sound", cx);
                            }
                        })
                    })
                    .child(div().flex_none().w(px(18.)).flex().justify_center().child(icon(
                        glyph::HEADPHONES,
                        14.,
                        hsla(t.color.text_body),
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.type_scale.label))
                            .text_color(hsla(t.color.text_body))
                            .child(current.unwrap_or_else(|| "Choose an output".into())),
                    )
                    .when(several, |row| {
                        row.child(div().flex_none().child(icon(
                            if open { glyph::TRAY } else { glyph::CHEVRON },
                            13.,
                            hsla(t.color.text_secondary),
                        )))
                    }),
            );
            if open {
                for (index, device) in self.outputs.iter().take(usize::from(DEVICES)).enumerate() {
                    let choose = entity.clone();
                    let id = device.id.clone();
                    sliders = sliders.child(
                        div()
                            .id(ElementId::NamedInteger("cc-device".into(), index as u64))
                            .role(Role::RadioButton)
                            .aria_label(device.name.clone())
                            .aria_toggled(if device.default { Toggled::True } else { Toggled::False })
                            .track_focus(self.handle(Slot::Device(index as u8)))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .focus_visible(move |s| s.border_color(ring))
                            .h(px(28.))
                            .pl(px(32.))
                            .pr(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(t.metrics.control_radius))
                            .cursor_pointer()
                            .hover(|s| s.bg(gpui::white().opacity(0.06)))
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                choose.update(cx, |this, cx| this.choose_output(id, cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(t.type_scale.label))
                                    .text_color(hsla(if device.default {
                                        t.color.text_primary
                                    } else {
                                        t.color.text_secondary
                                    }))
                                    .child(device.name.clone()),
                            )
                            .when(device.default, |row| {
                                row.child(icon(glyph::CHECK, 13., hsla(t.color.accent_bright)))
                            }),
                    );
                }
            }
        }
        if self.audio.is_some() && !self.apps.is_empty() {
            sliders = self.app_rows(sliders, &t, cx);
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
                        self.handle(Slot::Brightness),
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

        let mut displays = section(&t)
            .child(div().text_size(px(t.type_scale.label)).text_color(hsla(t.color.text_body)).child("Display modes"));
        match &self.display_modes {
            None => {
                displays = displays.child(
                    div().text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child("Reading displays…"),
                );
            }
            Some(modes) if modes.is_empty() => {
                displays = displays.child(
                    div()
                        .text_size(px(11.))
                        .text_color(hsla(t.color.text_secondary))
                        .child("Display modes unavailable"),
                );
            }
            Some(modes) => {
                for (i, mode) in modes.iter().take(4).enumerate() {
                    let label = mode.label();
                    let details = mode.description();
                    displays = displays.child(
                        div()
                            .id(ElementId::NamedInteger("cc-display-mode".into(), i as u64))
                            .role(Role::Label)
                            .aria_label(format!("{label}, {details}"))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(11.))
                                    .text_color(hsla(t.color.text_body))
                                    .child(label),
                            )
                            .child(
                                mono(&t)
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(hsla(t.color.text_secondary))
                                    .child(details),
                            ),
                    );
                }
                if modes.len() > 4 {
                    displays = displays.child(
                        div()
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .child(format!("{} more sources in Windows Settings", modes.len() - 4)),
                    );
                }
            }
        }
        let display_store = self.store.clone();
        displays = displays.child(
            div()
                .id("cc-advanced-display")
                .role(Role::Link)
                .aria_label("Advanced display settings")
                .track_focus(self.handle(Slot::AdvancedDisplay))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .rounded(px(t.metrics.control_radius))
                .px(px(6.))
                .h(px(30.))
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
                .on_click(move |_, _, cx| {
                    super::open_windows(&display_store, "ms-settings:display-advanced", cx);
                })
                .child(
                    div()
                        .text_size(px(t.type_scale.label))
                        .text_color(hsla(t.color.text_body))
                        .child("Advanced display settings"),
                )
                .child(icon(glyph::CHEVRON, 12., hsla(t.color.text_secondary))),
        );

        let hub_store = self.store.clone();
        let links = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .child(link(
                self.store.clone(),
                &t,
                "cc-settings",
                self.handle(Slot::Link(0)),
                glyph::SETTINGS,
                "Settings",
                "ms-settings:",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-display",
                self.handle(Slot::Link(1)),
                glyph::MONITOR,
                "Display",
                "ms-settings:display",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-sound",
                self.handle(Slot::Link(2)),
                glyph::VOLUME,
                "Sound",
                "ms-settings:sound",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-devices",
                self.handle(Slot::Link(3)),
                glyph::BLUETOOTH,
                "Devices",
                "ms-settings:bluetooth",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-battery",
                self.handle(Slot::Link(4)),
                glyph::BATTERY,
                "Power",
                "ms-settings:powersleep",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-network",
                self.handle(Slot::Link(5)),
                glyph::WIFI,
                "Network",
                "ms-settings:network",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-personalize",
                self.handle(Slot::Link(6)),
                glyph::PALETTE,
                "Personalize",
                "ms-settings:personalization",
            ))
            .child(link(
                self.store.clone(),
                &t,
                "cc-apps",
                self.handle(Slot::Link(7)),
                glyph::ALL_APPS,
                "Apps",
                "ms-settings:appsfeatures",
            ))
            .child(
                div()
                    .id("cc-helios")
                    .role(Role::Link)
                    .aria_label("Helios settings")
                    .track_focus(self.handle(Slot::Link(8)))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |s| s.border_color(ring))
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
        let keys = entity.clone();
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
                        .relative()
                        .left(px(24. * (1. - progress)))
                        .when(t.color.glass_elevated.alpha() < 1., |s| s.opacity(progress))
                        .track_scroll(&self.panel_bounds)
                        .role(Role::Dialog)
                        .aria_label("Control Center")
                        .track_focus(&self.focus)
                        .tab_group()
                        .occlude()
                        .w(px(WIDTH))
                        // Open lists can make it taller than a small screen: it scrolls instead.
                        .max_h(viewport.height - px(m.top_bar_height + 6. + 8.))
                        .overflow_y_scroll()
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .on_action(move |_: &crate::CloseOverlay, window, cx| {
                            cx.stop_propagation();
                            close_escape.update(cx, |this, cx| {
                                this.close_restoring_focus(window, cx);
                                this.store.update(cx, |store, _| store.return_to_summoner());
                            });
                        })
                        .on_key_down(move |event, window, cx| {
                            keys.update(cx, |this, cx| this.on_key(event, window, cx))
                        })
                        .on_mouse_down_out(move |_, window, cx| {
                            close_outside.update(cx, |this, cx| this.close_restoring_focus(window, cx))
                        })
                        .child(header)
                        .child(div().flex().flex_wrap().gap(px(8.)).children(tiles))
                        .children(wifi_panel)
                        .children(bt_panel)
                        .when(has_sliders, |this| this.child(sliders))
                        .child(displays)
                        .child(div().h(px(1.)).bg(hsla(t.color.divider)))
                        .child(links), // Drops in from the status cluster: a short fade and an 8 px slide, once per opening. Focus
                                       // and keys work from the first frame; only the panel's paint is eased.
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
    fn an_app_edit_replaces_only_the_same_kind_for_the_same_app() {
        let volume = |pids: Vec<u32>, level| AppEdit::Volume(pids, false, level);
        assert!(volume(vec![1], 0.5).supersedes(&volume(vec![1], 0.2)), "a drag keeps its latest value");
        assert!(!volume(vec![2], 0.5).supersedes(&volume(vec![1], 0.2)), "another app's volume stays queued");
        assert!(!volume(vec![1], 0.5).supersedes(&AppEdit::Mute(vec![1], false, true)), "a mute stays queued");
        assert!(!AppEdit::Volume(vec![1], true, 0.5).supersedes(&volume(vec![1], 0.2)), "System sounds is its own row");
    }

    #[test]
    fn a_read_started_before_an_edit_is_out_of_date() {
        let mut generation = Generations::default();
        let read = generation.begin_refresh(false).unwrap();
        generation.edit += 1;
        assert_ne!(generation, read);
        assert_eq!(generation.begin_refresh(true), None, "no read while a write runs");
        let newer = generation.begin_refresh(false).unwrap();
        assert_eq!(generation, newer);
    }

    #[test]
    fn every_stop_has_its_own_focus_handle() {
        let all = slots(
            &[Slot::Hdr, Slot::PowerMode],
            true,
            true,
            Some(usize::from(DEVICES)),
            Some(usize::from(NETWORKS)),
            Some(usize::from(APPS)),
            Some(usize::from(BT_DEVICES)),
        );
        let mut indices: Vec<usize> = all.iter().map(|slot| slot.index()).collect();
        assert_eq!(all.len(), SLOTS, "with everything open, every handle is a stop");
        indices.sort_unstable();
        indices.dedup();
        assert_eq!(indices.len(), SLOTS);
        assert!(indices.iter().all(|&index| index < SLOTS));
        let apps = slots(&[], true, false, None, None, Some(2), None);
        let position = apps.iter().position(|slot| *slot == Slot::Apps).unwrap();
        assert_eq!(
            apps[position..position + 5],
            [Slot::Apps, Slot::AppMute(0), Slot::AppLevel(0), Slot::AppMute(1), Slot::AppLevel(1)]
        );
    }

    #[test]
    fn tab_cycles_and_wraps() {
        assert_eq!(cycle(5, None, true), 0);
        assert_eq!(cycle(5, None, false), 4);
        assert_eq!(cycle(5, Some(4), true), 0);
        assert_eq!(cycle(5, Some(0), false), 4);
        assert_eq!(cycle(5, Some(2), true), 3);
        assert_eq!(cycle(0, None, true), 0);
    }

    #[test]
    fn slider_keys_move_one_segment_and_snap() {
        assert_eq!(nudge(0.5, "right"), Some(0.55));
        assert_eq!(nudge(0.5, "down"), Some(0.45));
        // An off-grid level (set elsewhere) snaps to the grid first.
        assert_eq!(nudge(0.52, "up"), Some(0.55));
        assert_eq!(nudge(0.98, "right"), Some(1.0));
        assert_eq!(nudge(0.02, "left"), Some(0.0));
        assert_eq!(nudge(0.5, "pageup"), Some(0.7));
        assert_eq!(nudge(0.1, "pagedown"), Some(0.0));
        assert_eq!(nudge(0.5, "home"), Some(0.0));
        assert_eq!(nudge(0.5, "end"), Some(1.0));
        assert_eq!(nudge(0.5, "tab"), None);
    }

    #[test]
    fn cached_audio_restores_before_resolving_volume_focus() {
        let mut audio = None;
        let mut target = Some(Slot::Volume);
        let cached = Some(VolumeChange { volume: 0.45, muted: false, from_helios: false });
        assert_eq!(prepare_audio_and_focus(&mut audio, cached, false, &mut target), Some(Slot::Volume));
        assert_eq!(audio, Some(Audio { volume: 0.45, muted: false }));
        assert_eq!(target, None);

        // Without cached audio, Volume stays pending until the async read lands.
        let mut no_audio = None;
        let mut pending = Some(Slot::Volume);
        assert_eq!(prepare_audio_and_focus(&mut no_audio, None, false, &mut pending), None);
        assert_eq!(pending, Some(Slot::Volume));
    }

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
