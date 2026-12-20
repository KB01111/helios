//! Passive, non-activating Alt+Tab window. Only the owner commits a selection.
use super::dock_preview::LiveThumbnail;
use crate::glide::{Glide, RectSpring, SNAPPY_SPRING, SPATIAL_SPRING, exit_duration};
use crate::switcher::pointer;
use crate::switcher_keys::Gesture;
use crate::theme::{glyph, hsla, icon, popover_surface, theme, ui_fallbacks};
use crate::win32::{self, TaskWindow};
use gpui::{
    Bounds, Context, ElementId, ImageSource, MouseButton, RenderImage, Role, SharedString, Window, div, img, point,
    prelude::*, px, size,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};

const SLOT: f32 = 112.;
const ENTER: Duration = Duration::from_millis(120);
const REMOVE: Duration = Duration::from_millis(110);
type Key = (isize, u32);
pub struct Entry {
    pub task: TaskWindow,
    pub icon: Option<Arc<RenderImage>>,
}
impl Entry {
    fn key(&self) -> Key {
        (self.task.hwnd, self.task.pid)
    }
}

struct Card {
    entry: Entry,
    x: Glide,
    focus: Glide,
    opacity: Glide,
}

pub struct SwitcherView {
    token: u64,
    cards: Vec<Card>,
    selected: usize,
    count: usize,
    width: Glide,
    entrance: Glide,
    ring: RectSpring,
    track: crate::glide::SpringChannel,
    exiting: Option<bool>,
    preview: Option<(Key, Option<LiveThumbnail>, Glide)>,
}
fn track_center(count: usize, visible: usize, selected: usize) -> f32 {
    let half = visible as f32 / 2.;
    (selected as f32 + 0.5).clamp(half, count as f32 - half) * SLOT
}
impl SwitcherView {
    pub fn new() -> Self {
        let now = Instant::now();
        Self {
            token: 0,
            cards: vec![],
            selected: 0,
            count: 0,
            width: Glide::at(0., now),
            entrance: Glide::at(0., now),
            ring: RectSpring::at([0.; 4], now),
            track: crate::glide::SpringChannel::at(0., now),
            exiting: None,
            preview: None,
        }
    }
    pub fn present(
        &mut self,
        token: u64,
        entries: Vec<Entry>,
        selected: usize,
        visible: usize,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let animate = win32::animations_enabled();
        let first = self.cards.is_empty();
        self.token = token;
        self.exiting = None;
        self.selected = selected;
        self.count = entries.len();
        self.entrance.retarget(1., ENTER, animate, now);
        self.width.spring_to(visible as f32 * SLOT + 20., SPATIAL_SPRING, animate && !first, now);
        self.track.retarget(track_center(entries.len(), visible, selected), SPATIAL_SPRING, animate && !first, now);
        self.ring.retarget([selected as f32 * SLOT + 3., 8., SLOT - 6., 84.], SNAPPY_SPRING, animate && !first, now);
        let mut old = std::mem::take(&mut self.cards)
            .into_iter()
            .map(|card| (card.entry.key(), card))
            .collect::<std::collections::HashMap<_, _>>();
        for (index, entry) in entries.into_iter().enumerate() {
            let x = index as f32 * SLOT;
            let focus = f32::from(index == selected);
            let mut card = if let Some(mut card) = old.remove(&entry.key()) {
                card.entry = entry;
                card
            } else {
                Card { entry, x: Glide::at(x, now), focus: Glide::at(focus, now), opacity: Glide::at(1., now) }
            };
            card.x.spring_to(x, SPATIAL_SPRING, animate, now);
            card.focus.spring_to(focus, SNAPPY_SPRING, animate, now);
            card.opacity.retarget(1., ENTER, animate, now);
            self.cards.push(card);
        }
        for mut card in old.into_values() {
            card.opacity.retarget(0., REMOVE, animate, now);
            if card.opacity.is_active(now) {
                self.cards.push(card);
            }
        }
        cx.notify();
    }
    pub fn dismiss(&mut self, selected: usize, commit: bool, cx: &mut Context<Self>) {
        self.selected = selected.min(self.count.saturating_sub(1));
        self.exiting = Some(commit);
        self.entrance.retarget(0., exit_duration(ENTER), true, Instant::now());
        cx.notify();
    }
    pub fn hide(&mut self, _cx: &mut Context<Self>) {
        *self = Self::new();
    }
}
impl Render for SwitcherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().id("window-switcher").relative().size_full();
        if self.cards.is_empty() {
            return root;
        }
        let now = Instant::now();
        let animate = win32::animations_enabled();
        let token = self.token;
        let exiting = self.exiting;
        let interactive = exiting.is_none();
        if !animate {
            self.entrance.settle(now);
            self.width.settle(now);
            self.ring.settle(now);
            self.track.settle(now);
            for card in &mut self.cards {
                card.x.settle(now);
                card.focus.settle(now);
                card.opacity.settle(now);
            }
            if let Some((_, _, fade)) = &mut self.preview {
                fade.settle(now);
            }
        }
        let (progress, mut moving) = self.entrance.sample(now);
        if !interactive && (!moving || !animate) {
            self.hide(cx);
            if let Some(hwnd) = win32::hwnd_of(window) {
                // SAFETY: this is our own passive popup, never the foreground target.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            return root;
        }
        let viewport = window.viewport_size();
        let center = f32::from(viewport.width) / 2.;
        let t = theme(cx);
        let translucent = t.color.glass_elevated.alpha() < 1.;
        let label = t.type_scale.label;
        let accent = hsla(t.color.accent);
        let height = 100. + (label - 13.).max(0.) * 1.3;
        let top = (f32::from(viewport.height) - height) / 2.;
        let scale = 1. - if exiting == Some(false) { 0.03 } else { 0.05 } * (1. - progress);
        let (width, resizing) = self.width.sample(now);
        let (track, scrolling) = self.track.sample(now);
        let ([x, y, w, h], sliding) = self.ring.sample(now);
        moving |= resizing || scrolling || sliding;
        let left = center - width / 2.;
        let selected = self.selected;
        let count = self.count;
        let task = &self.cards[selected].entry;
        // Keep a single DWM registration while stepping. Do not churn HWNDs
        // for intermediate selections. A protected or minimized window uses its icon.
        if interactive
            && !sliding
            && !scrolling
            && top > 150.
            && !task.task.minimized
            && self.preview.as_ref().is_none_or(|(key, _, _)| *key != task.key())
        {
            let mut fade = Glide::at(0., now);
            let image = LiveThumbnail::open(window, &task.task);
            fade.retarget(1., Duration::from_millis(90), animate && image.is_some(), now);
            self.preview = Some((task.key(), image, fade));
        }
        if let Some((key, Some(image), fade)) = &mut self.preview {
            if *key != task.key() || !interactive || task.task.minimized || top <= 150. {
                image.hide();
            } else {
                let (alpha, fading) = fade.sample(now);
                moving |= fading;
                image.present(
                    Bounds::new(point(px(center - 110.), px(top - 144.)), size(px(220.), px(128.))),
                    window.scale_factor(),
                    if translucent { alpha } else { 1. },
                );
            }
        }
        self.cards.retain(|card| card.opacity.sample(now) != (0., false));
        let mut row = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .when(translucent, |s| s.opacity(progress))
            .child(
                popover_surface(&t)
                    .absolute()
                    .left(px(width * (1. - scale) / 2.))
                    .right(px(width * (1. - scale) / 2.))
                    .top(px(height * (1. - scale)))
                    .bottom_0(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(width / 2. + x - track))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h + height - 100.))
                    .rounded(px(12.))
                    .when(translucent, |ring| ring.shadow(crate::theme::glow(&t)))
                    .bg(accent.opacity(0.13))
                    .border_2()
                    .border_color(accent),
            );
        for (index, card) in self.cards.iter().enumerate() {
            let (offset, m) = card.x.sample(now);
            let (focus, f) = card.focus.sample(now);
            let (alpha, a) = card.opacity.sample(now);
            moving |= m || f || a;
            let x = width / 2. + offset - track;
            if x + SLOT < 0. || x > width {
                continue;
            }
            let entry = &card.entry;
            let key = entry.key();
            let selected = index == selected;
            let glow = focus.clamp(0., 1.);
            let pulse = if selected && exiting == Some(true) { 0.03 * (1. - progress) } else { 0. };
            let zoom = (1. + 0.045 * glow + pulse) * (0.9 + 0.1 * alpha);
            let color = hsla(if selected { t.color.text_primary } else { t.color.text_secondary });
            let side = 36. * zoom * if exiting == Some(true) { 1. } else { scale };
            let image = match &entry.icon {
                Some(image) => img(ImageSource::Render(image.clone())).size(px(side)).into_any_element(),
                None => icon(glyph::WINDOWED, side, color).into_any_element(),
            };
            let name = if entry.task.minimized {
                format!("{}, minimized", entry.task.title)
            } else {
                entry.task.title.clone()
            };
            let enabled = interactive && index < count;
            row = row.child(
                div()
                    .id(ElementId::NamedInteger("window".into(), key.0 as u64))
                    .when(index < count, |s| {
                        s.role(Role::ListBoxOption)
                            .aria_label(name)
                            .aria_selected(selected)
                            .aria_position_in_set(index + 1)
                            .aria_size_of_set(count)
                    })
                    .when(selected, |s| s.aria_active_descendant())
                    .absolute()
                    .left(px(x))
                    .top(px(8.))
                    .bottom(px(8.))
                    .w(px(SLOT))
                    .when(translucent, |s| s.opacity(alpha * (0.8 + 0.2 * glow)))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .when(enabled, |s| {
                        s.cursor_pointer().on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            pointer(token, Some(key), Gesture::Commit, cx);
                        })
                    })
                    .child(div().h(px(40.)).flex().items_center().child(image))
                    .child(
                        div()
                            .w(px(SLOT - 20.))
                            .text_center()
                            .text_size(px(label))
                            .line_height(px((label * 1.3).ceil()))
                            .text_color(color)
                            .truncate()
                            .child(entry.task.title.clone()),
                    )
                    .when(enabled, |s| {
                        s.child(
                            div()
                                .id("close")
                                .role(Role::Button)
                                .aria_label("Close window")
                                .absolute()
                                .right(px(5.))
                                .top(px(1.))
                                .size(px(18.))
                                .text_center()
                                .text_color(color)
                                .hover(|s| s.bg(accent.opacity(0.25)))
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    cx.stop_propagation();
                                    pointer(token, Some(key), Gesture::Close, cx);
                                })
                                .child("×"),
                        )
                    }),
            );
        }
        if moving && animate {
            cx.on_next_frame(window, |view, _, cx| {
                if !view.cards.is_empty() {
                    cx.notify();
                }
            });
        }
        let mut root =
            root.role(Role::ListBox).aria_label("Open windows").font_family(SharedString::from(t.font.ui.clone()));
        root.text_style().font_fallbacks = Some(ui_fallbacks());
        root.when(translucent, |s| s.bg(gpui::black().opacity(0.28 * progress)))
            .when(interactive, |s| {
                s.on_mouse_down(MouseButton::Left, move |_, _, cx| pointer(token, None, Gesture::Cancel, cx)).on_scroll(
                    move |event, _, cx| {
                        let delta = event.delta.pixel_delta(px(24.)).y;
                        if delta != px(0.) {
                            pointer(token, None, Gesture::Step { backward: delta > px(0.) }, cx);
                        }
                    },
                )
            })
            .child(row)
    }
}

#[test]
fn track_stays_centered_and_clamps_at_both_ends() {
    assert_eq!(track_center(12, 8, 0), 4. * SLOT);
    assert_eq!(track_center(12, 8, 6), 6.5 * SLOT);
    assert_eq!(track_center(12, 8, 11), 8. * SLOT);
}
