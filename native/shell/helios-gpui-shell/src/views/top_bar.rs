//! The top bar: three balanced islands. Left: the brand and the Work / Play / Games / Settings switcher. Center:
//! the telemetry pill (its own entity, when shown). Right: quick status, a divider, then Home, Power, the Helios
//! mode toggle and one Exit control.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt, AnyView, App, AppContext, Context, ElementId, Entity, FontWeight, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement, StyleRefinement, Styled,
    Subscription, Window, div, ease_out_quint, px,
};
use helios_ipc::shell::ShellMode;

use super::telemetry::{self, Telemetry};
use super::widgets::{MenuItem, MenuState, icon_button, render_menu, tooltip};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, active_pill, chip_hover, glyph, hsla, icon, island, theme};
use crate::win32;

const SEGMENT_WIDTH: f32 = 78.;
const MODES: [(ShellMode, &str); 3] =
    [(ShellMode::Work, "Work"), (ShellMode::Play, "Play"), (ShellMode::Games, "Games")];

fn index_of(mode: ShellMode) -> usize {
    MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0)
}

pub struct TopBar {
    store: Entity<Store>,
    telemetry: Entity<Telemetry>,
    /// The segment the indicator slides from, and a counter that restarts the slide animation.
    from_index: usize,
    transition: u64,
    power_menu: Option<MenuState>,
    _subscriptions: Vec<Subscription>,
}

impl TopBar {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let from_index = index_of(store.read(cx).state.mode);
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, store, event, cx| match event {
                StoreEvent::Mode => {
                    // Keep where the indicator was, so it slides from there.
                    this.transition += 1;
                    let _ = store;
                    cx.notify();
                }
                StoreEvent::Drawer if store.read(cx).drawer.is_some() && this.power_menu.take().is_some() => {
                    cx.notify();
                }
                StoreEvent::Windowed | StoreEvent::Telemetry | StoreEvent::Hub => cx.notify(),
                _ => {}
            }),
        ];
        Self {
            telemetry: cx.new(|cx| Telemetry::new(store.clone(), window, cx)),
            store,
            from_index,
            transition: 0,
            power_menu: None,
            _subscriptions: subscriptions,
        }
    }

    fn mode_island(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mode = self.store.read(cx).state.mode;
        let to = index_of(mode);
        let from = std::mem::replace(&mut self.from_index, to);
        let (from_x, to_x) = (from as f32 * SEGMENT_WIDTH, to as f32 * SEGMENT_WIDTH);
        let indicator =
            active_pill(&t).absolute().top(px(4.)).h(px(34.)).w(px(SEGMENT_WIDTH)).left(px(to_x)).with_animation(
                ElementId::NamedInteger("mode-indicator".into(), self.transition),
                Animation::new(Duration::from_millis(if from == to { 1 } else { 320 })).with_easing(ease_out_quint()),
                move |this, delta| this.left(px(from_x + (to_x - from_x) * delta)),
            );

        let segments = MODES.iter().enumerate().map(|(index, (segment_mode, label))| {
            let active = index == to;
            let segment_mode = *segment_mode;
            div()
                .id(ElementId::NamedInteger("mode".into(), index as u64))
                .w(px(SEGMENT_WIDTH))
                .h(px(42.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.5))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if active { hsla(t.color.text_primary) } else { hsla(t.color.text_secondary) })
                .cursor_pointer()
                .hover(|s| s.text_color(hsla(t.color.text_primary)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.store.update(cx, |store, cx| store.set_mode(segment_mode, cx));
                }))
                .child(*label)
        });

        let settings = div()
            .id("settings")
            .h(px(34.))
            .px(px(14.))
            .ml(px(2.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded_full()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(t.color.text_secondary))
            .cursor_pointer()
            .hover(|s| s.bg(gpui::white().opacity(0.07)).text_color(hsla(t.color.text_primary)))
            .tooltip(tooltip("Open Settings in the Helios hub"))
            .on_click(cx.listener(|this, _, _, cx| this.store.update(cx, |store, cx| store.open_settings(None, cx))))
            .child(icon(glyph::SETTINGS, 13., hsla(t.color.text_secondary)))
            .child("Settings");

        island(&t)
            .h(px(t.metrics.top_bar_height))
            .pl(px(14.))
            .pr(px(5.))
            .gap(px(6.))
            .child(icon(glyph::LOGO, 19., hsla(t.color.accent_bright)))
            .child(div().relative().flex().items_center().child(indicator).children(segments))
            .child(div().w(px(1.)).h(px(20.)).bg(hsla(t.color.divider)))
            .child(settings)
    }

    fn system_island(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let windowed = self.store.read(cx).state.windowed;
        let store = self.store.clone();
        let mode_pill = (if windowed { div().rounded_full() } else { active_pill(&t) })
            .id("helios-mode")
            .h(px(30.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded_full()
            .cursor_pointer()
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .when(!windowed, |this| this.text_color(hsla(t.color.text_primary)))
            .when(windowed, |this| {
                this.border_1().border_color(hsla(t.color.hairline)).text_color(hsla(t.color.text_secondary))
            })
            .hover(chip_hover(&t))
            .tooltip(tooltip(if windowed {
                "Fill the screen as the desktop (F11)"
            } else {
                "Show Helios in a window (F11)"
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                this.store.update(cx, |store, cx| store.toggle_windowed(window, cx));
            }))
            .child(icon(
                if windowed { glyph::FULL_SCREEN } else { glyph::WINDOWED },
                13.,
                if windowed { hsla(t.color.text_secondary) } else { hsla(t.color.accent_bright) },
            ))
            .child(if windowed { "Windowed" } else { "Helios mode" });

        let power_anchor = div()
            .id("power")
            .tab_index(0)
            .focus_visible(|s| s.border_1().border_color(hsla(t.color.accent_bright)))
            .size(px(36.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(gpui::white().opacity(0.08)))
            .tooltip(tooltip("Power"))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    let menu = MenuState::open(event.position, window, cx);
                    this.power_menu = Some(menu);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                if let gpui::ClickEvent::Keyboard(event) = event {
                    this.power_menu = Some(MenuState::open(event.bounds.bottom_left(), window, cx));
                    cx.notify();
                }
            }))
            .child(icon(glyph::POWER, 15., hsla(t.color.text_body)));

        let home_store = store.clone();
        let exit = icon_button(&t, "exit", glyph::CLOSE, "Exit the Helios desktop", |_, cx| cx.quit());
        island(&t)
            .h(px(t.metrics.top_bar_height))
            .px(px(5.))
            .gap(px(2.))
            .child(icon_button(&t, "wifi", glyph::WIFI, "Network", |_, _| {
                let _ = win32::shell_open("ms-availablenetworks:", None, None, None);
            }))
            .child(icon_button(&t, "volume", glyph::VOLUME, "Sound", |_, _| {
                let _ = win32::shell_open("ms-settings:sound", None, None, None);
            }))
            .child(div().mx(px(6.)).w(px(1.)).h(px(20.)).bg(hsla(t.color.divider)))
            .child(icon_button(&t, "home", glyph::HOME, "Home", move |_, cx| {
                home_store.update(cx, |store, cx| store.reset_view(cx));
            }))
            .child(power_anchor)
            .child(div().px(px(4.)).child(mode_pill))
            .child(exit)
    }
}

impl Render for TopBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let telemetry_visible = self.store.read(cx).state.telemetry_visible;
        let power_menu = self.power_menu.as_ref().map(|menu| {
            let store = self.store.clone();
            let lock_store = store.clone();
            let entity = cx.entity().downgrade();
            render_menu(
                &t,
                "power-menu",
                menu,
                vec![
                    MenuItem::new("Lock", move |_, _| {
                        let _ = win32::lock();
                        let _ = &lock_store;
                    }),
                    MenuItem::new("Turn off display", move |_, cx| {
                        if let Some(hwnd) = store.read(cx).hwnd {
                            win32::display_off(hwnd);
                        }
                    }),
                    MenuItem::new("Power options…", {
                        let store = self.store.clone();
                        move |_, cx: &mut App| store.update(cx, |store, cx| store.open_settings(Some("xbox-mode"), cx))
                    }),
                ],
                move |window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        if let Some(menu) = this.power_menu.take() {
                            menu.restore_focus(window, cx);
                        }
                        cx.notify();
                    });
                },
            )
        });
        div()
            .size_full()
            .flex()
            .items_start()
            .justify_between()
            .child(self.mode_island(cx))
            .child(div().flex().justify_center().when(telemetry_visible, |this| {
                this.child(
                    AnyView::from(self.telemetry.clone())
                        .cached(StyleRefinement::default().w(px(telemetry::WIDTH)).h(px(t.metrics.top_bar_height))),
                )
            }))
            .child(self.system_island(cx))
            .children(power_menu)
            .id(SharedString::from("top-bar"))
    }
}
