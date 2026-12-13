//! The top bar: one full-width Layer 1 glass rail, 32 px tall, like a desktop menu bar.
//!
//! Left: the Helios menu (the mark) and the Work / Play / Games pills. Center: the clock and date in mono figures.
//! Right: the performance readout (when shown), the status cluster that opens the Control Center (network, sound,
//! battery), and Power.
//!
//! With PixelPerch's island running (`crate::pixelperch`), the rail gives way to three pills of one family: the left
//! and right clusters each on a pill of the island's glass, height, radius and shape, and the island itself in the
//! middle where the clock was (the closed island shows the time).

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt, AnyView, App, AppContext, Context, ElementId, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Task, Window, div, ease_out_quint, px,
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
use crate::pixelperch::{self, Shape};
use crate::quick::{self, Battery};
use crate::store::{Store, StoreEvent};
use crate::theme::{
    ThemeGlobal, active_pill, bar_theme, glass_fill, glass_shadow, glyph, hsla, icon, inset_line, mono,
};
use crate::win32;

const SEGMENT_WIDTH: f32 = 64.;
/// The mode indicator's slide, inside the 120–220 ms desktop range.
const SLIDE: Duration = Duration::from_millis(180);
const MODES: [(ShellMode, &str); 3] =
    [(ShellMode::Work, "Work"), (ShellMode::Play, "Play"), (ShellMode::Games, "Games")];

fn index_of(mode: ShellMode) -> usize {
    MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarMenu {
    Helios,
    Power,
}

pub struct TopBar {
    store: Entity<Store>,
    telemetry: Entity<Telemetry>,
    control_center: Entity<ControlCenter>,
    tray: Entity<TrayIsland>,
    bell: Entity<NotificationBell>,
    plugins: Entity<PluginSurface>,
    control_center_trigger: FocusHandle,
    /// One per mode tab. Only the selected tab is a Tab stop; the arrow keys move between them.
    mode_focus: [FocusHandle; 3],
    /// The segment the indicator slides from, and a counter that restarts the slide animation.
    from_index: usize,
    transition: u64,
    now: Minute,
    date: SharedString,
    twenty_four_hour: bool,
    battery: Option<Battery>,
    menu: Option<(MenuState, BarMenu)>,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl TopBar {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let from_index = index_of(store.read(cx).state.mode);
        let control_center_trigger = cx.focus_handle().tab_stop(true);
        let control_center = cx.new(|cx| ControlCenter::new(store.clone(), control_center_trigger.clone(), window, cx));
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.observe(&control_center, |_, _, cx| cx.notify()),
            cx.subscribe(&store, |this, store, event, cx| match event {
                StoreEvent::Mode => {
                    this.transition += 1;
                    cx.notify();
                }
                StoreEvent::Drawer if store.read(cx).drawer.is_some() && this.menu.take().is_some() => cx.notify(),
                StoreEvent::Windowed | StoreEvent::Telemetry | StoreEvent::Hub => cx.notify(),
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
                        (this.now, this.date, this.battery, this.twenty_four_hour) =
                            (now, date, battery, twenty_four_hour);
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Self {
            telemetry: cx.new(|cx| Telemetry::new(store.clone(), window, cx)),
            control_center,
            tray: cx.new(|cx| TrayIsland::new(store.clone(), cx)),
            bell: cx.new(|cx| NotificationBell::new(store.clone(), cx)),
            plugins: cx.new(|cx| PluginSurface::bar(store.clone(), cx)),
            control_center_trigger,
            mode_focus: std::array::from_fn(|_| cx.focus_handle()),
            store,
            from_index,
            transition: 0,
            now: now_minute(),
            date: win32::localized_date().into(),
            twenty_four_hour: win32::uses_24_hour_clock(),
            battery: quick::battery(),
            menu: None,
            _tick: tick,
            _subscriptions: subscriptions,
        }
    }

    fn open_menu(&mut self, kind: BarMenu, at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = Some((MenuState::open(at, window, cx), kind));
        cx.notify();
    }

    fn modes(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = bar_theme(cx);
        let mode = self.store.read(cx).state.mode;
        let to = index_of(mode);
        let from = std::mem::replace(&mut self.from_index, to);
        let (from_x, to_x) = (from as f32 * SEGMENT_WIDTH, to as f32 * SEGMENT_WIDTH);
        let indicator =
            active_pill(&t).absolute().top(px(2.)).h(px(22.)).w(px(SEGMENT_WIDTH)).left(px(to_x)).with_animation(
                ElementId::NamedInteger("mode-indicator".into(), self.transition),
                Animation::new(if from == to { Duration::from_millis(1) } else { SLIDE }).with_easing(ease_out_quint()),
                move |this, delta| this.left(px(from_x + (to_x - from_x) * delta)),
            );
        let focus_ring = hsla(t.color.accent_bright);
        let segments = MODES.iter().enumerate().map(|(index, (segment_mode, label))| {
            let active = index == to;
            let segment_mode = *segment_mode;
            div()
                .id(ElementId::NamedInteger("mode".into(), index as u64))
                .role(Role::Tab)
                .aria_label(format!("{label} mode"))
                .aria_selected(active)
                .track_focus(&self.mode_focus[index])
                .tab_index(0)
                .tab_stop(active)
                // A transparent 1px border is reserved so the focus ring recolours it instead of adding one.
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.rounded(px(t.metrics.control_radius)).border_color(focus_ring))
                .w(px(SEGMENT_WIDTH))
                .h(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(t.type_scale.label))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if active { hsla(t.color.text_primary) } else { hsla(t.color.text_secondary) })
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
        let t = bar_theme(cx);
        div()
            .id("bar-clock")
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
            .h(px(26.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(t.metrics.control_radius))
            .cursor_pointer()
            .hover(|s| s.bg(gpui::white().opacity(0.06)))
            .tooltip(tooltip("Date and time settings"))
            .on_click(|_, _, _| {
                let _ = win32::shell_open("ms-settings:dateandtime", None, None, None);
            })
            .child(
                mono(&t)
                    .text_size(px(t.type_scale.body))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.text_primary))
                    .child(clock::format_clock(self.now, self.twenty_four_hour)),
            )
            .child(
                div()
                    .text_size(px(t.type_scale.label))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(t.color.text_secondary))
                    .child(self.date.clone()),
            )
    }

    /// Network, sound and battery as one button: the Control Center trigger.
    fn status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = bar_theme(cx);
        let open = self.control_center.read(cx).is_open();
        let tint = hsla(t.color.text_body);
        div()
            .id("control-center-trigger")
            .role(Role::Button)
            .aria_label("Control Center")
            .aria_description(match self.battery {
                Some(battery) if battery.charging => format!("Wi-Fi, sound and battery, {}% charging", battery.percent),
                Some(battery) => format!("Wi-Fi, sound and battery, {}%", battery.percent),
                None => "Wi-Fi, sound and brightness".to_string(),
            })
            // Would also name the Control Center with aria-controls, which gpui-fast 0.1.20 lacks (see gpui-shell.md).
            .aria_expanded(open)
            .track_focus(&self.control_center_trigger)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .h(px(26.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(t.metrics.control_radius))
            .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .when(!open, |this| this.hover(|s| s.bg(gpui::white().opacity(0.06))))
            .cursor_pointer()
            .tooltip(tooltip("Control Center"))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| {
                this.control_center.update(cx, |center, cx| center.toggle(window, cx));
            }))
            .child(icon(glyph::WIFI, 14., tint))
            .child(icon(glyph::VOLUME, 14., tint))
            .children(self.battery.map(|battery| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(icon(if battery.charging { glyph::BATTERY_CHARGING } else { glyph::BATTERY }, 15., tint))
                    .child(
                        mono(&t)
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_body))
                            .child(format!("{}%", battery.percent)),
                    )
            }))
            .child(icon(glyph::CONTROLS, 14., tint))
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
            .h(px(26.))
            .min_w(px(28.))
            .px(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t.metrics.control_radius))
            .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .cursor_pointer()
            .hover(|s| s.bg(gpui::white().opacity(0.06)))
            .tooltip(tooltip(label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    this.open_menu(kind, event.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if let gpui::ClickEvent::Keyboard(event) = event {
                    this.open_menu(kind, event.bounds.bottom_left(), window, cx);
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
                let switcher = store.clone();
                let dock_shape = store.clone();
                let dock_zoom = store.clone();
                let dock = cx.global::<ThemeGlobal>().dock;
                let settings = store.clone();
                let window_mode = store.clone();
                let readout = store.clone();
                let home = store.clone();
                let quick = store.clone();
                let back = store.clone();
                let quick_shortcut = {
                    let store = store.read(cx);
                    store.quick_access_hotkey.as_deref().or(store.quick_access_local_shortcut.as_deref())
                };
                let quick_label = match quick_shortcut {
                    Some(shortcut) => format!("Quick Access ({shortcut})"),
                    None => "Quick Access".to_string(),
                };
                vec![
                    MenuItem::new(quick_label, move |_, cx| quick.update(cx, |store, cx| store.set_palette(true, cx))),
                    MenuItem::new("Helios Settings…", move |_, cx| {
                        settings.update(cx, |store, cx| store.open_settings(None, cx));
                    }),
                    MenuItem::new("Home", move |_, cx| home.update(cx, |store, cx| store.reset_view(cx))),
                    MenuItem::new(
                        if telemetry { "Hide performance readout" } else { "Show performance readout" },
                        move |_, cx| readout.update(cx, |store, cx| store.toggle_telemetry(cx)),
                    ),
                    MenuItem::new(
                        if island { "Hide the dynamic island" } else { "Show the dynamic island" },
                        move |_, cx| perch.update(cx, |store, cx| store.toggle_island(cx)),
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
                        move |window, cx| window_mode.update(cx, |store, cx| store.toggle_windowed(window, cx)),
                    ),
                    MenuItem::new(
                        format!("Return to Windows ({})", crate::hotkey::RETURN_TO_WINDOWS_LABEL),
                        move |_, cx| {
                            back.update(cx, |store, cx| store.return_to_windows(cx));
                        },
                    ),
                    MenuItem::new("Exit the Helios desktop", |_, cx: &mut App| cx.quit()),
                ]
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
        let t = bar_theme(cx);
        let telemetry_visible = self.store.read(cx).state.telemetry_visible;
        let notice = self.store.read(cx).notice.clone();
        let menu = self.menu.as_ref().map(|(menu, kind)| {
            let items = self.menu_items(*kind, cx);
            let entity = cx.entity().downgrade();
            let label = match kind {
                BarMenu::Helios => "Helios",
                BarMenu::Power => "Power",
            };
            render_menu(&t, "bar-menu", label, menu, items, window, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            })
        });
        let helios = self.bar_button(&t, "helios-menu", "Helios", BarMenu::Helios, cx).child(icon(
            glyph::LOGO,
            15.,
            hsla(t.color.accent_bright),
        ));
        let power = self.bar_button(&t, "power", "Power", BarMenu::Power, cx).child(icon(
            glyph::POWER,
            14.,
            hsla(t.color.text_body),
        ));
        let modes = self.modes(cx).into_any_element();
        let status = self.status(cx).into_any_element();
        let right = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .children(notice.map(|message| {
                div()
                    .id("shell-notice")
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .max_w(px(190.))
                    .truncate()
                    .text_size(px(t.type_scale.label))
                    .text_color(hsla(t.color.text_body))
                    .tooltip(tooltip(message.clone()))
                    .child(message)
            }))
            .when(telemetry_visible, |this| {
                this.child(
                    AnyView::from(self.telemetry.clone())
                        .cached(StyleRefinement::default().w(px(telemetry::WIDTH)).h(px(26.))),
                )
            })
            .child(self.plugins.clone())
            .child(self.tray.clone())
            .child(self.bell.clone())
            .child(status)
            .child(power);
        let left = div().flex().items_center().gap(px(6.)).child(helios).child(modes);
        if let Some(look) = pixelperch::active(cx) {
            let island = &look.island;
            // One pill of the island's glass: floating at its offset, or hanging from the top edge like it.
            let pill = |content: gpui::Div| {
                let pill = div()
                    .flex_none()
                    .h(px(island.height))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .bg(glass_fill(&t))
                    .border_color(hsla(t.color.hairline))
                    .child(content);
                match island.shape {
                    Shape::Floating => {
                        pill.mt(px(island.top)).rounded(px(island.radius)).border_1().shadow(glass_shadow(&t))
                    }
                    Shape::Hanging => pill
                        .rounded_bl(px(island.radius))
                        .rounded_br(px(island.radius))
                        .border_b_1()
                        .border_l_1()
                        .border_r_1()
                        .shadow(vec![inset_line(hsla(t.color.catchlight), -1.)]),
                }
            };
            return div()
                .id(SharedString::from("top-bar"))
                .role(Role::Toolbar)
                .aria_label("Helios bar")
                .size_full()
                .px(px(t.metrics.margin_x - 8.))
                .flex()
                .items_start()
                .child(div().flex_1().min_w_0().flex().child(pill(left)))
                // The island's own room: PixelPerch draws there, over this window.
                .child(div().flex_none().w(px(pixelperch::island_room(island))))
                .child(div().flex_1().min_w_0().flex().justify_end().child(pill(right)))
                .child(self.control_center.clone())
                .children(menu);
        }
        let clock = self.clock(cx).into_any_element();
        div()
            .id(SharedString::from("top-bar"))
            .role(Role::Toolbar)
            .aria_label("Helios bar")
            .size_full()
            .px(px(t.metrics.margin_x - 8.))
            .flex()
            .items_center()
            // Layer 1 glass edge to edge: the hairline sits along the bottom, the catchlight along the top.
            .bg(glass_fill(&t))
            .border_b_1()
            .border_color(hsla(t.color.hairline))
            .shadow(vec![inset_line(hsla(t.color.catchlight), 1.)])
            .child(div().flex_1().flex().items_center().child(left))
            .child(div().flex_none().child(clock))
            .child(div().flex_1().flex().items_center().justify_end().child(right))
            .child(self.control_center.clone())
            .children(menu)
    }
}
