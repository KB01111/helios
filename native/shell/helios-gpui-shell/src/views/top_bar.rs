//! Unboxed mode and system controls flank one centered island. When PixelPerch is
//! presenting, its native window owns the center and sets the vertical alignment.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext, Context, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, PromptButton, PromptLevel, Render, Role, SharedString, StatefulInteractiveElement,
    StyleRefinement, Styled, Subscription, Task, Window, div, px,
};
use helios_ipc::shell::ShellMode;

use super::control_center::ControlCenter;
use super::notifications::NotificationBell;
use super::plugin_surface::PluginSurface;
use super::telemetry::{self, Telemetry};
use super::tray::TrayIsland;
use super::widgets::{MenuItem, MenuState, render_menu, tab_key, tooltip};
use super::{now_minute, until_next_minute};
use crate::clock::{self, Minute};
use crate::glide::{RectSpring, SNAPPY_SPRING};
use crate::pixelperch;
use crate::quick::{self, Battery};
use crate::store::{Store, StoreEvent};
use crate::takeover::Phase;
use crate::theme::{ThemeGlobal, floating_theme, glyph, hsla, icon, mono};
use crate::win32;

const SEGMENT_WIDTH: f32 = 68.;
/// The mode indicator's slide, inside the 120–220 ms desktop range.
fn pill(index: usize) -> [f32; 4] {
    let width = [44., 38., 52.][index];
    [(index as f32 + 0.5) * SEGMENT_WIDTH - width / 2., 0., width, 3.]
}
const MODES: [(ShellMode, &str); 3] =
    [(ShellMode::Work, "Work"), (ShellMode::Play, "Play"), (ShellMode::Games, "Games")];

/// Allocate the controls in priority order, reserving room for the center island and mode tabs.
#[derive(Debug, PartialEq, Eq)]
struct BarTools {
    windows: bool,
    search: bool,
    count: bool,
    label: bool,
}

fn bar_tools(wing: f32, label_size: f32) -> BarTools {
    let extra = (label_size - 12.).max(0.);
    BarTools {
        windows: wing >= 302.,
        search: wing >= 342.,
        count: wing >= 378. + 2. * extra,
        label: wing >= 450. + 8. * extra,
    }
}

/// Never present a pending or failed guard request as an active replacement.
fn taskbar_action(phase: &Phase, requested: bool, windowed: bool) -> (&'static str, bool) {
    match phase {
        Phase::Preparing => ("Replacing Windows taskbar…", false),
        Phase::Restoring => ("Restoring Windows taskbar…", false),
        Phase::Active => ("Bring back the Windows taskbar", true),
        Phase::Blocked(_) if requested => ("Taskbar unavailable · Cancel replacement", true),
        _ if requested => ("Disable taskbar replacement in full screen", true),
        _ if windowed => ("Replace the Windows taskbar in full screen", true),
        _ => ("Replace the Windows taskbar", true),
    }
}

fn volume_status(change: quick::VolumeChange) -> (u8, bool) {
    ((change.volume.clamp(0., 1.) * 100.).round() as u8, change.muted)
}

pub(super) fn index_of(mode: ShellMode) -> usize {
    MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarMenu {
    Helios,
    Windows,
    Power,
}

pub struct TopBar {
    main_window: gpui::AnyWindowHandle,
    store: Entity<Store>,
    telemetry: Entity<Telemetry>,
    control_center: Entity<ControlCenter>,
    tray: Entity<TrayIsland>,
    bell: Entity<NotificationBell>,
    plugins: Entity<PluginSurface>,
    ai: Entity<crate::ai::AiState>,
    ai_pill: Option<crate::ai::AiPillState>,
    control_center_trigger: FocusHandle,
    /// One per mode tab. Only the selected tab is a Tab stop; the arrow keys move between them.
    mode_focus: [FocusHandle; 3],
    indicator: Entity<ModeMarker>,
    now: Minute,
    date: SharedString,
    twenty_four_hour: bool,
    battery: Option<Battery>,
    volume: Option<(u8, bool)>,
    window_count: usize,
    // Preserve row identity while navigating the menu, even if the foreground (and hence Z order) changes.
    window_snapshot: Vec<win32::TaskWindow>,
    menu: Option<(MenuState, BarMenu)>,
    menu_origin: isize,
    /// When a bar menu last closed: a click on its trigger that closed it as an outside click must not reopen it.
    menu_closed: Option<(Instant, BarMenu)>,
    island_clock: bool,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

fn foreground() -> isize {
    crate::switcher::last_external_window().unwrap_or_default()
}

/// Moving the underline should not rebuild the clock, tray, plugins or tab targets.
struct ModeMarker {
    store: Entity<Store>,
    indicator: RectSpring,
    _subscriptions: Vec<Subscription>,
}
impl ModeMarker {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let index = index_of(store.read(cx).state.mode);
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.observe_global::<pixelperch::PerchGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, store, event, cx| {
                if matches!(event, StoreEvent::Mode | StoreEvent::Widgets) {
                    let target = pill(index_of(store.read(cx).state.mode));
                    this.indicator.retarget(target, SNAPPY_SPRING, win32::animations_enabled(), Instant::now());
                    cx.notify();
                }
            }),
        ];
        Self { store, indicator: RectSpring::at(pill(index), Instant::now()), _subscriptions: subscriptions }
    }
}
impl Render for ModeMarker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        let to = index_of(self.store.read(cx).state.mode);
        let now = Instant::now();
        let animate = win32::animations_enabled();
        self.indicator.retarget(pill(to), SNAPPY_SPRING, animate, now);
        let ([x, _, width, height], moving) = self.indicator.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let monochrome = super::stage::layout(&self.store, window, cx).bar == crate::stage::Bar::Sumi;
        let indicator = div()
            .bg(hsla(if monochrome { t.color.text_primary } else { t.color.accent_bright }))
            .rounded_full()
            .absolute()
            .bottom_0()
            .h(px(height))
            .w(px(width))
            .left(px(x));
        div().relative().size_full().child(indicator)
    }
}

impl TopBar {
    pub fn new(
        store: Entity<Store>,
        main_window: gpui::AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let indicator = cx.new(|cx| ModeMarker::new(store.clone(), cx));
        let control_center_trigger = cx.focus_handle().tab_stop(true);
        let desktop = window.window_handle();
        let is_main_host = desktop.window_id() == main_window.window_id();
        let control_center =
            cx.new(|cx| ControlCenter::new(store.clone(), control_center_trigger.clone(), main_window, window, cx));
        let bell = cx.new(|cx| NotificationBell::new(store.clone(), is_main_host, cx));
        let plugins = cx.new(|cx| PluginSurface::bar(store.clone(), cx));
        let ai = crate::ai::entity(cx);
        let ai_pill = ai.read(cx).pill_state();
        let subscriptions = vec![
            super::bar_popup::watch(desktop, cx),
            bell.update(cx, |_, cx| super::bar_popup::watch(desktop, cx)),
            plugins.update(cx, |_, cx| super::bar_popup::watch(desktop, cx)),
            control_center.update(cx, |_, cx| super::bar_popup::watch(desktop, cx)),
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.observe_global::<pixelperch::PerchGlobal>(|_, cx| cx.notify()),
            cx.observe(&control_center, |_, _, cx| cx.notify()),
            // Observe AiState strictly for pill state transitions (idle <-> running <-> approval needed).
            cx.observe(&ai, |this, ai, cx| {
                let next = ai.read(cx).pill_state();
                if next != this.ai_pill {
                    this.ai_pill = next;
                    cx.notify();
                }
            }),
            cx.subscribe(&store, |this, store, event, cx| match event {
                StoreEvent::Mode => {
                    cx.notify();
                }
                StoreEvent::Drawer | StoreEvent::Palette | StoreEvent::ResetView if this.menu.take().is_some() => {
                    this.window_snapshot.clear();
                    cx.notify();
                }
                StoreEvent::Running => {
                    let count = store.read(cx).windows().len();
                    if count != this.window_count {
                        this.window_count = count;
                        cx.notify();
                    }
                }
                StoreEvent::Volume => {
                    let next = store.read(cx).last_volume.map(volume_status);
                    if next != this.volume {
                        this.volume = next;
                        cx.notify();
                    }
                }
                StoreEvent::Widgets | StoreEvent::Windowed | StoreEvent::Telemetry | StoreEvent::Hub => cx.notify(),
                StoreEvent::Takeover
                | StoreEvent::Workspace
                | StoreEvent::WorkspaceAvailability
                | StoreEvent::WidgetVisibility
                | StoreEvent::ShortcutVisibility
                    if this.menu.is_some() =>
                {
                    cx.notify()
                }
                StoreEvent::Power => {
                    let battery = store.read(cx).battery;
                    if battery != this.battery {
                        this.battery = battery;
                        cx.notify();
                    }
                }
                _ => {}
            }),
        ];
        // Once a minute, on the minute: the clock, the date and the battery.
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(until_next_minute()).await;
                let updated = this.update(cx, |this, cx| {
                    let (now, date, battery) = (now_minute(), win32::localized_date().into(), quick::battery());
                    let twenty_four_hour = win32::uses_24_hour_clock();
                    if now != this.now
                        || date != this.date
                        || battery != this.battery
                        || twenty_four_hour != this.twenty_four_hour
                    {
                        let visible = !this.island_clock || this.battery != battery;
                        (this.now, this.date, this.battery, this.twenty_four_hour) =
                            (now, date, battery, twenty_four_hour);
                        if visible {
                            cx.notify();
                        }
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Self {
            main_window,
            telemetry: cx.new(|cx| Telemetry::new(store.clone(), window, cx)),
            control_center,
            tray: cx.new(|cx| TrayIsland::new(store.clone(), cx)),
            bell,
            plugins,
            ai,
            ai_pill,
            control_center_trigger,
            volume: store.read(cx).last_volume.map(volume_status),
            window_count: store.read(cx).windows().len(),
            window_snapshot: Vec::new(),
            mode_focus: std::array::from_fn(|_| cx.focus_handle()),
            store,
            indicator,
            now: now_minute(),
            date: win32::localized_date().into(),
            twenty_four_hour: win32::uses_24_hour_clock(),
            battery: quick::battery(),
            menu: None,
            menu_origin: 0,
            menu_closed: None,
            island_clock: false,
            _tick: tick,
            _subscriptions: subscriptions,
        }
    }

    fn toggle_menu(
        &mut self,
        kind: BarMenu,
        keyboard_bounds: Option<gpui::Bounds<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        if let Some((_, open_kind)) = self.menu.take() {
            self.window_snapshot.clear();
            self.menu_closed = Some((now, open_kind));

            if open_kind == kind {
                cx.notify();
                return;
            }
        } else if !should_open_bar_menu(self.menu_closed, kind, now, keyboard_bounds.is_none()) {
            return;
        }
        let t = floating_theme(cx);
        if kind == BarMenu::Windows {
            self.store.update(cx, |store, cx| store.refresh_windows_now(cx));
            self.window_snapshot = self.store.read(cx).windows().to_vec();
        }
        use crate::stage::Edge;
        let edge = super::stage::layout(&self.store, window, cx).bar_edge;
        let viewport = window.viewport_size();
        // Remember the app before the popup itself becomes foreground.
        self.menu_origin = foreground();
        let menu = match (edge, keyboard_bounds) {
            (Edge::Left, Some(bounds)) => MenuState::popup(bounds.top_right(), cx),
            (Edge::Right, Some(bounds)) => MenuState::popup(bounds.origin, cx).left_of_anchor(),
            (Edge::Left | Edge::Right, None) => MenuState::popup(window.mouse_position(), cx),
            (Edge::Top | Edge::Bottom, _) => {
                let mut at = bar_menu_anchor(kind, &t.metrics, viewport.width);
                if edge == Edge::Bottom {
                    at.y = viewport.height - at.y;
                    MenuState::popup(at, cx).above()
                } else {
                    MenuState::popup(at, cx)
                }
            }
        };
        self.menu = Some((menu, kind));
        cx.notify();
    }

    fn modes(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        let mode = self.store.read(cx).state.mode;
        let to = index_of(mode);
        let animate = win32::animations_enabled();
        let indicator = div().absolute().inset_0().child(AnyView::from(self.indicator.clone()).cached(super::full()));
        let focus_ring = hsla(t.color.accent_bright);
        let segments = MODES.iter().enumerate().map(|(index, (segment_mode, label))| {
            let active = index == to;
            let segment_mode = *segment_mode;
            div()
                .id(ElementId::NamedInteger("mode".into(), index as u64))
                .role(Role::Tab)
                .aria_label(format!("{label} mode"))
                .aria_selected(active)
                .when(animate, |s| s.active(|s| s.text_size(px(t.type_scale.body * 0.96))))
                .track_focus(&self.mode_focus[index])
                .tab_index(0)
                .tab_stop(active)
                // A transparent 1px border is reserved so the focus ring recolours it instead of adding one.
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.rounded(px(6.)).border_color(focus_ring))
                .rounded(px(6.))
                .w(px(SEGMENT_WIDTH))
                .h(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(t.type_scale.body))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if active { hsla(t.color.text_primary) } else { hsla(t.color.text_body).opacity(0.82) })
                .cursor_pointer()
                .hover(|s| s.text_color(hsla(t.color.text_primary)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |store, cx| store.select_mode(segment_mode, cx));
                }))
                .child(*label)
        });
        div()
            .id("modes")
            .role(Role::TabList)
            .aria_label("Mode")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let current = index_of(this.store.read(cx).state.mode);
                if let Some(next) = tab_key(&event.keystroke, current, MODES.len()) {
                    this.store.update(cx, |store, cx| store.select_mode(MODES[next].0, cx));
                    window.focus(&this.mode_focus[next], cx);
                    cx.stop_propagation();
                }
            }))
            .relative()
            .flex()
            .items_center()
            .child(indicator)
            .children(segments)
    }

    fn clock(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        div()
            .id("bar-clock")
            .font_features(crate::theme::tabular())
            .role(Role::Button)
            .aria_label(format!("{}, {}", clock::format_clock(self.now, self.twenty_four_hour), self.date))
            .aria_description("Date and time settings")
            // A tab stop like the bar's other buttons; Enter and Space press it.
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible({
                let ring = hsla(t.color.accent_bright);
                move |s| s.border_color(ring)
            })
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08)))
            .tooltip(tooltip("Date and time settings"))
            .on_click(|_, _, _| {
                let _ = win32::shell_open("ms-settings:dateandtime", None, None, None);
            })
            .child(
                div()
                    .text_size(px(t.type_scale.body))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.text_primary))
                    .child(clock::format_clock(self.now, self.twenty_four_hour)),
            )
            .child(div().size(px(4.)).rounded(px(2.)).bg(hsla(t.color.accent_bright)))
            .child(
                div()
                    .text_size(px(t.type_scale.body))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(t.color.text_body))
                    .child(self.date.clone()),
            )
    }

    /// Network, sound and battery as one button: the Control Center trigger.
    fn status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        let open = self.control_center.read(cx).is_open();
        let tint = hsla(t.color.text_body);
        let sound = match self.volume {
            Some((_, true)) => "Muted".to_string(),
            Some((percent, false)) => format!("Volume {percent}%"),
            None => "Sound".to_string(),
        };
        let details = match self.battery {
            Some(battery) if battery.charging => format!("{sound}, battery {}% charging", battery.percent),
            Some(battery) => format!("{sound}, battery {}%", battery.percent),
            None => sound,
        };
        div()
            .id("control-center-trigger")
            .role(Role::Button)
            .aria_label("Control Center")
            .aria_description(format!("Network, {details}"))
            // Would also name the Control Center with aria-controls, which gpui-fast 0.1.20 lacks (see gpui-shell.md).
            .aria_expanded(open)
            .track_focus(&self.control_center_trigger)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(6.))
            .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .when(!open, |this| this.hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08))))
            .cursor_pointer()
            .tooltip(tooltip(format!("Control Center · {details}")))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| {
                this.control_center.update(cx, |center, cx| center.toggle(window, cx));
            }))
            .child(icon(glyph::WIFI, 17., tint))
            .child(if matches!(self.volume, Some((_, true))) {
                icon(glyph::MUTED, 17., hsla(t.color.warn))
            } else {
                icon(glyph::VOLUME, 17., tint)
            })
            .children(self.battery.map(|battery| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(icon(if battery.charging { glyph::BATTERY_CHARGING } else { glyph::BATTERY }, 17., tint))
                    .child(
                        mono(&t)
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_body))
                            .child(format!("{}%", battery.percent)),
                    )
            }))
    }

    fn bar_button(
        &self,
        t: &helios_theme::Theme,
        id: &'static str,
        label: &'static str,
        kind: BarMenu,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let open = self.menu.as_ref().is_some_and(|(_, k)| *k == kind);
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .aria_expanded(open)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .h(px(30.))
            .min_w(px(28.))
            .px(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08)))
            .tooltip(tooltip(label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    this.toggle_menu(kind, None, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if let gpui::ClickEvent::Keyboard(event) = event {
                    this.toggle_menu(kind, Some(event.bounds), window, cx);
                }
            }))
    }

    fn menu_items(&self, kind: BarMenu, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let store = self.store.clone();
        match kind {
            BarMenu::Helios => {
                let (windowed, telemetry, island, desktop_alt_tab) = {
                    let state = &store.read(cx).state;
                    (state.windowed, state.telemetry_visible, state.island, state.desktop_alt_tab)
                };
                let perch = store.clone();
                let native_dock = store.clone();
                let native_requested = store.read(cx).state.native_dock;
                let switcher = store.clone();
                let dock_shape = store.clone();
                let dock_zoom = store.clone();
                let dock = cx.global::<ThemeGlobal>().dock;
                let settings = store.clone();
                let main_window = self.main_window;
                let window_mode = store.clone();
                let readout = store.clone();
                let home = store.clone();
                let overview = store.clone();
                let quick = store.clone();
                let back = store.clone();
                let quick_shortcut = {
                    let store = store.read(cx);
                    store.quick_access_hotkey.as_deref().or(store.quick_access_local_shortcut.as_deref())
                };
                let origin = self.menu_origin;
                let quick_label = match quick_shortcut {
                    Some(shortcut) => format!("Quick Access ({shortcut})"),
                    None => "Quick Access".to_string(),
                };
                let mut items = vec![
                    MenuItem::new("Window overview", move |_, cx| {
                        overview.update(cx, |store, cx| store.summon_overview(origin, cx))
                    }),
                    MenuItem::new(quick_label, move |_, cx| quick.update(cx, |store, cx| store.summon(origin, cx))),
                    MenuItem::new("Helios Settings…", move |_, cx| {
                        settings.update(cx, |store, cx| store.open_settings(None, cx));
                    }),
                    MenuItem::new("Home", move |_, cx| home.update(cx, |store, cx| store.reset_view(cx))),
                ];
                if pixelperch::native_dock_active(cx) {
                    // The compact desktop navigation strip can be behind a maximized window;
                    // retain access from the guard's top bar without another reserved surface.
                    let all_apps = store.clone();
                    items.push(MenuItem::new("All apps", move |_, cx| {
                        all_apps.update(cx, |s, cx| s.summon_overlay(origin, true, cx))
                    }));
                    let workspaces = store.read(cx).workspaces.clone();
                    if !workspaces.is_empty() {
                        let desktop = store.clone();
                        items.push(MenuItem::new("Work desktop", move |_, cx| {
                            desktop.update(cx, |s, cx| s.set_workspace(None, cx))
                        }));
                        for workspace in workspaces.iter() {
                            let select = store.clone();
                            let id = workspace.id.clone();
                            items.push(MenuItem::new(format!("Workspace: {}", workspace.name), move |_, cx| {
                                select.update(cx, |s, cx| s.set_workspace(Some(id.clone()), cx))
                            }));
                        }
                    }
                }
                let state = &store.read(cx).state;
                if state.mode == ShellMode::Work {
                    let shortcuts = store.clone();
                    items.push(MenuItem::new(
                        if state.hide_work_shortcuts { "Show desktop shortcuts" } else { "Hide desktop shortcuts" },
                        move |_, cx| shortcuts.update(cx, |store, cx| store.toggle_work_shortcuts(cx)),
                    ));
                }
                let taskbar = store.clone();
                let requested = state.replace_taskbar;
                let (title, enabled) = taskbar_action(&store.read(cx).takeover_phase, requested, windowed);
                items.push(
                    MenuItem::new(title, move |window, cx| {
                        taskbar.update(cx, |s, cx| {
                            // Recovery can change the preference while the menu is open.
                            if s.state.replace_taskbar == requested {
                                s.toggle_replace_taskbar(window.scale_factor(), cx);
                            }
                        });
                    })
                    .enabled(enabled)
                    .with_icon(glyph::MONITOR),
                );
                if store.read(cx).takeover_phase == Phase::Active {
                    let peek = store.clone();
                    items.push(
                        MenuItem::new("Show Windows taskbar temporarily", move |_, cx| {
                            peek.update(cx, |s, _| {
                                if s.peek_taskbar() {
                                    s.clear_summoner();
                                }
                            });
                        })
                        .with_icon(glyph::TRAY),
                    );
                }
                let collapsed = store.read(cx).widgets_collapsed;
                let editing = store.read(cx).editing_widgets;
                let widgets = store.clone();
                let edit = store.clone();
                items.extend([
                    MenuItem::new(if collapsed { "Show widgets" } else { "Hide widgets" }, move |_, cx| {
                        widgets.update(cx, |store, cx| store.collapse_widgets(!collapsed, cx));
                    }),
                    MenuItem::new(if editing { "Cancel editing" } else { "Edit Desktop" }, move |_, cx| {
                        edit.update(cx, |store, cx| {
                            if !editing && let Some(hwnd) = store.hwnd {
                                win32::bring_forward(hwnd);
                            }
                            store.set_editing_widgets(!editing, cx);
                        });
                    }),
                    MenuItem::new(
                        if telemetry { "Hide performance readout" } else { "Show performance readout" },
                        move |_, cx| readout.update(cx, |store, cx| store.toggle_telemetry(cx)),
                    ),
                    MenuItem::new(
                        if island { "Hide the dynamic island" } else { "Show the dynamic island" },
                        move |_, cx| perch.update(cx, |store, cx| store.toggle_island(cx)),
                    ),
                    MenuItem::new(
                        if native_requested { "Use Helios GPUI dock" } else { "Use PixelPerch native dock (Preview)" },
                        move |_, cx| native_dock.update(cx, |store, cx| store.toggle_native_dock(cx)),
                    ),
                    MenuItem::new(
                        if desktop_alt_tab {
                            "Use Windows Alt+Tab on Desktop"
                        } else {
                            "Use Helios Alt+Tab on Desktop"
                        },
                        move |_, cx| switcher.update(cx, |store, cx| store.toggle_desktop_alt_tab(cx)),
                    ),
                    MenuItem::new(if dock.anchored { "Float the dock" } else { "Anchor the dock" }, move |_, cx| {
                        dock_shape.update(cx, |store, cx| {
                            store.configure_dock(
                                |preferences| {
                                    preferences.shape = Some(if dock.anchored {
                                        crate::state::DockShape::Floating
                                    } else {
                                        crate::state::DockShape::Anchored
                                    });
                                },
                                cx,
                            )
                        })
                    }),
                    MenuItem::new(if dock.zoom { "Turn off dock zoom" } else { "Turn on dock zoom" }, move |_, cx| {
                        dock_zoom.update(cx, |store, cx| {
                            store.configure_dock(|preferences| preferences.zoom = Some(!dock.zoom), cx)
                        })
                    }),
                    MenuItem::new(
                        if windowed { "Fill the screen (F11)" } else { "Show in a window (F11)" },
                        move |_, cx| {
                            let _ = main_window.update(cx, |_, window, cx| {
                                window_mode.update(cx, |store, cx| store.toggle_windowed(window, cx))
                            });
                        },
                    ),
                    MenuItem::new(
                        format!("Return to Windows ({})", crate::hotkey::RETURN_TO_WINDOWS_LABEL),
                        move |_, cx| {
                            back.update(cx, |store, cx| store.return_to_windows(cx));
                        },
                    ),
                    MenuItem::new("Exit the Helios desktop", |_, cx: &mut App| cx.quit()),
                ]);
                items
            }
            BarMenu::Windows => {
                let mut items = Vec::new();
                for task in self.window_snapshot.iter().cloned() {
                    let store = store.clone();
                    let title =
                        if task.minimized { format!("{} · minimized", task.title) } else { task.title.clone() };
                    items.push(
                        MenuItem::new(title, move |_, cx| {
                            store.update(cx, |store, cx| {
                                if !store.focus_window(&task) {
                                    store.notice = Some(format!(
                                        "Could not switch to {}. The window may have closed.",
                                        task.title
                                    ));
                                    store.refresh_windows(cx);
                                    cx.emit(StoreEvent::Hub);
                                }
                            });
                        })
                        .with_icon(glyph::MONITOR),
                    );
                }
                if items.is_empty() {
                    items.push(MenuItem::new("No open windows", |_, _| {}).enabled(false));
                }
                for (title, target, symbol) in [
                    ("File Explorer", "shell:MyComputerFolder", glyph::EXPLORER),
                    ("Task Manager", "taskmgr.exe", glyph::PULSE),
                ] {
                    let store = store.clone();
                    items.push(
                        MenuItem::new(title, move |_, cx| {
                            super::places::open(&store, title, target, cx);
                        })
                        .with_icon(symbol),
                    );
                }
                items
            }
            BarMenu::Power => {
                let display = store.clone();
                let back = store.clone();
                vec![
                    MenuItem::new("Lock", |_, _| {
                        let _ = win32::lock();
                    }),
                    MenuItem::new("Turn off display", move |_, cx| {
                        if let Some(hwnd) = display.read(cx).hwnd {
                            win32::display_off(hwnd);
                        }
                    }),
                    // Windows' own Shut Down Windows dialog: sleep, restart, shut down, sign out and switch user, with
                    // whatever the PC's policy allows. Helios does not reimplement any of them.
                    MenuItem::new("Sleep, restart or shut down…", |_, _| {
                        let _ = win32::shut_down_dialog();
                    }),
                    MenuItem::new("Power & battery settings…", |_, _| {
                        let _ = win32::shell_open("ms-settings:powersleep", None, None, None);
                    }),
                    MenuItem::new("Return to Windows", move |_, cx| {
                        back.update(cx, |store, cx| store.return_to_windows(cx));
                    }),
                ]
            }
        }
    }
}

impl Render for TopBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        use crate::stage::{Bar, Edge};
        let layout = super::stage::layout(&self.store, window, cx);
        let style = layout.bar;
        let glass = crate::theme::plane(&t, hsla(t.color.glass_base), crate::theme::CHROME_ALPHA);
        let rail = if style == Bar::Sumi { hsla(t.color.surface_matte).alpha(1.) } else { glass };
        let pill = || {
            div()
                .flex()
                .items_center()
                .rounded(px(18.))
                .px(px(8.))
                .bg(glass)
                .shadow(crate::theme::glass_shadow(&t))
                .border_1()
                .border_color(hsla(t.color.catchlight))
        };
        self.island_clock = window.display(cx).map(|d| d.id()) == cx.primary_display().map(|d| d.id())
            && pixelperch::active(cx).is_some();
        let perch = layout.bar_edge == Edge::Top && self.island_clock;
        if layout.bar_edge.vertical() {
            let time = clock::format_clock(self.now, self.twenty_four_hour);
            let clock = div()
                .font_features(crate::theme::tabular())
                .flex()
                .flex_col()
                .items_center()
                .text_color(hsla(t.color.text_primary))
                .children(time.split(':').map(|s| div().child(s.to_owned())));
            let stack = div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .py(px(8.))
                .when(style != Bar::Sumi, |d| {
                    d.bg(glass)
                        .rounded(px(20.))
                        .border_1()
                        .border_color(hsla(t.color.catchlight))
                        .shadow(crate::theme::glass_shadow(&t))
                })
                .when(style != Bar::Kairos, |d| {
                    d.child(self.bar_button(&t, "helios-menu", "Helios", BarMenu::Helios, cx).child(icon(
                        glyph::LOGO,
                        19.,
                        hsla(t.color.text_primary),
                    )))
                    .child(
                        self.bar_button(&t, "bar-windows", "Open windows", BarMenu::Windows, cx).child(icon(
                            glyph::TILING,
                            16.,
                            hsla(t.color.text_primary),
                        )),
                    )
                })
                .when(!self.island_clock, |d| d.child(clock))
                .when(style != Bar::Kairos, |d| {
                    d.child(self.bar_button(&t, "power", "Power", BarMenu::Power, cx).child(icon(
                        glyph::POWER,
                        17.,
                        hsla(t.color.text_primary),
                    )))
                });
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .when(style == Bar::Sumi, |d| {
                    d.bg(rail).border_1().border_color(hsla(t.color.catchlight)).shadow(crate::theme::glass_shadow(&t))
                })
                .child(stack)
                .into_any_element();
        }
        if style == Bar::Kairos {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .when(!self.island_clock, |d| d.child(pill().child(self.clock(cx).into_any_element())))
                .into_any_element();
        }
        let telemetry_visible = self.store.read(cx).state.telemetry_visible;
        let notice = self.store.read(cx).notice.clone();
        let helios = self.bar_button(&t, "helios-menu", "Helios", BarMenu::Helios, cx).child(icon(
            glyph::LOGO,
            19.,
            hsla(if style == Bar::Sumi { t.color.text_primary } else { t.color.accent_bright }),
        ));
        let power = self.bar_button(&t, "power", "Power", BarMenu::Power, cx).child(icon(
            glyph::POWER,
            17.,
            hsla(t.color.text_body),
        ));
        let modes = self.modes(cx).into_any_element();
        let status = self.status(cx).into_any_element();
        let divider = || div().flex_none().w(px(1.)).h(px(14.)).bg(hsla(t.color.hairline));
        let right = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(notice.map(|message| {
                div()
                    .id("shell-notice")
                    .role(Role::Button)
                    .aria_label(message.clone())
                    .tab_index(0)
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .tooltip(tooltip(message.clone()))
                    .on_click(move |_, window, cx| {
                        let response = window.prompt(
                            PromptLevel::Info,
                            "Helios notice",
                            Some(&message),
                            &[PromptButton::ok("OK")],
                            cx,
                        );
                        window
                            .spawn(cx, async move |_| {
                                let _ = response.await;
                            })
                            .detach();
                    })
                    .child(div().size(px(6.)).rounded(px(3.)).bg(hsla(t.color.warn)))
            }))
            .when(telemetry_visible, |this| {
                this.child(
                    AnyView::from(self.telemetry.clone())
                        .cached(StyleRefinement::default().w(px(telemetry::WIDTH)).h(px(26.))),
                )
            })
            .when_some(self.ai_pill, |this, pill_state| {
                let ai = self.ai.clone();
                let (label, dot) = match pill_state {
                    crate::ai::AiPillState::Running => ("AI · Running", hsla(t.color.accent_bright)),
                    crate::ai::AiPillState::ApprovalNeeded => ("AI · Approval needed", hsla(t.color.warn)),
                };
                this.child(
                    div()
                        .id("bar-ai-status")
                        .role(Role::Button)
                        .aria_label(label)
                        .tab_index(0)
                        .h(px(24.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .rounded(px(t.metrics.control_radius))
                        .bg(dot.opacity(0.14))
                        .border_1()
                        .border_color(dot.opacity(0.45))
                        .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                        .cursor_pointer()
                        .hover(move |s| s.bg(dot.opacity(0.22)))
                        .tooltip(tooltip(format!("{label} · Click to open Helios AI (Alt+A)")))
                        .on_click(move |_, _, cx| {
                            ai.update(cx, |ai, cx| ai.set_open(true, cx));
                        })
                        .child(div().size(px(6.)).rounded_full().bg(dot))
                        .child(
                            div()
                                .text_size(px(t.type_scale.label))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(hsla(t.color.text_primary))
                                .child(label),
                        ),
                )
            })
            .child(self.plugins.clone())
            .child(self.tray.clone())
            .child(self.bell.clone())
            .child(status)
            .child(divider())
            .child(power);
        let look = if perch { pixelperch::active(cx) } else { None };
        let center_width = look.as_ref().map_or(300., |look| pixelperch::island_room(&look.island));
        let wing = (f32::from(window.viewport_size().width) - center_width) / 2. - t.metrics.margin_x;
        let tools = bar_tools(wing, t.type_scale.label);
        let search = div()
            .id("bar-search")
            .role(Role::Button)
            .aria_label("Quick Access")
            .tab_index(0)
            .h(px(30.))
            .px(px(6.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_1()
            .border_color(gpui::transparent_black())
            .rounded(px(6.))
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08)))
            .tooltip(tooltip("Quick Access"))
            .on_click(cx.listener(|this, _, _, cx| this.store.update(cx, |s, cx| s.summon(foreground(), cx))))
            .child(icon(glyph::SEARCH, 16., hsla(t.color.text_body)))
            .when(tools.label, |s| s.px(px(12.)).text_size(px(t.type_scale.label)).child("Search"));
        let windows = self
            .bar_button(&t, "bar-windows", "Open windows", BarMenu::Windows, cx)
            .gap(px(6.))
            .child(icon(glyph::TILING, 16., hsla(t.color.text_body)))
            .aria_description(format!("{} open windows, File Explorer and Task Manager", self.window_count))
            .when(tools.count, |s| {
                s.child(
                    mono(&t)
                        .text_size(px(t.type_scale.label))
                        .text_color(hsla(t.color.text_primary))
                        .child(if self.window_count > 99 { "99+".into() } else { self.window_count.to_string() }),
                )
            });
        let left = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(helios)
            .child(modes)
            .when(tools.windows, |s| s.child(divider()).child(windows))
            .when(tools.search, |s| s.child(search));
        // A live island owns the center. Otherwise group the clock with the
        // system controls on wide screens and give it its own slot on compact ones.
        let clock_right = style != Bar::Islands && !self.island_clock && wing >= 600. && !telemetry_visible;
        let center = match look {
            Some(look) => div().flex_none().w(px(pixelperch::island_room(&look.island))),
            None if clock_right || self.island_clock => div(),
            None => div().flex_none().child(self.clock(cx).into_any_element()),
        };
        let right = right.when(clock_right, |row| row.child(self.clock(cx).into_any_element()));
        div()
            .id(SharedString::from("top-bar"))
            .role(Role::Toolbar)
            .aria_label("Helios bar")
            .size_full()
            .px(px(t.metrics.margin_x))
            .flex()
            .when(style != Bar::Islands, |d| d.bg(rail).border_b_1().shadow(crate::theme::glass_shadow(&t)))
            .border_color(hsla(t.color.catchlight))
            .items_center()
            .child(div().flex_1().min_w_0().flex().child(if style == Bar::Islands { pill().child(left) } else { left }))
            .child(if style == Bar::Islands && !self.island_clock { pill().child(center) } else { center })
            // Both wings share the space beside the centre equally and may shrink, so the island stays centred; a
            // right wing that is too wide for its half clips (its far edge stays put) instead of pushing the centre
            // aside or running into it.
            .child(div().flex_1().min_w_0().overflow_hidden().flex().justify_end().child(if style == Bar::Islands {
                pill().child(right)
            } else {
                right
            }))
            .into_any_element()
    }
}

const MENU_REOPEN_GUARD: Duration = Duration::from_millis(250);

fn should_open_bar_menu(closed: Option<(Instant, BarMenu)>, kind: BarMenu, now: Instant, from_mouse: bool) -> bool {
    !from_mouse
        || closed.is_none_or(|(at, previous)| previous != kind || now.saturating_duration_since(at) > MENU_REOPEN_GUARD)
}

/// Anchors top-bar menus below the bar instead of over the clicked button and neighboring tabs/controls.
fn bar_menu_anchor(
    kind: BarMenu,
    metrics: &helios_theme::Metrics,
    viewport_width: gpui::Pixels,
) -> gpui::Point<gpui::Pixels> {
    let y = px(metrics.top_bar_height + 6.);
    let x = match kind {
        BarMenu::Helios => px(metrics.margin_x),
        BarMenu::Windows => px(metrics.margin_x + 3. * SEGMENT_WIDTH + 56.),
        BarMenu::Power => (viewport_width - px(metrics.margin_x)).max(px(0.)),
    };
    gpui::point(x, y)
}

impl super::bar_popup::Panel for TopBar {
    fn active(&self) -> Option<(&gpui::ScrollHandle, &FocusHandle)> {
        self.menu.as_ref().map(|(m, _)| (&m.scroll, &m.focus))
    }
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        if let Some((_, kind)) = self.menu.take() {
            self.window_snapshot.clear();
            self.menu_closed = Some((Instant::now(), kind));
            cx.notify();
        }
    }
    fn body(&mut self, progress: f32, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = floating_theme(cx);
        if let Some((menu, _)) = &mut self.menu {
            menu.progress = progress;
        }
        let menu = self.menu.as_ref().map(|(menu, kind)| {
            let items = self.menu_items(*kind, cx);
            let entity = cx.entity().downgrade();
            let label = match kind {
                BarMenu::Helios => "Helios",
                BarMenu::Power => "Power",
                BarMenu::Windows => "Open windows",
            };
            render_menu(&t, "bar-menu", label, menu, items, window, move |_, cx| {
                let _ = entity.update(cx, super::bar_popup::Panel::dismiss);
            })
        });
        menu.unwrap_or_else(|| div().into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_keep_the_island_clear_and_collapse_labels_first() {
        assert_eq!(bar_tools(290., 12.), BarTools { windows: false, search: false, count: false, label: false });
        assert_eq!(bar_tools(320., 12.), BarTools { windows: true, search: false, count: false, label: false });
        assert_eq!(bar_tools(365., 12.), BarTools { windows: true, search: true, count: false, label: false });
        assert_eq!(bar_tools(470., 12.), BarTools { windows: true, search: true, count: true, label: true });
        assert!(!bar_tools(470., 18.).label);
    }

    #[test]
    fn taskbar_menu_distinguishes_requested_from_confirmed_and_transitional_states() {
        assert_eq!(taskbar_action(&Phase::Active, true, false), ("Bring back the Windows taskbar", true));
        assert_eq!(taskbar_action(&Phase::Off, false, false), ("Replace the Windows taskbar", true));
        assert!(taskbar_action(&Phase::Off, true, true).0.starts_with("Disable"));
        assert!(taskbar_action(&Phase::Off, false, true).0.ends_with("in full screen"));
        assert!(!taskbar_action(&Phase::Preparing, true, false).1);
        assert!(!taskbar_action(&Phase::Restoring, false, false).1);
        assert!(taskbar_action(&Phase::Blocked("busy".into()), true, false).0.contains("unavailable"));
    }

    #[test]
    fn muted_is_distinct_from_zero_volume() {
        let reading = quick::VolumeChange { volume: 0., muted: false, from_helios: false };
        assert_eq!(volume_status(reading), (0, false));
        assert_eq!(volume_status(quick::VolumeChange { volume: 0.428, muted: true, ..reading }), (43, true));
    }

    #[test]
    fn bar_menu_reopen_guard_only_blocks_same_button_mouse_bounce() {
        let now = Instant::now();
        let closed = Some((now, BarMenu::Helios));
        let soon = now + Duration::from_millis(50);
        assert!(!should_open_bar_menu(closed, BarMenu::Helios, soon, true));
        assert!(should_open_bar_menu(closed, BarMenu::Helios, soon, false));
        assert!(should_open_bar_menu(closed, BarMenu::Power, soon, true));
        assert!(should_open_bar_menu(
            closed,
            BarMenu::Helios,
            now + MENU_REOPEN_GUARD + Duration::from_millis(1),
            true
        ));
    }

    #[test]
    fn bar_menus_open_below_the_top_bar() {
        let metrics = helios_theme::Metrics::default();
        let helios = bar_menu_anchor(BarMenu::Helios, &metrics, px(1600.));
        let power = bar_menu_anchor(BarMenu::Power, &metrics, px(1600.));
        assert!(f32::from(helios.y) > metrics.top_bar_height);
        assert!(f32::from(power.y) > metrics.top_bar_height);
        assert_eq!(helios.x, px(metrics.margin_x));
        assert_eq!(power.x, px(1600. - metrics.margin_x));
    }
}
