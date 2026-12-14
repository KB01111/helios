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
use crate::glide::Glide;
use crate::pixelperch::{self, Shape};
use crate::quick::{self, Battery};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, floating_theme, glass_shadow, glyph, hsla, icon, mono};
use crate::win32;

const SEGMENT_WIDTH: f32 = 68.;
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
    /// Position in segments so a reversal starts at the currently painted position.
    indicator: Glide,
    now: Minute,
    date: SharedString,
    twenty_four_hour: bool,
    battery: Option<Battery>,
    menu: Option<(MenuState, BarMenu)>,
    /// When a bar menu last closed: a click on its trigger that closed it as an outside click must not reopen it.
    menu_closed: Option<(Instant, BarMenu)>,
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
                    let target = index_of(store.read(cx).state.mode) as f32;
                    this.indicator.retarget(target, SLIDE, win32::animations_enabled(), Instant::now());
                    cx.notify();
                }
                StoreEvent::Drawer if store.read(cx).drawer.is_some() && this.menu.take().is_some() => cx.notify(),
                StoreEvent::Windowed | StoreEvent::Telemetry | StoreEvent::Hub => cx.notify(),
                StoreEvent::Workspace
                | StoreEvent::WorkspaceAvailability
                | StoreEvent::Widgets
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
            indicator: Glide::at(from_index as f32, Instant::now()),
            now: now_minute(),
            date: win32::localized_date().into(),
            twenty_four_hour: win32::uses_24_hour_clock(),
            battery: quick::battery(),
            menu: None,
            menu_closed: None,
            _tick: tick,
            _subscriptions: subscriptions,
        }
    }

    fn toggle_menu(&mut self, kind: BarMenu, from_mouse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        if let Some((menu, open_kind)) = self.menu.take() {
            self.menu_closed = Some((now, open_kind));
            menu.restore_focus(window, cx);
            if open_kind == kind {
                cx.notify();
                return;
            }
        } else if !should_open_bar_menu(self.menu_closed, kind, now, from_mouse) {
            return;
        }
        let t = floating_theme(cx);
        let at = bar_menu_anchor(kind, &t.metrics, window.viewport_size().width);
        self.menu = Some((MenuState::open(at, window, cx), kind));
        cx.notify();
    }

    fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((menu, kind)) = self.menu.take() {
            self.menu_closed = Some((Instant::now(), kind));
            menu.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn modes(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        let mode = self.store.read(cx).state.mode;
        let to = index_of(mode);
        let (position, moving) = self.indicator.sample(Instant::now());
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let indicator = div()
            .bg(hsla(t.color.accent_bright))
            .rounded(px(1.))
            .ml(px((SEGMENT_WIDTH - 22.) / 2.))
            .absolute()
            .bottom_0()
            .h(px(2.))
            .w(px(22.))
            .left(px(position * SEGMENT_WIDTH));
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
                .focus_visible(|s| s.rounded(px(13.)).border_color(focus_ring))
                .w(px(SEGMENT_WIDTH))
                .h(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(t.type_scale.body + 1.))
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
            .rounded(px(13.))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08)))
            .tooltip(tooltip("Date and time settings"))
            .on_click(|_, _, _| {
                let _ = win32::shell_open("ms-settings:dateandtime", None, None, None);
            })
            .child(
                div()
                    .text_size(px(t.type_scale.body + 2.))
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
            .h(px(30.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(13.))
            .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .when(!open, |this| this.hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08))))
            .cursor_pointer()
            .tooltip(tooltip("Control Center"))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(cx.listener(|this, _, window, cx| {
                this.control_center.update(cx, |center, cx| center.toggle(window, cx));
            }))
            .child(icon(glyph::WIFI, 17., tint))
            .child(icon(glyph::VOLUME, 17., tint))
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
            .rounded(px(13.))
            .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .cursor_pointer()
            .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.08)))
            .tooltip(tooltip(label))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    window.prevent_default();
                    this.toggle_menu(kind, true, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                    this.toggle_menu(kind, false, window, cx);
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
                let mut items = vec![
                    MenuItem::new(quick_label, move |_, cx| quick.update(cx, |store, cx| store.set_palette(true, cx))),
                    MenuItem::new("Helios Settings…", move |_, cx| {
                        settings.update(cx, |store, cx| store.open_settings(None, cx));
                    }),
                    MenuItem::new("Home", move |_, cx| home.update(cx, |store, cx| store.reset_view(cx))),
                ];
                let state = &store.read(cx).state;
                if state.mode == ShellMode::Work && store.read(cx).active_workspace().is_none() {
                    let shortcuts = store.clone();
                    items.push(MenuItem::new(
                        if state.hide_work_shortcuts { "Show desktop shortcuts" } else { "Hide desktop shortcuts" },
                        move |_, cx| shortcuts.update(cx, |store, cx| store.toggle_work_shortcuts(cx)),
                    ));
                }
                let collapsed = store.read(cx).widgets_collapsed;
                let editing = store.read(cx).editing_widgets;
                let widgets = store.clone();
                let edit = store.clone();
                items.extend([
                    MenuItem::new(if collapsed { "Show widgets" } else { "Hide widgets" }, move |_, cx| {
                        widgets.update(cx, |store, cx| store.collapse_widgets(!collapsed, cx));
                    }),
                    MenuItem::new(if editing { "Done editing widgets" } else { "Edit widgets" }, move |_, cx| {
                        edit.update(cx, |store, cx| store.set_editing_widgets(!editing, cx));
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
                ]);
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
                let _ = entity.update(cx, |this, cx| this.close_menu(window, cx));
            })
        });
        let helios = self.bar_button(&t, "helios-menu", "Helios", BarMenu::Helios, cx).child(icon(
            glyph::LOGO,
            22.,
            hsla(t.color.accent_bright),
        ));
        let power = self.bar_button(&t, "power", "Power", BarMenu::Power, cx).child(icon(
            glyph::POWER,
            17.,
            hsla(t.color.text_body),
        ));
        let modes = self.modes(window, cx).into_any_element();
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
            .child(self.plugins.clone())
            .child(self.tray.clone())
            .child(self.bell.clone())
            .child(status)
            .child(divider())
            .child(power);
        let left = div().flex().items_center().gap(px(10.)).child(helios).child(modes);
        let look = pixelperch::active(cx);
        let top = match &look {
            Some(look) if look.island.shape == Shape::Floating => look.island.top,
            Some(_) => 0.,
            None => crate::theme::BAR_INSET,
        };
        // Leave the native island's shoulders clear. The clock stands in for it in preview.
        let center = match look {
            Some(look) => div().flex_none().w(px(pixelperch::island_room(&look.island))),
            None => div()
                .flex_none()
                .flex()
                .items_center()
                .h_full()
                .px(px(10.))
                .rounded(px(t.metrics.top_bar_height / 2.))
                .bg(hsla(t.color.glass_elevated))
                .border_1()
                .border_color(hsla(t.color.hairline))
                .shadow(glass_shadow(&t))
                .child(self.clock(cx).into_any_element()),
        };
        div()
            .id(SharedString::from("top-bar"))
            .role(Role::Toolbar)
            .aria_label("Helios bar")
            .size_full()
            .px(px(t.metrics.margin_x))
            .flex()
            .pt(px(top))
            .items_center()
            .child(div().flex_1().min_w_0().flex().child(left))
            .child(center)
            // Both wings share the space beside the centre equally and may shrink, so the island stays centred; a
            // right wing that is too wide for its half clips (its far edge stays put) instead of pushing the centre
            // aside or running into it.
            .child(div().flex_1().min_w_0().overflow_hidden().flex().justify_end().child(right))
            .child(self.control_center.clone())
            .children(menu)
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
        BarMenu::Power => (viewport_width - px(metrics.margin_x)).max(px(0.)),
    };
    gpui::point(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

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
