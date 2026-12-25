//! The dock: a tinted glass surface holding the Helios mark (All apps), the pinned and running apps, and the desktops as a
//! row of dots. Only the app artwork moves, so pointer targets stay fixed. Status and system controls live in the
//! top bar, so the dock carries nothing that repeats them.
//!
//! The selected desktop is a capsule that glides to the next dot when the workspace changes (`glide.rs`): its name
//! changes at once, and a quick switch back bends the glide from where it is. Hovering or focusing a dot names it in
//! the fixed-width label beside the row, so nothing in the dock shifts.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::AppContext as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Bounds, Context, Entity, FocusHandle, FontWeight, ImageSource, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, ParentElement, Pixels, Point, Render, RenderImage, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, WindowVisibility, anchored, deferred, div, img,
    linear_color_stop, linear_gradient, point, px, size,
};

use super::dock_preview::LiveThumbnail;
use super::widgets::{MenuItem, MenuState, render_menu, tab_key, tooltip};
use crate::glide::{self, Glide};
use crate::store::{DockApp, Store, StoreEvent};
use crate::theme::{ThemeGlobal, bar_theme, glass_shadow, glyph, hsla, icon, mix};
use crate::win32;

/// One app's slot, and the artwork inside it at rest.
// Include the visual gap in the hit target so a sweep never falls between two apps.
const SLOT: f32 = 52.;
const ICON: f32 = 34.;

const WAVE_DURATION: Duration = Duration::from_millis(160);
const TRACK_DURATION: Duration = Duration::from_millis(78);
const PREVIEW_ENTER: Duration = Duration::from_millis(180);
const PREVIEW_EXIT: Duration = Duration::from_millis(140);
const MAX_PRESENT_FAILURES: u8 = 3;
const PREVIEW_CARD_GAP: f32 = 6.;
const MIN_PREVIEW_WIDTH: f32 = 156.;
const MAX_PREVIEWS: usize = 4;
/// One desktop's target in the row (it never changes width, so the row never reflows).
const DESKTOP_SLOT: f32 = 24.;
/// The selected desktop's capsule; the others are 6 px dots.
const MARKER: f32 = 18.;
/// The name beside the row: a fixed width, so naming another desktop on hover never moves the dock.
const DESKTOP_NAME: f32 = 96.;

/// Where the capsule sits for the desktop at `index`.
fn marker_width(x: f32, active: usize) -> f32 {
    MARKER - (x - marker_x(active)).abs().min(MARKER - 6.)
}

fn marker_x(index: usize) -> f32 {
    index as f32 * DESKTOP_SLOT + (DESKTOP_SLOT - MARKER) / 2.
}

#[derive(Clone, Copy, Default)]
struct Wave {
    x: f32,
    strength: f32,
}

impl Wave {
    fn amount(self, index: usize) -> f32 {
        let distance = (self.x - index as f32 * SLOT).abs();
        // Cosine falloff adapted from PixelPerch's taskbar/lens.rs, Copyright (c) 2026 Rover1218.
        // MIT license: native/vendor/pixelperch/LICENSE, shipped with the PixelPerch notices.
        let fraction = (distance / (2. * SLOT)).min(1.);
        let weight = if fraction == 1. { 0. } else { (fraction * std::f32::consts::FRAC_PI_2).cos() };
        self.strength * weight * weight
    }
}

// Tracking and lift have independent clocks. Pointer movement must not
// restart the reveal on every mouse event.
struct Motion {
    position: Glide,
    lift: Glide,
    target: Option<f32>,
    enabled: bool,
}

impl Motion {
    fn new(now: Instant) -> Self {
        Self { position: Glide::at(0., now), lift: Glide::at(0., now), target: None, enabled: true }
    }

    fn sample(&self, now: Instant) -> (Wave, bool) {
        let (x, tracking) = self.position.sample(now);
        let (strength, lifting) = self.lift.sample(now);
        (Wave { x, strength }, tracking || lifting)
    }

    fn retarget(&mut self, x: Option<f32>, now: Instant) {
        let (current, _) = self.sample(now);
        // Never sweep over unrelated icons on a jump between distant slots.
        let track = self.enabled && current.strength > 0. && x.is_some_and(|x| (current.x - x).abs() <= 2. * SLOT);
        self.position.spring_to(x.unwrap_or(current.x), TRACK_DURATION, track, now);
        self.lift.spring_to(if x.is_some() && self.enabled { 1. } else { 0. }, WAVE_DURATION, self.enabled, now);
        self.target = x;
    }
}

struct Card {
    source: Option<(isize, u32, bool)>,
    title: String,
    image: Option<LiveThumbnail>,
    present_failures: u8,
}

struct Hover {
    id: String,
    index: usize,
}

fn card_source(window: &win32::TaskWindow) -> (isize, u32, bool) {
    (window.hwnd, window.pid, window.minimized)
}

// The preview and rail overlap. Test geometry instead of depending on which
// element receives its hover-exit event first.
fn over_picker(anchor: Bounds<Pixels>, cards: Bounds<Pixels>, point: Point<Pixels>) -> bool {
    anchor.contains(&point) || cards.contains(&point)
}

fn preview_task(windows: &[win32::TaskWindow], hwnd: isize, pid: u32) -> Option<&win32::TaskWindow> {
    windows.iter().find(|task| task.hwnd == hwnd && task.pid == pid)
}

/// Only target the windows shown by the selected dock group. Never close by
/// process name: Explorer also hosts the Windows desktop and other surfaces.
pub(super) fn close_tasks(store: &mut Store, targets: &[(isize, u32)], cx: &mut Context<Store>) {
    let mut failed = false;
    for &(hwnd, pid) in targets {
        if let Some(task) = preview_task(store.windows(), hwnd, pid) {
            failed |= !task.request_close();
        }
    }
    if failed {
        store.notice = Some("Windows could not deliver a close request.".into());
        cx.emit(StoreEvent::Hub);
    }
    // WM_CLOSE is asynchronous. Let the usual WinEvents confirm closures,
    // with one follow-up scan for the edge dock over an occluded desktop.
    cx.spawn(async move |store, cx| {
        cx.background_executor().timer(Duration::from_millis(250)).await;
        let _ = store.update(cx, Store::refresh_windows_now);
    })
    .detach();
}

struct PreviewMotion {
    opacity: Glide,
    visible: bool,
}

impl PreviewMotion {
    fn new(animate: bool, now: Instant) -> Self {
        let mut motion = Self { opacity: Glide::at(0., now), visible: false };
        motion.retarget(true, animate, now);
        motion
    }

    fn sample(&self, now: Instant) -> (f32, bool) {
        self.opacity.sample(now)
    }

    fn retarget(&mut self, visible: bool, animate: bool, now: Instant) {
        self.visible = visible;
        let (target, duration) = if visible { (1., PREVIEW_ENTER) } else { (0., PREVIEW_EXIT) };
        self.opacity.retarget(target, duration, animate, now);
    }
}

struct Preview {
    id: String,
    anchor: Bounds<Pixels>,
    cards: Vec<Card>,
    icon: Option<Arc<RenderImage>>,
    more: usize,
    motion: PreviewMotion,
    bounds: Option<glide::RectSpring>,
}

impl Card {
    fn open(title: &str, task: Option<&win32::TaskWindow>, window: &Window) -> Self {
        Self {
            source: task.map(card_source),
            title: title.to_owned(),
            image: task.and_then(|task| LiveThumbnail::open(window, task)),
            present_failures: 0,
        }
    }
}

impl Preview {
    fn sync_cards(&mut self, app: &DockApp, store: &Store, window: &Window) {
        self.icon = store.icons.get(&app.key).cloned().flatten();
        let room = f32::from(window.viewport_size().width).max(16.) - 16.;
        let capacity =
            (((room + PREVIEW_CARD_GAP) / (MIN_PREVIEW_WIDTH + PREVIEW_CARD_GAP)) as usize).clamp(1, MAX_PREVIEWS);
        let visible = app.windows.len().min(capacity);
        self.more = app.windows.len() - visible;
        if visible == 0 {
            if self.cards.first().is_none_or(|card| card.source.is_some()) {
                self.cards = vec![Card::open(&app.title, None, window)];
            }
            return;
        }
        let tasks = &app.windows[..visible];
        if self.cards.iter().map(|card| card.source).eq(tasks.iter().map(|task| Some(card_source(task)))) {
            for (card, task) in self.cards.iter_mut().zip(tasks) {
                card.title.clone_from(&task.title);
            }
            return;
        }
        let mut previous = std::mem::take(&mut self.cards);
        self.cards = tasks
            .iter()
            .map(|task| {
                let source = Some(card_source(task));
                let mut card = previous
                    .iter()
                    .position(|card| card.source == source)
                    .map_or_else(|| Card::open(&task.title, Some(task), window), |index| previous.swap_remove(index));
                card.title.clone_from(&task.title);
                card
            })
            .collect();
    }
}

pub struct Dock {
    store: Entity<Store>,
    menu: Option<(MenuState, SharedString)>,
    slab_bounds: ScrollHandle,
    preview_bounds: ScrollHandle,
    rail: ScrollHandle,
    workspace_scroll: ScrollHandle,
    workspace_label: Option<ScrollHandle>,
    app_focus: HashMap<String, FocusHandle>,
    hover: Option<Hover>,
    preview: Option<Preview>,
    show_card: Option<Task<()>>,
    motion: Motion,
    hop: Option<(String, Glide)>,
    /// The selected desktop's capsule, and the desktop it was last placed for.
    marker: Glide,
    marker_at: Option<usize>,
    /// The desktop under the pointer, named in the label while hovered.
    peek: Option<usize>,
    desktop_focus: Vec<FocusHandle>,
    pub(super) launcher_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone)]
struct DraggedPin(String);

struct PinGhost(String);

impl Render for PinGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = bar_theme(cx);
        crate::theme::popover_surface(&theme)
            .px(px(10.))
            .py(px(6.))
            .text_size(px(theme.type_scale.label))
            .text_color(hsla(theme.color.text_primary))
            .child(self.0.clone())
    }
}

impl Dock {
    pub(super) fn slab_bounds(&self) -> Bounds<Pixels> {
        self.slab_bounds.bounds()
    }

    pub(super) fn input_bounds(&self) -> Vec<Bounds<Pixels>> {
        let mut slab = self.slab_bounds();
        // The rail paints zoomed artwork up to 24 DIPs above the slab.
        slab.origin.y -= px(24.);
        slab.size.height += px(24.);
        let mut bounds = vec![slab];
        if let Some((menu, _)) = &self.menu {
            bounds.push(menu.scroll.bounds());
        }
        if self.preview.is_some() {
            bounds.push(self.preview_bounds.bounds());
        }
        if let Some(label) = &self.workspace_label {
            bounds.push(label.bounds());
        }
        bounds
    }

    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<crate::pixelperch::PerchGlobal>(|_, cx| cx.notify()),
            cx.observe_global::<ThemeGlobal>(|this, cx| {
                this.dismiss(cx);
                cx.notify();
            }),
            cx.observe_window_bounds(window, |this, _, cx| this.dismiss(cx)),
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                if visibility != WindowVisibility::Visible {
                    this.dismiss(cx);
                } else {
                    this.store.update(cx, Store::refresh_windows);
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.dismiss(cx);
                }
            }),
            cx.subscribe(&store, |this, store, event, cx| {
                if matches!(
                    event,
                    StoreEvent::Widgets
                        | StoreEvent::Drawer
                        | StoreEvent::Windowed
                        | StoreEvent::Mode
                        | StoreEvent::ResetView
                ) {
                    this.dismiss(cx);
                }
                if *event == StoreEvent::Running {
                    let entries = &store.read(cx).dock;
                    this.app_focus.retain(|id, _| entries.iter().any(|entry| entry.id() == id));
                    if this
                        .hover
                        .as_ref()
                        .is_some_and(|hover| !entries.get(hover.index).is_some_and(|app| app.id() == hover.id))
                    {
                        this.dismiss(cx);
                    }
                }
                if matches!(
                    event,
                    StoreEvent::Running
                        | StoreEvent::Widgets
                        | StoreEvent::Icons
                        | StoreEvent::Drawer
                        | StoreEvent::Apps
                        | StoreEvent::Workspace
                ) {
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            menu: None,
            slab_bounds: ScrollHandle::new(),
            preview_bounds: ScrollHandle::new(),
            rail: ScrollHandle::new(),
            workspace_scroll: ScrollHandle::new(),
            workspace_label: None,
            app_focus: HashMap::new(),
            hover: None,
            preview: None,
            show_card: None,
            motion: Motion::new(Instant::now()),
            hop: None,
            marker: Glide::at(0., Instant::now()),
            marker_at: None,
            peek: None,
            desktop_focus: Vec::new(),
            launcher_focus: cx.focus_handle().tab_stop(true),
            _subscriptions: subscriptions,
        }
    }

    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        let had_preview = self.preview.take().is_some();
        self.show_card = None;
        if self.hover.take().is_some() || had_preview {
            self.motion.retarget(None, Instant::now());
            cx.notify();
        }
    }

    fn open_menu(&mut self, id: SharedString, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(cx);
        self.menu = Some((MenuState::open(position, window, cx), id));
        cx.notify();
    }

    fn leave_unless_picking(&mut self, window: &Window, cx: &mut Context<Self>) {
        if window.is_window_hovered()
            && self.preview.as_ref().is_some_and(|p| {
                p.motion.visible && over_picker(p.anchor, self.preview_bounds.bounds(), window.mouse_position())
            })
        {
            return;
        }
        self.leave_hover(cx);
    }

    fn choose_window(&mut self, hwnd: isize, pid: u32, cx: &mut Context<Self>) {
        self.dismiss(cx);
        self.store.update(cx, |store, cx| {
            let selected = preview_task(store.windows(), hwnd, pid).cloned();
            store.focus_dock_window(selected.as_ref(), cx);
        });
    }

    fn leave_hover(&mut self, cx: &mut Context<Self>) {
        self.show_card = None;
        if self.hover.take().is_some() {
            if let Some(preview) = &mut self.preview {
                preview.motion.retarget(false, self.motion.enabled, Instant::now());
            }
            self.motion.retarget(None, Instant::now());
            cx.notify();
        }
    }

    // ScrollHandle stores unscrolled child bounds. Use the same screen coordinates
    // for pointer hit testing, thumbnail placement and keyboard menus.
    fn slot(&self, index: usize) -> Option<Bounds<Pixels>> {
        let mut bounds = self.rail.bounds_for_item(index)?;
        bounds.origin += self.rail.offset();
        Some(bounds)
    }

    fn pointer_moved(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() || self.store.read(cx).drawer.is_some() {
            return;
        }
        let hit = self.slot(0).and_then(|first| {
            let vertical = super::stage::layout(&self.store, window, cx).dock_edge.vertical();
            let offset = if vertical { position.y - first.top() } else { position.x - first.left() };
            let index = slot_index(f32::from(offset), self.store.read(cx).dock.len())?;
            let slot = self.slot(index)?;
            if !slot.contains(&position) {
                return None;
            }
            let app = self.store.read(cx).dock.get(index)?;
            let delta = if vertical { position.y - first.center().y } else { position.x - first.center().x };
            Some((index, app.id(), f32::from(delta)))
        });
        let Some((index, id, x)) = hit else {
            self.leave_unless_picking(window, cx);
            return;
        };
        if self.hover.as_ref().is_none_or(|hover| hover.id != id) {
            if self.hover.is_none() {
                self.motion.enabled = win32::animations_enabled();
            }
            let morph = self.hover.is_some()
                && self
                    .preview
                    .as_ref()
                    .is_some_and(|p| p.motion.visible && p.cards.iter().any(|c| c.source.is_some()))
                && self.store.read(cx).dock.get(index).is_some_and(|app| !app.windows.is_empty());
            let returning = self.preview.as_mut().is_some_and(|preview| {
                let same_icon = preview.id == id;
                preview.motion.retarget(same_icon || morph, self.motion.enabled, Instant::now());
                same_icon
            });
            self.hover = Some(Hover { id: id.to_owned(), index });
            if morph && !returning {
                self.open_card(window, cx);
            }
            self.show_card = (!returning && !morph).then(|| {
                cx.spawn_in(window, async move |dock, cx| {
                    cx.background_executor().timer(super::dock_preview::SETTLE).await;
                    let _ = dock.update_in(cx, |this, window, cx| this.open_card(window, cx));
                })
            });
            cx.notify();
        }
        if self.motion.enabled
            && cx.global::<ThemeGlobal>().dock.zoom
            && self.motion.target.is_none_or(|target| (x - target).abs() >= 0.5)
        {
            self.motion.retarget(Some(x), Instant::now());
            cx.notify();
        }
    }

    fn open_card(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(hover) = self.hover.as_ref() else { return };
        let Some(slot) = self.slot(hover.index) else { return };
        if !window.is_window_hovered() || !slot.contains(&window.mouse_position()) {
            return;
        }
        self.show_preview(slot, window, cx);
    }

    fn show_preview(&mut self, slot: Bounds<Pixels>, window: &Window, cx: &mut Context<Self>) {
        let Some(hover) = self.hover.as_ref() else { return };
        let store = self.store.read(cx);
        let Some(app) = store.dock.get(hover.index).filter(|app| app.id() == hover.id) else { return };
        let previous = self.preview.take().filter(|p| p.motion.visible);
        let mut preview = Preview {
            bounds: previous.as_ref().and_then(|p| p.bounds),
            id: hover.id.clone(),
            anchor: slot,
            cards: Vec::new(),
            icon: None,
            more: 0,
            motion: previous.map_or_else(|| PreviewMotion::new(self.motion.enabled, Instant::now()), |p| p.motion),
        };
        preview.sync_cards(app, store, window);
        self.preview = Some(preview);
        cx.notify();
    }

    fn refresh_card(&mut self, window: &Window, cx: &Context<Self>) {
        let Some(preview) = self.preview.as_mut().filter(|preview| preview.motion.visible) else { return };
        let Some(hover) = self.hover.as_ref() else { return };
        let store = self.store.read(cx);
        let Some(app) = store.dock.get(hover.index).filter(|app| app.id() == hover.id) else { return };
        preview.sync_cards(app, store, window);
    }

    fn render_card(
        &mut self,
        window: &mut Window,
        t: &helios_theme::Theme,
        reveal: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let preview = self.preview.as_mut()?;
        let slot = preview.anchor;
        let viewport = window.viewport_size();
        if viewport.width < px(32.) {
            return None;
        }
        let count = preview.cards.len();
        let gap = px(PREVIEW_CARD_GAP);
        let width = px(if count == 1 { 284. } else { 208. })
            .min((viewport.width - px(16.) - gap * (count - 1) as f32) / count as f32);
        let total = width * count as f32 + gap * (count - 1) as f32;
        let left = (slot.center().x - total / 2.).clamp(px(8.), (viewport.width - total - px(8.)).max(px(8.)));
        let bottom = slot.top() - px(23. - 8. * (1. - reveal));
        let now = Instant::now();
        let target = [f32::from(left), f32::from(slot.top()), f32::from(total), if count == 1 { 150. } else { 104. }];
        let bounds = preview.bounds.get_or_insert_with(|| glide::RectSpring::at(target, now));
        bounds.retarget(target, glide::SNAPPY_SPRING, self.motion.enabled, now);
        let ([x, _, span, height], morphing) = bounds.sample(now);
        let left = px(x);
        let width = ((px(span) - gap * (count - 1) as f32) / count as f32).max(px(14.));
        let media_height = px(height);
        let mut retry = false;
        let cards = preview
            .cards
            .iter_mut()
            .enumerate()
            .map(|(index, card)| {
                // The thumbnail HWND aligns with the frame's 1px border and 5px inner gutter.
                let inset = px(6.);
                let fitted = card.image.as_ref().map(|image| image.fitted_size(size(width - inset * 2., media_height)));
                let image_visible = card.image.as_mut().zip(fitted).is_some_and(|(image, media)| {
                    let x = left + (width + gap) * index as f32 + (width - media.width) / 2.;
                    let y = bottom - inset - (media_height + media.height) / 2.;
                    let origin = point(x, y);
                    image.present(Bounds::new(origin, media), window.scale_factor(), reveal)
                });
                if image_visible {
                    card.present_failures = 0;
                } else if let Some(image) = &mut card.image {
                    card.present_failures += 1;
                    if card.present_failures == MAX_PRESENT_FAILURES || !preview.motion.visible {
                        card.image = None;
                    } else {
                        image.hide();
                        retry = true;
                    }
                }
                let rim = hsla(t.color.hairline);
                let accent = hsla(t.color.accent_bright);
                let warn = hsla(t.color.warn);
                let title = div()
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .when(card.source.is_some(), |this| this.border_b_1().border_color(rim))
                    .children(preview.icon.clone().map(|icon| img(ImageSource::Render(icon)).size(px(16.)).flex_none()))
                    .child(div().flex_1().min_w_0().truncate().child(card.title.clone()))
                    .when_some(card.source, |row, (hwnd, pid, _)| {
                        row.child(
                            div()
                                .id(("close-dock-window", hwnd as u64))
                                .role(Role::Button)
                                .aria_label(format!("Close {}", card.title))
                                .tab_index(0)
                                .flex_none()
                                .size(px(24.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(gpui::transparent_black())
                                .focus_visible(move |style| style.border_color(accent))
                                .hover(move |style| style.bg(warn.opacity(0.24)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .tooltip(tooltip("Close window"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.dismiss(cx);
                                    this.store.update(cx, |store, cx| close_tasks(store, &[(hwnd, pid)], cx));
                                }))
                                .child(icon(glyph::CLOSE, 12., hsla(t.color.text_body))),
                        )
                    });
                div()
                    .id(("dock-preview", card.source.map_or(0, |(hwnd, _, _)| hwnd as u64)))
                    .when_some(card.source, |button, (hwnd, pid, _)| {
                        button
                            .role(Role::Button)
                            .aria_label(card.title.clone())
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(move |style| style.border_color(accent))
                            .focus_visible(move |style| style.border_color(accent))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.choose_window(hwnd, pid, cx);
                            }))
                    })
                    .w(width)
                    .opacity(reveal)
                    .bg(hsla(t.color.glass_elevated).opacity(1.))
                    .text_color(hsla(t.color.text_primary))
                    .text_size(px(t.type_scale.label))
                    .font_weight(FontWeight::MEDIUM)
                    .border_1()
                    .border_color(rim)
                    .rounded(px(t.metrics.popover_radius - 4.))
                    .shadow(glass_shadow(t))
                    .flex()
                    .flex_col()
                    .child(title)
                    .when(card.source.is_some(), |this| {
                        this.child(
                            div()
                                .m(px(5.))
                                .h(media_height)
                                .rounded(px(4.))
                                .bg(hsla(t.color.glass_base).opacity(1.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(hsla(t.color.text_secondary))
                                .when(!image_visible, |this| this.child("Preview unavailable")),
                        )
                    })
            })
            .collect::<Vec<_>>();
        let hidden = preview.more;
        let group: SharedString = preview.id.clone().into();
        let content = div()
            .id("dock-preview-bounds")
            .track_scroll(&self.preview_bounds)
            // Include the gap in both GPUI hit testing and the edge popup's native region.
            .pb(slot.top() - bottom)
            .occlude()
            .on_hover(cx.listener(|this, over, window, cx| {
                if !over {
                    this.leave_unless_picking(window, cx);
                }
            }))
            .flex()
            .flex_col()
            .items_end()
            .gap(gap)
            .when(hidden > 0, |this| {
                this.child(
                    div()
                        .id("dock-more-windows")
                        .role(Role::Button)
                        .aria_label("All windows")
                        .tab_index(0)
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_menu(group.clone(), slot.origin, window, cx);
                        }))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(t.metrics.control_radius))
                        .bg(hsla(t.color.glass_elevated))
                        .text_color(hsla(t.color.text_primary))
                        .text_size(px(t.type_scale.label))
                        .child(format!("+{hidden} windows")),
                )
            })
            .child(div().flex().gap(gap).children(cards));
        if retry || morphing {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        Some(
            deferred(anchored().anchor(gpui::Anchor::BottomLeft).position(point(left, slot.top())).child(content))
                .into_any_element(),
        )
    }
}

fn slot_index(x: f32, count: usize) -> Option<usize> {
    (x >= 0. && x < SLOT * count as f32).then_some((x / SLOT) as usize)
}

/// A quiet tint at the launcher end fades into the island's glass. The
/// contrast palette disables the tint and preserves the system surface.
fn dock_fill(t: &helios_theme::Theme) -> gpui::Background {
    let base = crate::theme::plane(t, hsla(t.color.glass_base), crate::theme::CHROME_ALPHA);
    let tint = (t.color.catchlight.alpha() * 0.65).min(0.13);
    linear_gradient(115., linear_color_stop(mix(base, hsla(t.color.accent), tint), 0.), linear_color_stop(base, 0.85))
}

// Shape encodes window count independently of focus colour.
fn mark_width(count: usize, focused: bool, light: f32) -> Option<f32> {
    match count {
        0 => None,
        1 => Some(4.),
        _ if focused => Some(12.),
        _ => Some(10. + light.clamp(0., 1.)),
    }
}

fn running_mark(t: &helios_theme::Theme, count: usize, focused: bool, light: f32) -> Option<gpui::Div> {
    let width = mark_width(count, focused, light)?;
    let color = hsla(if focused { t.color.accent_bright } else { t.color.text_body });
    Some(div().absolute().bottom(px(2.)).left(px((SLOT - width) / 2.)).w(px(width)).h(px(4.)).rounded_full().bg(color))
}

fn divider(t: &helios_theme::Theme, vertical: bool) -> impl IntoElement {
    div()
        .flex_none()
        .map(|d| if vertical { d.my(px(6.)).h(px(1.)).w(px(20.)) } else { d.mx(px(6.)).w(px(1.)).h(px(20.)) })
        .bg(hsla(t.color.divider))
}

/// PixelPerch's dock radius (`DOCK_RADIUS` in its `taskbar/bar.rs`).
const PERCH_DOCK_RADIUS: f32 = 14.;

/// The dock's corner radius: a little rounder than popovers, so the 56 px bar reads as one soft slab.
fn dock_radius(t: &helios_theme::Theme) -> f32 {
    (t.metrics.popover_radius + 4.).min(t.metrics.dock_height / 2.)
}

impl Dock {
    /// The hub's workspaces as desktops: Desktop (the apps pinned to it) and one per workspace, drawn as a row of
    /// quiet dots in fixed 24 px targets. The selected one is a capsule (wider, not only colored) that glides between
    /// them; the label names it, or the dot under the pointer or keyboard focus. Arrow keys, Home and End switch
    /// desktops, and only the selected dot is a Tab stop (a radio group). Returns the row and whether the capsule is
    /// still moving; `None` without workspaces.
    fn desktops(
        &mut self,
        edge: crate::stage::Edge,
        t: &helios_theme::Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<(gpui::Stateful<gpui::Div>, bool)> {
        let vertical = edge.vertical();
        self.workspace_label = None;
        let (choices, active) = {
            let store = self.store.read(cx);
            if store.workspaces.is_empty() {
                self.marker_at = None;
                return None;
            }
            let mut choices: Vec<(Option<String>, String)> = vec![(None, "Work".to_string())];
            choices.extend(store.workspaces.iter().map(|w| (Some(w.id.clone()), w.name.clone())));
            (choices, store.workspace_index(store.active_workspace().map(|w| w.id.as_str())))
        };
        let count = choices.len();
        while self.desktop_focus.len() < count {
            self.desktop_focus.push(cx.focus_handle());
        }
        self.desktop_focus.truncate(count);

        // The capsule continues from where it is on a quick switch back; the content changed already.
        let now = Instant::now();
        match self.marker_at {
            Some(at) if at == active => {}
            Some(_) => self.marker.spring_to(marker_x(active), glide::WORKSPACE, win32::animations_enabled(), now),
            None => self.marker = Glide::at(marker_x(active), now),
        }
        if vertical && self.marker_at != Some(active) {
            self.workspace_scroll.scroll_to_item(active);
        }
        self.marker_at = Some(active);
        let (x, moving) = self.marker.sample(now);
        let width = marker_width(x, active);

        let focused = self.desktop_focus.iter().position(|focus| focus.is_focused(window));
        let named = self.peek.or(focused).filter(|&index| index < count).unwrap_or(active);
        let label = choices[named].1.clone();
        let accent_bright = hsla(t.color.accent_bright);
        let idle = hsla(t.color.text_secondary);
        let lit = hsla(t.color.text_primary);
        let dots = choices.into_iter().enumerate().map(|(index, (id, name))| {
            let selected = index == active;
            if self.desktop_focus[index].tab_stop != selected {
                self.desktop_focus[index] = self.desktop_focus[index].clone().tab_stop(selected);
            }
            let select = self.store.clone();
            let group = SharedString::from(format!("desktop-dot-{index}"));
            div()
                .id(SharedString::from(format!("desktop-{index}")))
                .group(group.clone())
                .role(Role::RadioButton)
                .aria_label(format!("{name} desktop"))
                .aria_toggled(if selected { gpui::Toggled::True } else { gpui::Toggled::False })
                .aria_position_in_set(index + 1)
                .aria_size_of_set(count)
                .track_focus(&self.desktop_focus[index])
                // A 24 × 32 target around a 6 px mark: easy to hit, quiet to look at.
                .h(px(if vertical { DESKTOP_SLOT } else { 32. }))
                .w(px(if vertical { 32. } else { DESKTOP_SLOT }))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.metrics.control_radius))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(accent_bright))
                .cursor_pointer()
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    let peek = if *hovered {
                        Some(index)
                    } else if this.peek == Some(index) {
                        None
                    } else {
                        this.peek
                    };
                    if peek != this.peek {
                        this.peek = peek;
                        cx.notify();
                    }
                }))
                .on_click(move |_, _, cx| select.update(cx, |store, cx| store.set_workspace(id.clone(), cx)))
                .child(div().size(px(6.)).rounded_full().bg(idle).group_hover(group, move |s| s.bg(lit)))
        });
        let row = div()
            .id("desktops")
            .flex_none()
            .role(Role::RadioGroup)
            .aria_label("Desktops")
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if let Some(next) = tab_key(&event.keystroke, active, count) {
                    this.store.update(cx, |store, cx| {
                        let id = next.checked_sub(1).and_then(|i| store.workspaces.get(i)).map(|w| w.id.clone());
                        store.set_workspace(id, cx);
                    });
                    if let Some(focus) = this.desktop_focus.get(next) {
                        window.focus(focus, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .flex()
            .items_center()
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .id("desktop-targets")
                    .when(vertical, |d| {
                        d.flex_col()
                            .max_h(window.viewport_size().height * 0.25)
                            .overflow_y_scroll()
                            .track_scroll(&self.workspace_scroll)
                    })
                    .children(dots)
                    // The capsule over the selected dot: shape and width mark it, not only the accent.
                    .child(
                        div()
                            .absolute()
                            .map(|d| {
                                let offset = px(x + (MARKER - width) / 2.);
                                if vertical {
                                    d.left(px(13.)).top(offset).h(px(width)).w(px(6.))
                                } else {
                                    d.top(px(13.)).left(offset).w(px(width)).h(px(6.))
                                }
                            })
                            .rounded_full()
                            .bg(accent_bright),
                    ),
            )
            .when(vertical && (focused.is_some() || self.peek.is_some()), |d| {
                let Some(mut slot) = self.workspace_scroll.bounds_for_item(named) else { return d };
                slot.origin += self.workspace_scroll.offset();
                let label_bounds = self.workspace_label.insert(ScrollHandle::new());
                let right = edge == crate::stage::Edge::Right;
                let (anchor, left) = if right {
                    (gpui::Anchor::TopRight, slot.left() - px(14.))
                } else {
                    (gpui::Anchor::TopLeft, slot.right() + px(14.))
                };
                d.child(deferred(
                    anchored().anchor(anchor).position(point(left, slot.top())).child(
                        div()
                            .id("workspace-label")
                            .track_scroll(label_bounds)
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(t.metrics.control_radius))
                            .bg(hsla(t.color.surface_matte).alpha(1.))
                            .text_color(hsla(t.color.text_primary))
                            .text_size(px(t.type_scale.label))
                            .child(label.clone()),
                    ),
                ))
            })
            .when(!vertical, |d| {
                d.child(
                    div()
                        .w(px(DESKTOP_NAME))
                        .flex_none()
                        .pl(px(6.))
                        .truncate()
                        .text_size(px(t.type_scale.label))
                        .font_weight(if named == active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(if named == active { hsla(t.color.text_body) } else { idle })
                        .child(label),
                )
            });
        Some((row, moving))
    }
}

impl Render for Dock {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hover.is_some() && !window.is_window_hovered() {
            self.leave_hover(cx);
        }
        let layout = super::stage::layout(&self.store, window, cx);
        let edge = layout.dock_edge;
        let vertical = edge.vertical();
        let bottom = edge == crate::stage::Edge::Bottom;
        let flush = layout.dock == crate::stage::Dock::Flush;
        let plank = layout.dock != crate::stage::Dock::Islands;
        let now = Instant::now();
        if !win32::animations_enabled() {
            self.motion.enabled = false;
            self.motion.position.settle(now);
            self.motion.lift = Glide::at(0., now);
            self.hop = None;
            self.marker.settle(now);
            if let Some(p) = &mut self.preview {
                p.motion.opacity.settle(now);
            }
        }
        let (hop, hopping) = self.hop.as_ref().map_or((0., false), |(_, g)| g.sample(now));
        if !hopping {
            self.hop = None;
        }
        let (wave, animating) = self.motion.sample(now);
        let zoom = self.motion.enabled && cx.global::<ThemeGlobal>().dock.zoom;
        let (reveal, preview_animating) =
            self.preview.as_ref().map_or((0., false), |preview| preview.motion.sample(now));
        if reveal == 0. && !preview_animating {
            self.preview = None;
        }
        self.refresh_card(window, cx);
        let t = bar_theme(cx);
        let accent_bright = hsla(t.color.accent_bright);
        let drawer_open = self.store.read(cx).drawer.is_some();
        let popup = win32::hwnd_of(window) != self.store.read(cx).hwnd;
        let open_apps = move |s: &mut Store, cx: &mut Context<Store>| {
            if popup {
                s.summon_overlay(
                    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0 as isize,
                    true,
                    cx,
                );
            } else {
                s.set_drawer(s.drawer.is_none(), cx);
            }
        };
        let entries = self.store.read(cx).dock.clone();
        let pins = self.store.read(cx).state.dock_apps.clone();
        if self.menu.as_ref().is_some_and(|(_, id)| !entries.iter().any(|app| app.id() == id.as_ref()))
            && let Some((menu, _)) = self.menu.take()
        {
            menu.restore_focus(window, cx);
        }

        // One way in: the Helios mark opens All apps, whose field searches every installed app (Ctrl+Space too).
        let launcher_store = self.store.clone();
        let rest_mark = hsla(t.color.text_primary);
        let tint = hsla(t.color.accent);
        let contrast = t.color.catchlight.alpha() == 0.;
        let launcher_hover = hsla(t.color.tile_rest);
        let launcher_fill =
            if contrast { hsla(t.color.glass_base) } else { mix(hsla(t.color.glass_elevated), tint, 0.22) };
        let launcher = div()
            .id("launcher")
            .role(Role::Button)
            .aria_label("All apps")
            .aria_description("Search and open every installed app")
            .aria_keyshortcuts("Control+Space")
            // Would also name the drawer with aria-controls, which gpui-fast 0.1.20 lacks (see gpui-shell.md).
            .aria_expanded(drawer_open)
            .track_focus(&self.launcher_focus)
            .size(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(if drawer_open { accent_bright } else { hsla(t.color.hairline_hover) })
            .bg(linear_gradient(
                145.,
                linear_color_stop(launcher_fill, 0.),
                linear_color_stop(hsla(t.color.glass_elevated), 1.),
            ))
            .focus_visible(move |s| s.border_color(accent_bright))
            .cursor_pointer()
            .hover(move |s| s.border_color(accent_bright).bg(launcher_hover))
            .active(move |s| s.bg(tint.opacity(0.24)))
            .when(drawer_open, |s| s.bg(tint.opacity(0.18)))
            .tooltip(tooltip("All apps (Ctrl+Space)"))
            .on_click(move |_, _, cx| launcher_store.update(cx, open_apps))
            .child(icon(glyph::LOGO, 23., if drawer_open { accent_bright } else { rest_mark }));

        let (desktops, marker_moving) =
            self.desktops(edge, &t, window, cx).map_or((None, false), |(row, moving)| (Some(row), moving));
        // Frames only while something moves: the magnification, the preview card or the desktop capsule.
        if hopping || animating || preview_animating || marker_moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }

        if !popup && crate::pixelperch::native_dock_active(cx) {
            // Keep the same launcher/workspace focus handles in a compact Helios navigation strip.
            // PixelPerch supplies the application rail; it does not own Helios workspaces or settings.
            self.dismiss(cx);
            if let Some((_menu, _)) = self.menu.take() {
                window.focus(&self.launcher_focus, cx);
            }
            if self.app_focus.values().any(|handle| handle.is_focused(window)) {
                window.focus(&self.launcher_focus, cx);
            }
            return div().size_full().flex().justify_start().child(
                div()
                    .id("helios-native-dock-navigation")
                    .role(Role::Toolbar)
                    .aria_label("Helios desktop navigation")
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(8.))
                    .bg(dock_fill(&t))
                    .rounded(px(dock_radius(&t)))
                    .border_1()
                    .border_color(hsla(t.color.catchlight))
                    .child(launcher)
                    .children(desktops)
                    .child(super::widgets::icon_button(&t, "dock-controls", glyph::CONTROLS, "Controls", {
                        let store = self.store.clone();
                        move |_, cx| store.update(cx, |s, cx| s.open_control_center(cx))
                    }))
                    .child(super::widgets::icon_button(&t, "dock-settings", glyph::SETTINGS, "Settings", {
                        let store = self.store.clone();
                        move |_, cx| store.update(cx, |s, cx| s.open_settings(None, cx))
                    })),
            );
        }

        for entry in entries.iter() {
            if !self.app_focus.contains_key(entry.id()) {
                self.app_focus.insert(entry.id().to_owned(), cx.focus_handle().tab_stop(true));
            }
        }
        let apps = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let image = self.store.update(cx, |store, _| store.icon(&entry.key, &entry.icon_source));
                let id = SharedString::from(entry.id().to_owned());
                let activate = id.clone();
                let context = id.clone();
                let context_key = id.clone();
                let target = entry.id().to_owned();
                let pinned = pins.contains(&target);
                let ghost = entry.title.clone();
                let amount = if zoom { wave.amount(index) } else { 0. };
                let hovered = self.hover.as_ref().is_some_and(|h| h.index == index);
                let light = if !zoom { if hovered { 1. } else { 0. } } else { amount };
                // The light follows the pointer more tightly than the artwork.
                let intensity = light * light;
                let lift =
                    5. * amount + if self.hop.as_ref().is_some_and(|(key, _)| key == &target) { hop } else { 0. };
                let well = (entry.focused || intensity > 0.01).then(|| {
                    let strength = if entry.focused { 0.14 } else { 0. };
                    let fill = tint.opacity(strength + intensity * 0.16);
                    div()
                        .absolute()
                        .left(px(3.))
                        .bottom(px(1. + lift))
                        .w(px(SLOT - 6.))
                        .h(px(46. + 3. * amount))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(accent_bright.opacity(strength + intensity * 0.32))
                        .bg(linear_gradient(
                            180.,
                            linear_color_stop(fill.opacity(0.28), 0.),
                            linear_color_stop(fill, 1.),
                        ))
                });
                let artwork_size = px(ICON + 7. * amount);
                let artwork = div()
                    .absolute()
                    .bottom(px(10. + lift))
                    .left(px(SLOT / 2.) - artwork_size / 2.)
                    .size(artwork_size)
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|this| match image {
                        Some(image) => this.child(img(ImageSource::Render(image)).size_full()),
                        // No icon yet: a neutral plate with the initial, not an accent block.
                        None => this
                            .rounded(px(t.metrics.icon_plate_radius))
                            .bg(hsla(t.color.tile_rest))
                            .border_1()
                            .border_color(hsla(t.color.hairline))
                            .child(
                                div()
                                    .text_size(px(15. + 2. * amount))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(t.color.text_body))
                                    .child(
                                        entry
                                            .title
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_default(),
                                    ),
                            ),
                    });
                let description = match (entry.windows.len(), entry.focused) {
                    (0, _) => "Pinned".to_string(),
                    (1, true) => "Running, in front".to_string(),
                    (count, true) => format!("Running, in front, {count} windows"),
                    (1, false) => "Running".to_string(),
                    (count, false) => format!("Running, {count} windows"),
                };
                let indicator = running_mark(&t, entry.windows.len(), entry.focused, intensity);
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(entry.title.clone())
                    .aria_description(description)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(entries.len())
                    .track_focus(&self.app_focus[entry.id()])
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .rounded(px(14.))
                    .focus_visible(move |s| s.border_color(accent_bright))
                    .active(move |s| s.bg(tint.opacity(0.21)))
                    .relative()
                    .w(px(SLOT))
                    .h(px(if vertical { SLOT } else { 48. }))
                    .flex_none()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                        if let Some(slot) = this.slot(index)
                            && this
                                .store
                                .read(cx)
                                .dock
                                .get(index)
                                .is_some_and(|app| app.id() == activate.as_ref() && app.windows.len() > 1)
                        {
                            if !bottom || event.is_keyboard() {
                                this.open_menu(activate.clone(), slot.origin, window, cx);
                                return;
                            }
                            this.show_card = None;
                            this.hover = Some(Hover { id: activate.to_string(), index });
                            this.show_preview(slot, window, cx);
                            return;
                        }
                        this.dismiss(cx);
                        this.store.update(cx, |s, cx| s.activate_dock(activate.as_ref(), cx));
                        if win32::animations_enabled() {
                            let now = Instant::now();
                            let mut hop = this
                                .hop
                                .take()
                                .filter(|(k, _)| k == activate.as_ref())
                                .map_or_else(|| Glide::at(0., now), |(_, g)| g);
                            hop.retarget_with_velocity(0., hop.velocity(now) + 960., glide::TACTILE_PRESS, true, now);
                            this.hop = Some((activate.to_string(), hop));
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            this.open_menu(context.clone(), event.position, window, cx);
                        }),
                    )
                    .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                        let entries = &this.store.read(cx).dock;
                        if let Some(next) = tab_key(&event.keystroke, index, entries.len())
                            && let Some(focus) = this.app_focus.get(entries[next].id()).cloned()
                        {
                            this.dismiss(cx);
                            window.focus(&focus, cx);
                            this.rail.scroll_to_item(next);
                            cx.notify();
                            cx.stop_propagation();
                        } else if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                            let at = this.slot(index).map(|slot| slot.origin);
                            if let Some(at) = at {
                                this.open_menu(context_key.clone(), at, window, cx);
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .when(pinned, |button| {
                        button
                            .on_drag(DraggedPin(target.clone()), move |_, _, _, cx| cx.new(|_| PinGhost(ghost.clone())))
                            .drag_over::<DraggedPin>(move |style, _, _, _| style.border_color(accent_bright))
                            .on_drop(cx.listener(move |this, pin: &DraggedPin, _, cx| {
                                this.dismiss(cx);
                                this.store.update(cx, |store, cx| store.move_dock_pin(&pin.0, &target, cx));
                            }))
                    })
                    .children(well)
                    .child(artwork)
                    .children(indicator)
            })
            .collect::<Vec<_>>();

        // Nothing pinned or open: say what the dock is for, and open All apps to pin something.
        let empty = entries.is_empty().then(|| {
            let pin_store = self.store.clone();
            let text = hsla(t.color.text_secondary);
            let lit = hsla(t.color.text_primary);
            div()
                .id("pin-apps")
                .role(Role::Button)
                .aria_label("Pin apps to the dock")
                .tab_index(0)
                .h(px(36.))
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(t.metrics.control_radius))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(move |s| s.border_color(accent_bright))
                .cursor_pointer()
                .text_size(px(t.type_scale.label))
                .font_weight(FontWeight::MEDIUM)
                .text_color(text)
                .hover(move |s| s.bg(gpui::white().opacity(0.06)).text_color(lit))
                .on_click(move |_, _, cx| pin_store.update(cx, open_apps))
                .child(icon(glyph::ADD, 14., text))
                .child("Pin apps")
        });

        let menu = self.menu.as_ref().and_then(|(menu, id)| {
            let entry = entries.iter().find(|app| app.id() == id.as_ref())?;
            let entity = cx.entity().downgrade();
            let mut items = Vec::new();
            if let Some(app) = entry.app.clone() {
                let pinned = self.store.read(cx).state.dock_apps.contains(&app.id);
                let (open_store, pin_store, open_app, pin_app) =
                    (self.store.clone(), self.store.clone(), app.clone(), app);
                items.push(MenuItem::new("Open new window", move |_, cx| {
                    open_store.update(cx, |s, cx| s.launch(&open_app, false, cx))
                }));
                items.push(MenuItem::new(if pinned { "Unpin from dock" } else { "Pin to dock" }, move |_, cx| {
                    pin_store.update(cx, |s, cx| s.toggle_dock_app(&pin_app.id, cx))
                }));
            }
            if entry.windows.len() > 1 {
                items.extend(entry.windows.iter().map(|task| {
                    let window = task.clone();
                    let title = if task.minimized { format!("{} (minimized)", task.title) } else { task.title.clone() };
                    let store = self.store.clone();
                    MenuItem::new(title, move |_, cx| {
                        store.update(cx, |s, cx| s.focus_dock_window(Some(&window), cx));
                    })
                }));
            } else if let Some(window) = entry.windows.first().cloned() {
                let store = self.store.clone();
                items.push(MenuItem::new("Bring to front", move |_, cx| {
                    store.update(cx, |s, cx| s.focus_dock_window(Some(&window), cx));
                }));
            }
            if !entry.windows.is_empty() {
                let targets: Vec<_> = entry.windows.iter().map(|w| (w.hwnd, w.pid)).collect();
                let store = self.store.clone();
                let label = if targets.len() == 1 {
                    "Close application".to_string()
                } else {
                    format!("Close application ({} windows)", targets.len())
                };
                items.push(
                    MenuItem::new(label, move |_, cx| {
                        store.update(cx, |store, cx| close_tasks(store, &targets, cx));
                    })
                    .with_icon(glyph::CLOSE),
                );
            }
            let label = format!("{} options", entry.title);
            Some(render_menu(&t, "dock-menu", label, menu, items, window, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            }))
        });

        let rail = div()
            .id("dock-apps")
            .role(Role::Toolbar)
            .aria_label("Dock")
            // The scroll surface has room for the lifted artwork above the shelf.
            .map(|d| {
                if vertical {
                    d.flex_col().min_h_0().w(px(t.metrics.dock_height)).overflow_y_scroll().overflow_x_hidden()
                } else {
                    d.h(px(t.metrics.dock_height + if bottom { 24. } else { 0. }))
                        .when(bottom, |d| d.mt(px(-24.)).pt(px(24.)))
                        .min_w_0()
                        .overflow_x_scroll()
                        .overflow_y_hidden()
                }
            })
            .flex()
            .items_center()
            .on_hover(cx.listener(|this, hovered, window, cx| {
                if !hovered {
                    this.leave_unless_picking(window, cx);
                }
            }))
            .on_mouse_move(cx.listener(move |this, event: &gpui::MouseMoveEvent, window, cx| {
                if bottom && event.pressed_button.is_none() {
                    this.pointer_moved(event.position, window, cx);
                } else {
                    this.leave_hover(cx);
                }
            }))
            .on_scroll(cx.listener(|this, _, _, cx| this.dismiss(cx)))
            .track_scroll(&self.rail)
            .children(apps);
        let card = self.render_card(window, &t, reveal, cx);
        // The anchored shape touches the bottom edge and rounds only the top corners.
        let anchored = bottom && (plank || cx.global::<ThemeGlobal>().dock.anchored);
        let radius = if flush {
            0.
        } else if anchored {
            PERCH_DOCK_RADIUS
        } else {
            dock_radius(&t)
        };
        let slab = div()
            .id("dock-slab")
            .track_scroll(&self.slab_bounds)
            .relative()
            .flex()
            .items_center()
            .map(|d| {
                if vertical {
                    d.flex_col()
                        .max_h_full()
                        .w(px(t.metrics.dock_height))
                        .py(px(8.))
                        .when(flush, |d| d.h_full().justify_center())
                } else {
                    d.max_w_full()
                        .h(px(t.metrics.dock_height))
                        .pl(px(8.))
                        .pr(px(10.))
                        .when(flush, |d| d.w_full().justify_center())
                }
            })
            .gap(px(2.))
            // A single glass surface for the launcher, apps and desktops.
            .bg(dock_fill(&t))
            .border_color(hsla(t.color.catchlight))
            .shadow(glass_shadow(&t))
            .map(|slab| {
                if anchored {
                    slab.rounded_tl(px(radius)).rounded_tr(px(radius)).border_t_1().border_l_1().border_r_1()
                } else {
                    slab.rounded(px(radius)).border_1()
                }
            })
            .child(crate::theme::edge_reflex(&t, radius))
            .child(crate::theme::left_reflex(&t, radius))
            .child(launcher)
            .children(desktops)
            .child(divider(&t, vertical))
            .when(!entries.is_empty(), |this| this.child(rail))
            .when(!vertical, |d| d.children(empty))
            .child(divider(&t, vertical))
            .child(super::widgets::icon_button(&t, "dock-controls", glyph::CONTROLS, "Controls", {
                let store = self.store.clone();
                move |_, cx| {
                    store.update(cx, |s, cx| {
                        if popup && let Some(h) = s.hwnd {
                            win32::bring_forward(h);
                        }
                        s.open_control_center(cx)
                    })
                }
            }))
            .child(super::widgets::icon_button(&t, "dock-settings", glyph::SETTINGS, "Settings", {
                let store = self.store.clone();
                move |_, cx| store.update(cx, |s, cx| s.open_settings(None, cx))
            }))
            .children(menu)
            .children(card);
        // Keep the cached strip at a definite size. The slab still measures
        // its icons and owns the original hit bounds inside that strip.
        div().size_full().flex().justify_center().when(vertical, |d| d.flex_col()).child(slab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_retains_hover_across_gap_and_sibling_cards() {
        let anchor = Bounds::new(point(px(300.), px(300.)), size(px(48.), px(48.)));
        let cards = Bounds::new(point(px(50.), px(125.)), size(px(550.), px(175.)));
        for (x, y) in [(310., 320.), (310., 300.), (310., 290.), (310., 278.), (90., 200.), (590., 200.)] {
            assert!(over_picker(anchor, cards, point(px(x), px(y))));
        }
        assert!(!over_picker(anchor, cards, point(px(385.), px(320.))));
    }

    #[test]
    fn preview_selects_the_minimized_sibling_even_after_z_order_changes() {
        let task = |hwnd, minimized| win32::TaskWindow {
            hwnd,
            pid: 42,
            exe: "explorer.exe".into(),
            app_id: None,
            title: "Explorer".into(),
            focused: false,
            minimized,
        };
        let mut windows = [task(1, false), task(2, true), task(3, true)];
        windows.swap(1, 2);
        assert_eq!(preview_task(&windows, 2, 42), Some(&windows[2]));
        assert!(preview_task(&windows, 2, 99).is_none());
        assert!(preview_task(&windows, 4, 42).is_none());
    }

    #[test]
    fn preview_reverses_from_its_current_opacity_and_stops_after_exit() {
        let now = Instant::now();
        let mut motion = PreviewMotion::new(true, now);
        assert_eq!(motion.sample(now), (0., true));
        let leaving = now + PREVIEW_ENTER / 2;
        let halfway = motion.sample(leaving).0;
        assert!(halfway > 0. && halfway < 1.);
        motion.retarget(false, true, leaving);
        assert_eq!(motion.sample(leaving), (halfway, true));

        let returning = leaving + PREVIEW_EXIT / 2;
        let fading = motion.sample(returning).0;
        assert!(fading > 0. && fading < halfway);
        motion.retarget(true, true, returning);
        assert_eq!(motion.sample(returning), (fading, true));
        let shown = returning + PREVIEW_ENTER;
        assert_eq!(motion.sample(shown), (1., false));
        motion.retarget(false, true, shown);
        assert_eq!(motion.sample(shown + PREVIEW_EXIT), (0., false));
    }

    #[test]
    fn preview_snaps_with_windows_animations_disabled() {
        let now = Instant::now();
        let mut motion = PreviewMotion::new(false, now);
        assert_eq!(motion.sample(now), (1., false));
        motion.retarget(false, false, now);
        assert_eq!(motion.sample(now), (0., false));
        motion.retarget(true, false, now);
        assert_eq!(motion.sample(now), (1., false));
    }

    #[test]
    fn app_targets_are_contiguous_and_bounded() {
        assert_eq!(slot_index(0., 0), None);
        assert_eq!(slot_index(-0.1, 2), None);
        assert_eq!(slot_index(0., 2), Some(0));
        assert_eq!(slot_index(SLOT - 0.1, 2), Some(0));
        assert_eq!(slot_index(SLOT, 2), Some(1));
        assert_eq!(slot_index(SLOT * 2., 2), None);
    }

    #[test]
    fn marker_expands_inside_fixed_workspace_slots() {
        for i in 1..9 {
            assert_eq!(marker_x(i) - marker_x(i - 1), DESKTOP_SLOT);
            assert_eq!(marker_width(marker_x(i - 1), i), 6.);
            assert_eq!(marker_width(marker_x(i), i), MARKER);
        }
    }

    #[test]
    fn marks_remain_distinct_and_fit_inside_the_icon() {
        assert_eq!(mark_width(0, true, 1.), None);
        assert_eq!(mark_width(1, true, 1.), Some(4.));
        for count in [2, 3, 10] {
            assert_eq!(mark_width(count, false, 0.), Some(10.));
            assert_eq!(mark_width(count, false, 1.), Some(11.));
            assert_eq!(mark_width(count, true, 1.), Some(12.));
        }
    }

    #[test]
    fn tracking_settles_before_reveal_and_snaps_across_large_jumps() {
        let now = Instant::now();
        let mut motion = Motion::new(now);
        motion.retarget(Some(0.), now);
        motion.retarget(Some(SLOT), now + WAVE_DURATION / 2);
        let (wave, moving) = motion.sample(now + WAVE_DURATION);
        assert!(!moving);
        assert_eq!(wave.x, SLOT);
        assert_eq!(wave.strength, 1.);
        motion.retarget(Some(6. * SLOT), now + WAVE_DURATION);
        assert_eq!(motion.sample(now + WAVE_DURATION).0.x, 6. * SLOT);
        motion.enabled = false;
        motion.retarget(None, now + WAVE_DURATION);
        assert_eq!(motion.sample(now + WAVE_DURATION).0.strength, 0.);
        assert!(!motion.sample(now + WAVE_DURATION).1);
    }

    #[test]
    fn rapid_reversal_continues_from_the_visible_position() {
        let now = Instant::now();
        let mut motion = Motion::new(now);
        motion.retarget(Some(SLOT), now);
        let at = now + WAVE_DURATION / 3;
        let before = motion.sample(at).0;
        motion.retarget(None, at);
        assert_eq!(before.strength, motion.sample(at).0.strength);
        let back = at + WAVE_DURATION / 3;
        let fading = motion.sample(back).0;
        motion.retarget(Some(0.), back);
        assert_eq!(fading.x, motion.sample(back).0.x);
        assert_eq!(fading.strength, motion.sample(back).0.strength);
        assert!(!motion.sample(back + WAVE_DURATION).1);
    }

    #[test]
    fn magnification_peaks_at_the_pointer_and_falls_off_to_the_neighbors() {
        let wave = Wave { x: 2. * SLOT, strength: 1. };
        assert!(wave.amount(2) > wave.amount(1));
        assert_eq!(wave.amount(1), wave.amount(3));
        assert!(wave.amount(1) > wave.amount(0));
        assert_eq!(wave.amount(4), 0.);
    }

    #[test]
    fn easing_settles_without_requesting_more_frames() {
        let now = Instant::now();
        let mut motion = Motion::new(now);
        motion.retarget(Some(0.), now);
        let (initial, animating) = motion.sample(now);
        assert!(animating);
        assert_eq!(initial.strength, 0.);
        let (halfway, animating) = motion.sample(now + WAVE_DURATION / 2);
        assert!(animating && halfway.strength > 0. && halfway.strength < 1.);
        let (final_wave, animating) = motion.sample(now + WAVE_DURATION);
        assert!(!animating);
        assert_eq!(final_wave.strength, 1.);
    }
}
