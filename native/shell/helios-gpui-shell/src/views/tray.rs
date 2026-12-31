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
    AppContext, Bounds, Context, ElementId, Entity, FocusHandle, ImageSource, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Point, Render, RenderImage, Role, StatefulInteractiveElement, Styled,
    Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img, px, size,
};

use super::widgets::tooltip;
use crate::stage::Surface;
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
    capacity: usize,
    count: usize,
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
                StoreEvent::ResetView | StoreEvent::Drawer | StoreEvent::Palette if this.overflow.take().is_some() => {
                    cx.notify()
                }
                _ => {}
            }),
        ];
        Self {
            store,
            overflow: None,
            closed_at: None,
            opened: 0,
            chevron: cx.focus_handle(),
            capacity: 0,
            count: 0,
            _subscriptions: subscriptions,
        }
    }

    fn toggle_overflow(&mut self, at: Point<Pixels>, window: &Window, cx: &mut Context<Self>) {
        if self.overflow.take().is_some() {
            self.closed_at = Some(Instant::now());
        } else if self.closed_at.is_none_or(|at| at.elapsed() > Duration::from_millis(250)) {
            self.overflow = Some(at);
            self.opened += 1;
            let owner = cx.entity();
            let opened = self.opened;
            let desktop = window.window_handle();
            cx.defer(move |cx| {
                if owner.read(cx).opened == opened
                    && owner.read(cx).overflow.is_some()
                    && open_panel(owner.clone(), opened, desktop, cx).is_err()
                {
                    owner.update(cx, |this, cx| this.close_overflow(cx));
                }
            });
        }
        cx.notify();
    }

    fn close_overflow(&mut self, cx: &mut Context<Self>) {
        if self.overflow.take().is_some() {
            self.closed_at = Some(Instant::now());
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
    store: Entity<Store>,
    item: &TrayItem,
    image: Option<Arc<RenderImage>>,
    after: impl Fn(Click, &mut Window, &mut gpui::App) + Clone + 'static,
) -> impl IntoElement {
    let label = item.label();
    let tip = if item.tip.trim().is_empty() { label.clone() } else { item.tip.trim().to_string() };
    let hover = item.clone();
    let snapshot = item.clone();
    let send = move |click, at, window: &mut Window, cx: &mut gpui::App| {
        // Resolve against the live model. A stale hit must never go to a recycled HWND.
        let current =
            store.read(cx).tray.iter().find(|i| {
                i.key == snapshot.key && i.hwnd == snapshot.hwnd && i.process == snapshot.process && !i.hidden
            });
        if current.is_some_and(|item| tray::activate(item, click, at)) {
            after(click, window, cx);
        } else {
            store.update(cx, |s, cx| {
                s.notice = Some(format!(
                    "{} is no longer responding to tray clicks. Reopen the app and try again.",
                    snapshot.label()
                ));
                cx.emit(StoreEvent::Hub);
            });
        }
    };
    let right = send.clone();
    let menu = send.clone();
    let anchor = std::rc::Rc::new(std::cell::Cell::new(None));
    let painted = anchor.clone();
    let ring = hsla(t.color.accent_bright);
    div()
        .on_children_prepainted(move |children, _, _| {
            painted.set(children.first().map(|bounds| bounds.center()));
        })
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
            let click = match event {
                gpui::ClickEvent::Mouse(_) if !event.standard_click() => return,
                gpui::ClickEvent::Mouse(_) if event.click_count() >= 2 => Click::Double,
                gpui::ClickEvent::Keyboard(_) => Click::Key,
                _ => Click::Left,
            };
            cx.stop_propagation();
            send(click, crate::win32::to_screen(window, event.position()), window, cx);
        })
        .on_mouse_down(MouseButton::Right, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            right(Click::Right, crate::win32::to_screen(window, event.position), window, cx);
        })
        .on_key_down(move |event, window, cx| {
            let keys = &event.keystroke;
            if keys.key == "f10" && keys.modifiers.shift || keys.key == "menu" {
                let at = anchor.get().and_then(|at| crate::win32::to_screen(window, at));
                menu(Click::Right, at, window, cx);
                window.prevent_default();
                cx.stop_propagation();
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
        let center =
            crate::pixelperch::preview_look(cx).map_or(220., |look| crate::pixelperch::island_room(&look.island));
        let wing = (f32::from(window.viewport_size().width) - center) / 2. - t.metrics.margin_x;
        let capacity = tray_capacity(wing);
        self.capacity = capacity;
        if bar.len() > capacity {
            overflow.splice(0..0, bar.drain(capacity..));
        }
        let image = |item: &TrayItem| store.tray_image(&item.key);
        let entity = cx.entity();
        let none = |_: Click, _: &mut Window, _: &mut gpui::App| {};
        let bar_icons: Vec<_> =
            bar.iter().map(|item| icon_button(&t, self.store.clone(), item, image(item), none)).collect();
        self.count = overflow.len();
        if overflow.is_empty() {
            self.overflow = None;
        }
        let open = self.overflow.is_some();

        let chevron = (!overflow.is_empty()).then(|| {
            let toggle = entity.clone();
            let keyboard = entity.clone();
            let context = entity.clone();
            let outside = entity.clone();
            div()
                .id("tray-overflow")
                .track_focus(&self.chevron)
                .role(Role::Button)
                .aria_label(format!("Show hidden icons ({})", overflow.len()))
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
                .when(open, |button| {
                    button.on_mouse_down_out(move |_, _, cx| {
                        outside.update(cx, |this, cx| this.close_overflow(cx));
                    })
                })
                .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    context.update(cx, |this, cx| this.toggle_overflow(event.position, window, cx));
                })
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    toggle.update(cx, |this, cx| this.toggle_overflow(event.position, window, cx));
                })
                .on_click(move |event, window, cx| {
                    if let gpui::ClickEvent::Keyboard(event) = event {
                        let at = event.bounds.bottom_left();
                        keyboard.update(cx, |this, cx| this.toggle_overflow(at, window, cx));
                    }
                })
                .child(icon(glyph::TRAY, 14., hsla(t.color.text_body)))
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
            .into_any_element()
    }
}

// The desktop stays pinned below apps. Only this small window enters the topmost band.
struct TrayPanel {
    motion: crate::glide::Glide,
    owner: Entity<TrayIsland>,
    opened: u64,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

const PANEL_WIDTH: f32 = COLUMNS as f32 * (BUTTON + 4.) + 20.;
fn panel_bounds(x: Pixels, bar: f32, bottom: bool, viewport: gpui::Size<Pixels>, count: usize) -> Bounds<Pixels> {
    let left = (x + px(BUTTON) - px(PANEL_WIDTH)).min(viewport.width - px(PANEL_WIDTH + 8.)).max(px(8.));
    let clearance = px(bar + 6.);
    let height =
        px(56. + count.div_ceil(COLUMNS) as f32 * (BUTTON + 4.)).min(viewport.height - clearance - px(8.)).max(px(1.));
    let top = if bottom { (viewport.height - clearance - height).max(px(8.)) } else { clearance };
    Bounds::new(gpui::point(left, top), size(px(PANEL_WIDTH), height))
}

fn open_panel(
    owner: Entity<TrayIsland>,
    opened: u64,
    desktop: gpui::AnyWindowHandle,
    cx: &mut gpui::App,
) -> anyhow::Result<()> {
    let island = owner.read(cx);
    let Some(at) = island.overflow else { return Ok(()) };
    let t = floating_theme(cx);
    let store = island.store.clone();
    let count = island.count;
    let (mut bounds, origin, display_id) = desktop.update(cx, |_, window, cx| {
        let layout = super::stage::layout(&store, window, cx);
        let bar = layout.bar.thickness(&t.metrics, layout.bar_edge);
        let bounds =
            panel_bounds(at.x, bar, layout.bar_edge == crate::stage::Edge::Bottom, window.viewport_size(), count);
        let (x, y) = crate::win32::to_screen(window, gpui::point(px(0.), px(0.))).unwrap_or_default();
        let scale = window.scale_factor();
        (
            bounds,
            gpui::point(px(x as f32 / scale), px(y as f32 / scale)),
            window.display(cx).map(|display| display.id()),
        )
    })?;
    bounds.origin += origin;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        display_id,
        kind: WindowKind::PopUp,
        titlebar: None,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        if let Some(hwnd) = crate::win32::hwnd_of(window) {
            use windows::Win32::UI::WindowsAndMessaging::*;
            // SAFETY: this is the new popup, never the desktop or the foreground app.
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
                let _ = SetForegroundWindow(hwnd);
            }
        }
        cx.new(|cx: &mut Context<TrayPanel>| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let subscriptions = vec![
                cx.observe(&owner, |_, _, cx| cx.notify()),
                cx.observe_window_activation(window, |this, window, cx| {
                    if !window.is_window_active() {
                        this.owner.update(cx, |island, cx| {
                            if island.opened == this.opened {
                                island.close_overflow(cx);
                            }
                        });
                    }
                }),
            ];
            TrayPanel {
                motion: crate::glide::Glide::at(0., Instant::now()),
                owner,
                opened,
                focus,
                _subscriptions: subscriptions,
            }
        })
    })?;
    Ok(())
}

impl Render for TrayPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = self.owner.clone();
        let island = entity.read(cx);
        if island.overflow.is_none() || island.opened != self.opened {
            window.remove_window();
            return div().into_any_element();
        }
        let now = Instant::now();
        self.motion.retarget(1., Duration::from_millis(115), crate::win32::animations_enabled(), now);
        let (p, moving) = self.motion.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let store = island.store.read(cx);
        let (bar, mut overflow) = tray::split(&store.tray);
        overflow.splice(0..0, bar.into_iter().skip(island.capacity));
        let t = floating_theme(cx);
        let close_after = entity.clone();
        let escape_key = entity.clone();
        let escape_action = entity.clone();
        let after = move |click: Click, _: &mut Window, cx: &mut gpui::App| {
            close_after.update(cx, |this, cx| this.after_click(click, cx))
        };
        let cells: Vec<_> = overflow
            .into_iter()
            .map(|item| icon_button(&t, island.store.clone(), item, store.tray_image(&item.key), after.clone()))
            .collect();
        popover_surface(&t)
            .id("tray-overflow-panel")
            .track_focus(&self.focus)
            .role(Role::Dialog)
            .aria_label("Hidden icons")
            .occlude()
            .w_full()
            .max_h(window.viewport_size().height)
            .overflow_y_scroll()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_action(move |_: &crate::CloseOverlay, _window, cx| {
                cx.stop_propagation();
                escape_action.update(cx, |this, cx| {
                    this.close_overflow(cx);
                });
            })
            .on_key_down(move |event, window, cx| match event.keystroke.key.as_str() {
                "escape" => {
                    cx.stop_propagation();
                    escape_key.update(cx, |this, cx| {
                        this.close_overflow(cx);
                    });
                }
                "tab" => {
                    cx.stop_propagation();
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                }
                _ => {}
            })
            .child(div().flex_none().flex().flex_wrap().gap(px(4.)).children(cells))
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
            .opacity(if t.color.glass_elevated.alpha() < 1. { p } else { 1. })
            .mt(px(-8. * (1. - p)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_stays_below_bar_and_scrolls_within_the_screen() {
        let viewport = size(px(1280.), px(720.));
        let first = panel_bounds(px(1279.), 42., false, viewport, COLUMNS);
        assert_eq!(first.right(), px(1272.));
        assert_eq!(first.top(), px(48.));
        let second = panel_bounds(px(900.), 42., false, viewport, COLUMNS + 1);
        assert_eq!(second.size.height - first.size.height, px(BUTTON + 4.));
        assert_eq!(panel_bounds(px(900.), 42., false, viewport, 200).bottom(), px(712.));
        let lower = panel_bounds(px(0.), 42., true, viewport, 200);
        assert_eq!(lower.top(), px(8.));
        assert_eq!(lower.left(), px(8.));
        assert_eq!(lower.bottom(), px(672.));
    }

    #[test]
    fn small_wings_move_icons_into_overflow_in_whole_steps() {
        assert_eq!(tray_capacity(120.), 0);
        assert_eq!(tray_capacity(267.), 0);
        assert_eq!(tray_capacity(268.), 1);
        assert_eq!(tray_capacity(352.), 4);
        assert_eq!(tray_capacity(900.), MAX_IN_BAR);
    }
}
