//! The bell in the top bar and its notification center (`crate::notifications`): the toasts Windows is holding,
//! newest first, with dismiss and clear all. Clicking a toast opens its app. Without access it says why and offers
//! the way to grant it; a build without the Helios package offers Windows' own notification center.
//!
//! It is its own entity, so a toast arriving repaints only the bell.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor as Corner, Context, ElementId, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Point, Render, Role, StatefulInteractiveElement, Styled, Subscription, Window,
    anchored, deferred, div, px,
};

use super::widgets::tooltip;
use crate::notifications::{self, Access, Toast};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, floating_theme, glyph, hsla, icon, popover_surface};

const BUTTON: f32 = 26.;
const WIDTH: f32 = 340.;
/// Without Windows' change events, the history is read this often (and whenever the center opens).
const POLL: Duration = Duration::from_secs(60);

pub struct NotificationBell {
    store: Entity<Store>,
    panel_bounds: gpui::ScrollHandle,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    access: Option<Access>,
    toasts: Vec<Toast>,
    /// Where the center opens (under the bell), while it is open.
    open: Option<Point<Pixels>>,
    closed_at: Option<Instant>,
    reading: bool,
    /// A change arrived while reading: read again after.
    again: bool,
    /// Windows says when toasts change (otherwise the bell polls).
    watching: bool,
    changes: UnboundedSender<()>,
    /// Windows Focus is on; `None` when this Windows has no Focus. (Focus usually silences banners, but people can
    /// keep them, so the bell does not claim they are silenced.)
    dnd: Option<bool>,
    /// Windows says when Focus changes (otherwise the slow poll reads it).
    focus_watching: bool,
    /// Counts dismissals, so a history read that started before one cannot bring the toast back.
    mutations: u64,
    /// Move focus into the center at its next paint (opened from the keyboard or Quick Access).
    focus_on_open: bool,
    _subscriptions: Vec<Subscription>,
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

impl NotificationBell {
    pub fn new(store: Entity<Store>, is_main_host: bool, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, move |this, _, event, cx| match event {
                StoreEvent::OpenNotifications if is_main_host => {
                    if this.open.is_none() {
                        this.open = Some(gpui::point(px(f32::MAX), px(0.)));
                        this.refresh(cx);
                    }
                    this.focus_on_open = true;
                    cx.notify();
                }
                StoreEvent::ResetView | StoreEvent::Drawer if this.open.take().is_some() => cx.notify(),
                _ => {}
            }),
        ];
        let (changes, mut changed) = unbounded::<()>();
        // Windows' change events (once watching) and the slow poll both end in a read.
        cx.spawn(async move |this, cx| {
            while changed.next().await.is_some() {
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            loop {
                executor.timer(POLL).await;
                let Ok(()) = this.update(cx, |this, cx| {
                    if !this.watching {
                        this.refresh(cx);
                    } else {
                        // Windows sends no change event when access is taken away: check it, so toasts read
                        // while it was allowed do not stay on screen.
                        this.recheck_access(cx);
                    }
                    if !this.focus_watching && this.dnd.is_some() {
                        this.follow_focus(cx);
                    }
                }) else {
                    break;
                };
            }
        })
        .detach();
        let mut bell = Self {
            store,
            panel_bounds: gpui::ScrollHandle::new(),
            focus: cx.focus_handle(),
            previous_focus: None,
            access: None,
            toasts: Vec::new(),
            open: None,
            closed_at: None,
            reading: false,
            again: false,
            watching: false,
            changes,
            focus_on_open: false,
            dnd: None,
            focus_watching: false,
            mutations: 0,
            _subscriptions: subscriptions,
        };
        if is_main_host && std::env::var("HELIOS_SHELL_OPEN").is_ok_and(|v| v == "notifications") {
            bell.open = Some(gpui::point(px(f32::MAX), px(0.)));
        }
        bell.refresh(cx);
        bell.follow_focus(cx);
        bell
    }

    /// Reads Windows Focus and follows it from then on. When Windows will not say when it changes, the slow poll calls
    /// this again (reading it, and trying to follow it once more).
    fn follow_focus(&mut self, cx: &mut Context<Self>) {
        let (changes, mut changed) = unbounded::<bool>();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let (dnd, watching) = executor
                .spawn(async move {
                    // Follow first, then read: a change in between is not lost.
                    let watching = crate::focus::watch(changes);
                    (crate::focus::active(), watching)
                })
                .await;
            if this
                .update(cx, |this, cx| {
                    this.focus_watching = watching;
                    this.set_dnd(dnd, cx);
                })
                .is_err()
            {
                return;
            }
            while let Some(on) = changed.next().await {
                if this.update(cx, |this, cx| this.set_dnd(Some(on), cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn set_dnd(&mut self, dnd: Option<bool>, cx: &mut Context<Self>) {
        if self.dnd != dnd {
            self.dnd = dnd;
            cx.notify();
        }
    }

    /// Reads the access and the history in the background (and starts watching once allowed).
    /// While watching, reads only the access status (cheap). Taken away: the toasts read while it was allowed go.
    /// Given back: read again (the change registration stays for the life of the process, so it is not made twice).
    fn recheck_access(&mut self, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let access = executor.spawn(async move { notifications::access() }).await;
            let _ = this.update(cx, |this, cx| {
                if this.access == Some(access) {
                    return;
                }
                if access == Access::Allowed {
                    this.refresh(cx);
                } else {
                    eprintln!("helios-gpui-shell: notification access {access:?}");
                    this.access = Some(access);
                    this.toasts.clear();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        let mutations = self.mutations;
        let watch = (!self.watching).then(|| self.changes.clone());
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let (access, toasts, watching) = executor
                .spawn(async move {
                    let access = notifications::access();
                    // Watch before reading, so a toast that arrives in between still says so.
                    let watching = match watch {
                        Some(changes) if access == Access::Allowed => notifications::watch(changes),
                        _ => false,
                    };
                    let toasts = if access == Access::Allowed { notifications::toasts() } else { Vec::new() };
                    (access, toasts, watching)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                this.watching |= watching;
                if this.mutations != mutations {
                    // A dismissal ran meanwhile: this read may still hold its toast. Read again.
                    this.again = true;
                } else if this.access != Some(access) || this.toasts != toasts {
                    if this.access != Some(access) {
                        eprintln!("helios-gpui-shell: notification access {access:?}");
                    }
                    this.access = Some(access);
                    this.toasts = toasts;
                    cx.notify();
                }
                if std::mem::take(&mut this.again) {
                    this.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn toggle(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            self.closed_at = Some(Instant::now());
        } else if self.closed_at.is_none_or(|at| at.elapsed() > Duration::from_millis(250)) {
            self.open = Some(at);
            self.focus_on_open = true;
            self.refresh(cx);
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            self.closed_at = Some(Instant::now());
            self.focus_on_open = false;
            cx.notify();
        }
    }

    fn close_restoring_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focus.contains_focused(window, cx);
        self.close(cx);
        if had_focus {
            if let Some(previous) = self.previous_focus.take() {
                window.focus(&previous, cx);
            } else {
                window.blur(cx);
            }
        } else {
            self.previous_focus = None;
        }
    }

    fn dismiss(&mut self, id: u32, cx: &mut Context<Self>) {
        self.toasts.retain(|toast| toast.id != id);
        self.remove(vec![id], cx);
    }

    /// Clears the toasts the center shows (not the rest of Windows' history, which may hold toasts it leaves out).
    fn clear(&mut self, cx: &mut Context<Self>) {
        let ids = self.toasts.drain(..).map(|toast| toast.id).collect();
        self.remove(ids, cx);
    }

    /// Removes toasts from Windows' history on a worker, then reads the history again: a toast Windows kept comes back.
    fn remove(&mut self, ids: Vec<u32>, cx: &mut Context<Self>) {
        self.mutations += 1;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            if !executor.spawn(async move { notifications::dismiss(&ids) }).await {
                eprintln!("helios-gpui-shell: Windows kept a notification Helios removed");
            }
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        })
        .detach();
    }

    /// Asks Windows for access; when it does not grant it (refused before, or no prompt for this kind of app), opens
    /// the privacy page where it can be turned on.
    fn allow(&mut self, cx: &mut Context<Self>) {
        // Windows wants the request made here, on the UI thread; the wait for the answer runs on a worker.
        let answer = notifications::request_access();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let access = executor.spawn(async move { answer() }).await;
            if access != Access::Allowed {
                let _ = this
                    .update(cx, |this, cx| super::open_windows(&this.store, "ms-settings:privacy-notifications", cx));
            }
            let _ = this.update(cx, |this, cx| this.refresh(cx));
        })
        .detach();
    }

    fn badge(&self) -> usize {
        self.toasts.len()
    }
}

/// One toast: app and age, title, body; click opens the app, the cross dismisses it.
fn card(t: &helios_theme::Theme, toast: &Toast, now: i64, entity: Entity<NotificationBell>) -> impl IntoElement {
    let ring = hsla(t.color.accent_bright);
    let id = toast.id;
    let aumid = toast.aumid.clone();
    let opens = !aumid.is_empty();
    let after = entity.clone();
    let app = if toast.app.is_empty() { "App".to_string() } else { toast.app.clone() };
    let label = if toast.body.is_empty() {
        format!("{app}: {}", toast.title)
    } else {
        format!("{app}: {}. {}", toast.title, toast.body)
    };
    div()
        .id(ElementId::NamedInteger("toast".into(), id as u64))
        .role(Role::ListItem)
        .aria_label(label)
        .when(opens, |this| this.aria_description("Opens the app."))
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
        .p(px(10.))
        .flex()
        .gap(px(8.))
        .rounded(px(t.metrics.control_radius))
        .bg(gpui::white().opacity(0.04))
        .when(opens, |this| this.cursor_pointer().hover(|s| s.bg(gpui::white().opacity(0.08))))
        .on_click(move |_, _, cx| {
            if !aumid.is_empty() {
                after.update(cx, |this, cx| {
                    if super::open_windows(&this.store, &format!("shell:AppsFolder\\{aumid}"), cx) {
                        this.close(cx);
                    }
                });
            }
        })
        .on_key_down({
            let entity = entity.clone();
            move |event, _, cx| {
                if event.keystroke.key == "delete" {
                    entity.update(cx, |this, cx| this.dismiss(id, cx));
                    cx.stop_propagation();
                }
            }
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .text_color(hsla(t.color.text_secondary))
                        .child(div().flex_1().min_w_0().truncate().child(app))
                        .child(div().flex_none().child(notifications::ago(toast.time, now))),
                )
                .when(!toast.title.is_empty(), |this| {
                    this.child(
                        div()
                            .text_size(px(t.type_scale.label))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .line_clamp(2)
                            .child(toast.title.clone()),
                    )
                })
                .when(!toast.body.is_empty(), |this| {
                    this.child(
                        div()
                            .text_size(px(12.))
                            .text_color(hsla(t.color.text_body))
                            .line_clamp(3)
                            .child(toast.body.clone()),
                    )
                }),
        )
        .child(
            div()
                .id(ElementId::NamedInteger("toast-dismiss".into(), id as u64))
                .role(Role::Button)
                .aria_label("Dismiss")
                .tab_index(0)
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(ring))
                .flex_none()
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.metrics.control_radius))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.1)))
                .tooltip(tooltip("Dismiss"))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    entity.update(cx, |this, cx| this.dismiss(id, cx));
                })
                .child(icon(glyph::CLOSE, 11., hsla(t.color.text_secondary))),
        )
}

/// Windows Focus (which silences banners): its state, and Windows' Focus settings to change it (Windows lets only
/// its own apps start or end a session).
fn dnd_row(store: Entity<Store>, t: &helios_theme::Theme, on: bool) -> impl IntoElement {
    let ring = hsla(t.color.accent_bright);
    div()
        .id("notifications-dnd")
        .role(Role::Link)
        .aria_label(if on {
            "Focus is on. Change it in Windows settings."
        } else {
            "Focus is off. Start it in Windows settings."
        })
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
        .h(px(30.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(t.metrics.control_radius))
        .bg(if on { hsla(t.color.accent).opacity(0.18) } else { gpui::white().opacity(0.04) })
        .cursor_pointer()
        .hover(|s| s.bg(gpui::white().opacity(0.08)))
        .tooltip(tooltip("Focus settings"))
        .on_click(move |_, _, cx| {
            super::open_windows(&store, "ms-settings:focus", cx);
        })
        .child(icon(if on { glyph::BELL_OFF } else { glyph::BELL }, 13., hsla(t.color.text_body)))
        .child(div().flex_1().text_size(px(12.)).text_color(hsla(t.color.text_body)).child(if on {
            "Focus is on"
        } else {
            "Focus is off"
        }))
        .child(icon(glyph::CHEVRON, 12., hsla(t.color.text_secondary)))
}

/// A quiet line of text with an optional action under it.
fn note(t: &helios_theme::Theme, glyph: &'static str, text: &'static str) -> gpui::Div {
    div()
        .py(px(14.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .child(icon(glyph, 20., hsla(t.color.text_secondary)))
        .child(div().text_size(px(12.)).text_color(hsla(t.color.text_secondary)).text_center().child(text))
}

fn link(
    t: &helios_theme::Theme,
    id: &'static str,
    text: &'static str,
    action: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let ring = hsla(t.color.accent_bright);
    div()
        .id(id)
        .role(Role::Link)
        .aria_label(text)
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible(move |s| s.border_color(ring))
        .rounded(px(t.metrics.control_radius))
        .px(px(4.))
        .text_size(px(11.))
        .text_color(hsla(t.color.text_secondary))
        .cursor_pointer()
        .hover(|s| s.text_color(hsla(t.color.text_primary)))
        .on_click(move |_, window, cx| action(window, cx))
        .child(text)
}

impl Render for NotificationBell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        let entity = cx.entity();
        let count = self.badge();
        let access = self.access;
        let is_open = self.open.is_some();
        let silenced = self.dnd == Some(true);
        // The crossed-out bell means Helios cannot show notifications; Focus may still let banners through.
        let quiet = matches!(access, Some(Access::Denied | Access::Unavailable));

        let toggle = entity.clone();
        let keyboard = entity.clone();
        let bell = div()
            .id("notification-bell")
            .role(Role::Button)
            .aria_label(match count {
                0 => "Notifications".to_string(),
                1 => "Notifications, 1 new".to_string(),
                n => format!("Notifications, {n} new"),
            })
            .aria_expanded(is_open)
            .tab_index(0)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .relative()
            .size(px(BUTTON))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(t.metrics.control_radius))
            .cursor_pointer()
            .when(is_open, |this| this.bg(hsla(t.color.accent).opacity(0.22)))
            .hover(|s| s.bg(gpui::white().opacity(0.06)))
            .when(silenced, |this| this.aria_description("Focus is on."))
            .tooltip(tooltip(if silenced { "Notifications (Focus is on)" } else { "Notifications" }))
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                window.prevent_default();
                toggle.update(cx, |this, cx| this.toggle(event.position, cx));
            })
            .on_click(move |event, _, cx| {
                if let gpui::ClickEvent::Keyboard(event) = event {
                    let at = event.bounds.bottom_left();
                    keyboard.update(cx, |this, cx| this.toggle(at, cx));
                }
            })
            .child(icon(if quiet { glyph::BELL_OFF } else { glyph::BELL }, 14., hsla(t.color.text_body)))
            .when(count > 0, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(1.))
                        .right(px(1.))
                        .min_w(px(13.))
                        .h(px(13.))
                        .px(px(3.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(hsla(t.color.accent))
                        .text_size(px(9.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(hsla(t.color.text_primary))
                        .child(if count > 9 { "9+".to_string() } else { count.to_string() }),
                )
            });

        div().flex().items_center().child(bell)
    }
}

impl super::bar_popup::Panel for NotificationBell {
    const ROOT_TAB_TRAVERSAL: bool = true;

    fn active(&self) -> Option<(&gpui::ScrollHandle, &FocusHandle)> {
        self.open.is_some().then_some((&self.panel_bounds, &self.focus))
    }
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.close(cx);
    }
    fn body(&mut self, progress: f32, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = floating_theme(cx);
        let entity = cx.entity();
        let count = self.badge();
        let access = self.access;
        let popover = self.open.map(|at| {
            if std::mem::take(&mut self.focus_on_open) {
                if !self.focus.contains_focused(window, cx) {
                    self.previous_focus = window.focused(cx);
                }
                window.focus(&self.focus, cx);
            }
            let close = entity.clone();
            let escape = entity.clone();
            let escape_action = entity.clone();
            let viewport = window.viewport_size();
            let now = now();
            let header = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(t.type_scale.label))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.color.text_primary))
                        .child("Notifications"),
                )
                .when(count > 0, |this| {
                    let clear = entity.clone();
                    this.child(
                        div()
                            .id("notifications-clear")
                            .role(Role::Button)
                            .aria_label("Clear all notifications")
                            .tab_index(0)
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                            .h(px(22.))
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .rounded(px(t.metrics.control_radius))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(hsla(t.color.text_secondary))
                            .hover(|s| s.bg(gpui::white().opacity(0.08)).text_color(hsla(t.color.text_primary)))
                            .on_click(move |_, _, cx| clear.update(cx, |this, cx| this.clear(cx)))
                            .child(icon(glyph::CLEAR, 12., hsla(t.color.text_secondary)))
                            .child("Clear all"),
                    )
                });
            let body = match access {
                None => note(&t, glyph::BELL, "Reading notifications…").into_any_element(),
                Some(Access::Allowed) if self.toasts.is_empty() => {
                    note(&t, glyph::BELL_OFF, "No new notifications").into_any_element()
                }
                Some(Access::Allowed) => div()
                    .id("notifications-list")
                    .role(Role::List)
                    .aria_label("Notifications")
                    .max_h(px((viewport.height.as_f32() * 0.6).max(200.)))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(self.toasts.iter().map(|toast| card(&t, toast, now, entity.clone())))
                    .into_any_element(),
                Some(Access::Unspecified | Access::Denied) => {
                    let allow = entity.clone();
                    let open = entity.clone();
                    note(
                        &t,
                        glyph::BELL_OFF,
                        "Helios needs your permission to show the notifications Windows is holding.",
                    )
                    .child(
                        div()
                            .id("notifications-allow")
                            .role(Role::Button)
                            .aria_label("Allow access")
                            .tab_index(0)
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                            .h(px(28.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(t.metrics.control_radius))
                            .bg(hsla(t.color.accent))
                            .cursor_pointer()
                            .hover(|s| s.bg(hsla(t.color.accent_bright)))
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .on_click(move |_, _, cx| allow.update(cx, |this, cx| this.allow(cx)))
                            .child("Allow access"),
                    )
                    // Without access, Windows' own notification center still has them.
                    .child(link(&t, "notifications-windows", "Open Windows' notifications", move |_, cx| {
                        open.update(cx, |this, cx| {
                            if super::open_windows(&this.store, "ms-actioncenter:", cx) {
                                this.close(cx);
                            }
                        });
                    }))
                    .into_any_element()
                }
                Some(Access::Unavailable) => {
                    let open = entity.clone();
                    note(
                        &t,
                        glyph::BELL_OFF,
                        "This copy of Helios runs without its package, so Windows keeps notifications to itself.",
                    )
                    .child(link(&t, "notifications-windows", "Open Windows' notifications", move |_, cx| {
                        open.update(cx, |this, cx| {
                            if super::open_windows(&this.store, "ms-actioncenter:", cx) {
                                this.close(cx);
                            }
                        });
                    }))
                    .into_any_element()
                }
            };
            deferred(
                anchored()
                    .anchor(Corner::TopRight)
                    .position(gpui::point(at.x.min(viewport.width) + px(BUTTON), px(t.metrics.top_bar_height + 6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(
                        popover_surface(&t)
                            .id("notifications-panel")
                            .relative()
                            .top(px(-8. * (1. - progress)))
                            .when(t.color.glass_elevated.alpha() < 1., |s| s.opacity(progress))
                            .track_scroll(&self.panel_bounds)
                            .track_focus(&self.focus)
                            .role(Role::Dialog)
                            .aria_label("Notifications")
                            .occlude()
                            .w(px(WIDTH * (0.97 + 0.03 * progress)))
                            .p(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .on_mouse_down_out(move |_, window, cx| {
                                close.update(cx, |this, cx| this.close_restoring_focus(window, cx))
                            })
                            .on_action(move |_: &crate::CloseOverlay, window, cx| {
                                cx.stop_propagation();
                                escape_action.update(cx, |this, cx| this.close_restoring_focus(window, cx));
                            })
                            .on_key_down(move |event, window, cx| {
                                if event.keystroke.key == "escape" {
                                    escape.update(cx, |this, cx| this.close_restoring_focus(window, cx));
                                    cx.stop_propagation();
                                }
                            })
                            .child(header)
                            .children(self.dnd.map(|on| dnd_row(self.store.clone(), &t, on)))
                            .child(body)
                            .child(div().flex().justify_end().child(link(
                                &t,
                                "notifications-settings",
                                "Notification settings…",
                                {
                                    let store = self.store.clone();
                                    move |_, cx| {
                                        super::open_windows(&store, "ms-settings:notifications", cx);
                                    }
                                },
                            ))),
                    ),
            )
            .with_priority(2)
        });

        popover.map(IntoElement::into_any_element).unwrap_or_else(|| div().into_any_element())
    }
}
