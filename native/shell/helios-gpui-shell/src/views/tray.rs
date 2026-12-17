//! The tray island in the top bar: the apps' notification-area icons while Explorer's taskbar is hidden
//! (`crate::tray`). The icons Windows is set to show on the taskbar sit in the bar; the rest wait behind the chevron,
//! in a small popover, the way the Windows 11 overflow does. A click, a double click or a right click reaches the app
//! exactly as from Explorer's tray, so its own window or menu opens.
//!
//! It is its own entity, so an icon change (some apps animate theirs) repaints only the island.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor as Corner, Animation, AnimationExt, Context, ElementId, Entity, FocusHandle, ImageSource,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, Render, RenderImage, Role,
    StatefulInteractiveElement, Styled, Subscription, Window, anchored, deferred, div, ease_out_quint, img, px,
};

use super::widgets::tooltip;
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, floating_theme, glyph, hsla, icon, popover_surface};
use crate::tray::{self, Click, TrayItem};

/// At most this many icons sit in the bar; any more go to the overflow.
const MAX_IN_BAR: usize = 4;
const COLUMNS: usize = 5;
const BUTTON: f32 = 26.;

/// Keep room for the bell, status, power, overflow chevron and capsule padding on smaller displays.
fn tray_capacity(wing: f32) -> usize {
    (((wing - 240.) / (BUTTON + 2.)).floor() as usize).min(MAX_IN_BAR)
}

pub struct TrayIsland {
    store: Entity<Store>,
    /// Where the overflow opens (the chevron), while it is open.
    overflow: Option<Point<Pixels>>,
    closed_at: Option<Instant>,
    opened: u64,
    /// The chevron, which Escape returns focus to.
    chevron: FocusHandle,
    overflow_focus: FocusHandle,
    focus_on_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl TrayIsland {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, store, event, cx| match event {
                StoreEvent::Tray => {
                    if !store.read(cx).tray_engaged {
                        this.overflow = None;
                    }
                    cx.notify();
                }
                StoreEvent::ResetView | StoreEvent::Drawer if this.overflow.take().is_some() => cx.notify(),
                _ => {}
            }),
        ];
        Self {
            store,
            overflow: None,
            closed_at: None,
            opened: 0,
            chevron: cx.focus_handle(),
            overflow_focus: cx.focus_handle(),
            focus_on_open: false,
            _subscriptions: subscriptions,
        }
    }

    fn toggle_overflow(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.overflow.take().is_some() {
            self.closed_at = Some(Instant::now());
            self.focus_on_open = false;
        } else if self.closed_at.is_none_or(|at| at.elapsed() > Duration::from_millis(250)) {
            self.overflow = Some(at);
            self.opened += 1;
            self.focus_on_open = true;
        }
        cx.notify();
    }

    fn close_overflow(&mut self, cx: &mut Context<Self>) {
        if self.overflow.take().is_some() {
            self.closed_at = Some(Instant::now());
            self.focus_on_open = false;
            cx.notify();
        }
    }

    /// After a click on a hidden icon: the app has its turn, then the overflow closes. A single left click waits out
    /// the double-click time first, so a second click still reaches the icon.
    fn after_click(&mut self, click: Click, cx: &mut Context<Self>) {
        if click != Click::Left {
            self.close_overflow(cx);
            return;
        }
        let opened = self.opened;
        let wait = Duration::from_millis(u64::from(crate::win32::double_click_ms()));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened {
                    this.close_overflow(cx);
                }
            });
        })
        .detach();
    }
}

/// One icon as a button: click, double click and right click go to the app; hovering lets it refresh its tip.
fn icon_button(
    t: &helios_theme::Theme,
    item: &TrayItem,
    image: Option<Arc<RenderImage>>,
    after: impl Fn(Click, &mut Window, &mut gpui::App) + Clone + 'static,
) -> impl IntoElement {
    let label = item.label();
    let tip = if item.tip.trim().is_empty() { label.clone() } else { item.tip.trim().to_string() };
    let (left, right, hover) = (item.clone(), item.clone(), item.clone());
    let after_right = after.clone();
    let after_menu_key = after.clone();
    let ring = hsla(t.color.accent_bright);
    div()
        .id(ElementId::Name(format!("tray-{:?}", item.key).into()))
        .role(Role::Button)
        .aria_label(label)
        .aria_description("Notification icon. Right-click or Shift+F10 for its menu.")
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
        .size(px(BUTTON))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.metrics.control_radius))
        .cursor_pointer()
        .hover(|s| s.bg(gpui::white().opacity(0.08)))
        .tooltip(tooltip(tip))
        .on_hover(move |hovered, _, _| {
            if *hovered {
                tray::activate(&hover, Click::Hover, None);
            }
        })
        .on_click(move |event, window, cx| {
            let (click, at) = match event {
                gpui::ClickEvent::Mouse(_) if !event.standard_click() => return,
                gpui::ClickEvent::Mouse(_) if event.click_count() >= 2 => (Click::Double, None),
                gpui::ClickEvent::Mouse(_) | gpui::ClickEvent::Touch(_) => (Click::Left, None),
                // Enter or Space: the app hears the keyboard, anchored at the icon (not wherever the pointer is).
                gpui::ClickEvent::Keyboard(key) => (Click::Key, crate::win32::to_screen(window, key.bounds.origin)),
            };
            cx.stop_propagation();
            tray::activate(&left, click, at);
            after(click, window, cx);
        })
        .on_mouse_down(MouseButton::Right, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Right, move |_, window, cx| {
            cx.stop_propagation();
            tray::activate(&right, Click::Right, None);
            after_right(Click::Right, window, cx);
        })
        .on_key_down({
            let item = item.clone();
            move |event, window, cx| {
                let keys = &event.keystroke;
                if keys.key == "f10" && keys.modifiers.shift || keys.key == "menu" {
                    tray::activate(&item, Click::Right, None);
                    // As a right click does: the overflow panel steps aside for the app's menu.
                    after_menu_key(Click::Right, window, cx);
                    cx.stop_propagation();
                }
            }
        })
        .child(match image {
            Some(image) => img(ImageSource::Render(image)).size(px(16.)).flex_none().into_any_element(),
            None => icon(glyph::BELL, 14., hsla(t.color.text_secondary)).into_any_element(),
        })
}

impl Render for TrayIsland {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let store = self.store.read(cx);
        if !store.tray_engaged {
            return div().into_any_element();
        }
        let t = floating_theme(cx);
        let items = store.tray.clone();
        let (mut bar, mut overflow) = tray::split(&items);
        let center = crate::pixelperch::active(cx).map_or(220., |look| crate::pixelperch::island_room(&look.island));
        let wing = (f32::from(window.viewport_size().width) - center) / 2. - t.metrics.margin_x;
        let capacity = tray_capacity(wing);
        if bar.len() > capacity {
            overflow.splice(0..0, bar.drain(capacity..));
        }
        let image = |item: &TrayItem| store.tray_image(&item.key);
        let entity = cx.entity();
        let none = |_: Click, _: &mut Window, _: &mut gpui::App| {};
        let bar_icons: Vec<_> = bar.iter().map(|item| icon_button(&t, item, image(item), none)).collect();
        let overflow_items: Vec<_> = overflow
            .into_iter()
            .map(|item| {
                let icon = image(item);
                (item, icon)
            })
            .collect();
        if overflow_items.is_empty() {
            self.overflow = None;
        }
        let open = self.overflow.is_some();

        let chevron = (!overflow_items.is_empty()).then(|| {
            let toggle = entity.clone();
            let keyboard = entity.clone();
            div()
                .id("tray-overflow")
                .track_focus(&self.chevron)
                .role(Role::Button)
                .aria_label(format!("Show hidden icons ({})", overflow_items.len()))
                .aria_expanded(open)
                .tab_index(0)
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                .size(px(BUTTON))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.metrics.control_radius))
                .cursor_pointer()
                .when(open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
                .tooltip(tooltip("Show hidden icons"))
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    window.prevent_default();
                    toggle.update(cx, |this, cx| this.toggle_overflow(event.position, cx));
                })
                .on_click(move |event, _, cx| {
                    if let gpui::ClickEvent::Keyboard(event) = event {
                        let at = event.bounds.bottom_left();
                        keyboard.update(cx, |this, cx| this.toggle_overflow(at, cx));
                    }
                })
                .child(icon(glyph::TRAY, 14., hsla(t.color.text_body)))
        });

        let popover = self.overflow.map(|at| {
            if std::mem::take(&mut self.focus_on_open) {
                window.focus(&self.overflow_focus, cx);
            }
            let close = entity.clone();
            let close_after = entity.clone();
            let escape_key = entity.clone();
            let escape_action = entity.clone();
            let after = move |click: Click, _: &mut Window, cx: &mut gpui::App| {
                close_after.update(cx, |this, cx| this.after_click(click, cx))
            };
            let cells: Vec<_> =
                overflow_items.iter().map(|(item, icon)| icon_button(&t, item, icon.clone(), after.clone())).collect();
            let width = COLUMNS as f32 * (BUTTON + 4.) + 20.;
            let viewport = window.viewport_size();
            deferred(
                anchored()
                    .anchor(Corner::TopRight)
                    .position(gpui::point(at.x.min(viewport.width) + px(BUTTON), px(t.metrics.top_bar_height + 6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        popover_surface(&t)
                            .id("tray-overflow-panel")
                            .track_focus(&self.overflow_focus)
                            .role(Role::Dialog)
                            .aria_label("Hidden icons")
                            .occlude()
                            .w(px(width))
                            .p(px(10.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .on_mouse_down_out(move |_, _, cx| close.update(cx, |this, cx| this.close_overflow(cx)))
                            .on_action(move |_: &crate::CloseOverlay, window, cx| {
                                cx.stop_propagation();
                                escape_action.update(cx, |this, cx| {
                                    this.close_overflow(cx);
                                    window.focus(&this.chevron, cx);
                                });
                            })
                            .on_key_down(move |event, window, cx| {
                                if event.keystroke.key == "escape" {
                                    cx.stop_propagation();
                                    escape_key.update(cx, |this, cx| {
                                        this.close_overflow(cx);
                                        window.focus(&this.chevron, cx);
                                    });
                                }
                            })
                            .child(div().flex().flex_wrap().gap(px(4.)).children(cells))
                            .child(
                                div()
                                    .id("tray-settings")
                                    .role(Role::Link)
                                    .aria_label("Choose which icons show on the bar")
                                    .tab_index(0)
                                    .text_size(px(11.))
                                    .text_color(hsla(t.color.text_secondary))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(hsla(t.color.text_primary)))
                                    .on_click(|_, _, _| {
                                        let _ = crate::win32::shell_open("ms-settings:taskbar", None, None, None);
                                    })
                                    .child("Choose which icons show on the bar…"),
                            )
                            .with_animation(
                                ElementId::NamedInteger("tray-overflow-enter".into(), self.opened),
                                Animation::new(Duration::from_millis(if crate::win32::animations_enabled() {
                                    160
                                } else {
                                    1
                                }))
                                .with_easing(ease_out_quint()),
                                |panel, delta| panel.opacity(delta).mt(px(-6. * (1. - delta))),
                            ),
                    ),
            )
            .with_priority(2)
        });

        let escape = entity.clone();
        div()
            .id("tray")
            .role(Role::Group)
            .aria_label("Notification icons")
            .on_key_down(move |event, window, cx| {
                if event.keystroke.key == "escape" && escape.read(cx).overflow.is_some() {
                    cx.stop_propagation();
                    escape.update(cx, |this, cx| {
                        this.close_overflow(cx);
                        window.focus(&this.chevron, cx);
                    });
                }
            })
            .flex()
            .items_center()
            .gap(px(2.))
            .children(chevron)
            .children(bar_icons)
            .children(popover)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_wings_move_icons_into_overflow_in_whole_steps() {
        assert_eq!(tray_capacity(120.), 0);
        assert_eq!(tray_capacity(267.), 0);
        assert_eq!(tray_capacity(268.), 1);
        assert_eq!(tray_capacity(352.), 4);
        assert_eq!(tray_capacity(900.), MAX_IN_BAR);
    }
}
