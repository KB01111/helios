//! Passive, non-activating Alt+Tab window. Only the owner commits a selection.
use super::dock_preview::LiveThumbnail;
use crate::glide::{Glide, RectSpring, exit_duration};
use crate::switcher::pointer;
use crate::switcher_keys::Gesture;
use crate::switcher_layout::{ENTER, REMOVE, SCROLL, SELECTION, SLOT, layout};
use crate::theme::{glyph, hsla, icon, popover_surface, theme, ui_fallbacks};
use crate::win32::{self, TaskWindow};
use gpui::{
    Bounds, Context, ElementId, ImageSource, MouseButton, RenderImage, Role, SharedString, Window, div, img, point,
    prelude::*, px, size,
};
use std::sync::Arc;
use std::time::Instant;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};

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
    exiting: bool,
    preview: Option<(Key, Option<LiveThumbnail>)>,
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
            exiting: false,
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
        if self.token != token {
            // A new gesture cannot inherit the previous gesture's thumbnails,
            // retiring cards or spring velocities.
            *self = Self::new();
        }
        let first = self.cards.is_empty();
        if self
            .cards
            .get(self.selected)
            .zip(entries.get(selected))
            .is_some_and(|(old, new)| old.entry.key() == new.key() && old.entry.task.minimized != new.task.minimized)
        {
            self.preview = None;
        }
        self.token = token;
        self.exiting = false;
        self.selected = selected;
        self.count = entries.len();
        self.entrance.retarget(1., ENTER, animate, now);
        self.width.spring_to(visible as f32 * SLOT + 20., SCROLL, animate && !first, now);
        self.track.retarget(track_center(entries.len(), visible, selected), SCROLL, animate && !first, now);
        self.ring.retarget([selected as f32 * SLOT + 3., 8., SLOT - 6., 84.], SELECTION, animate && !first, now);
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
            card.x.spring_to(x, SCROLL, animate, now);
            card.focus.spring_to(focus, SELECTION, animate, now);
            card.opacity.retarget(1., ENTER, animate, now);
            self.cards.push(card);
        }
        // Drop the previous selection's native thumbnail immediately, even
        // before the next GPUI frame, so it cannot cover new selection content.
        if self
            .preview
            .as_ref()
            .is_some_and(|(key, _)| self.cards.get(selected).is_none_or(|card| card.entry.key() != *key))
        {
            self.preview = None;
        }
        for mut card in old.into_values() {
            card.opacity.retarget(0., REMOVE, animate, now);
            if card.opacity.is_active(now) {
                self.cards.push(card);
            }
        }
        cx.notify();
    }
    pub fn dismiss(&mut self, selected: usize, cx: &mut Context<Self>) {
        self.selected = selected.min(self.count.saturating_sub(1));
        self.preview = None;
        self.exiting = true;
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
        let interactive = !self.exiting;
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
        let geometry = layout(f32::from(viewport.width), f32::from(viewport.height), height, label + 1.);
        // Move both glass panels as a single composition, not the background
        // independently of the selection ring and icons.
        let shift = 8. * (1. - progress);
        let top = geometry.row_top + shift;
        let (width, resizing) = self.width.sample(now);
        let (track, scrolling) = self.track.sample(now);
        let ([x, y, w, h], sliding) = self.ring.sample(now);
        moving |= resizing || scrolling || sliding;
        let left = center - width / 2.;
        let selected = self.selected;
        let count = self.count;
        let Some(card) = self.cards.get(selected) else { return root };
        let task = &card.entry;
        let key = task.key();

        // Never create/reposition a native thumbnail during entry or a
        // selection spring. Show the stable icon/title fallback immediately.
        let stable = interactive && !moving;
        let can_preview = stable && geometry.preview.is_some() && !task.task.minimized;
        if can_preview && self.preview.as_ref().is_none_or(|(current, _)| *current != key) {
            self.preview = Some((key, LiveThumbnail::open(window, &task.task)));
        }
        let mut live_visible = false;
        let mut preview_failed = false;
        if let Some((current, Some(image))) = &mut self.preview {
            if can_preview && *current == key {
                if let Some(slot) = geometry.preview {
                    live_visible = image.present(
                        Bounds::new(
                            point(px(slot.left + 12.), px(slot.top + 10.)),
                            size(px(slot.width - 24.), px(slot.image_height() - 18.)),
                        ),
                        window.scale_factor(),
                        1.,
                    );
                    preview_failed = !live_visible;
                }
            }
            if !live_visible {
                image.hide();
            }
        }

        if preview_failed {
            // Destroy the native host, even if a partial placement failed.
            // Keep the fallback for this selection rather than retrying each frame.
            self.preview = Some((key, None));
        }

        // Stable preview frame: the title always belongs to the selected card,
        // and protected/minimized/unavailable thumbnails retain the icon fallback.
        let preview_panel = geometry.preview.map(|slot| {
            let foreground = hsla(t.color.text_primary);
            let artwork = match &task.icon {
                Some(image) => img(ImageSource::Render(image.clone())).size(px(72.)).into_any_element(),
                None => icon(glyph::WINDOWED, 64., foreground).into_any_element(),
            };
            let title = task.task.title.clone();
            popover_surface(&t)
                .absolute()
                .left(px(slot.left))
                .top(px(slot.top + shift))
                .w(px(slot.width))
                .h(px(slot.height))
                .overflow_hidden()
                .when(translucent, |s| s.opacity(progress))
                .when(interactive, |s| {
                    s.cursor_pointer().on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.stop_propagation();
                        pointer(token, Some(key), Gesture::Commit, cx);
                    })
                })
                .when(!live_visible, |s| {
                    s.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top_0()
                            .h(px(slot.image_height()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(artwork),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .left(px(14.))
                        .right(px(14.))
                        .bottom(px(9.))
                        .text_center()
                        .text_size(px(label + 1.))
                        .line_height(px(((label + 1.) * 1.3).ceil()))
                        .text_color(foreground)
                        .truncate()
                        .child(title),
                )
        });
        self.cards.retain(|card| card.opacity.sample(now) != (0., false));
        let mut row = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(height))
            .overflow_hidden()
            .when(translucent, |s| s.opacity(progress))
            .child(popover_surface(&t).absolute().left_0().right_0().top_0().bottom_0())
            .child(
                div()
                    .absolute()
                    .left(px(width / 2. + x - track))
                    .top(px(y))
                    .w(px(w))
                    .h(px(h + height - 100.))
                    .rounded(px(12.))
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
            let zoom = (1. + 0.035 * glow) * (0.94 + 0.06 * alpha);
            let color = hsla(if selected { t.color.text_primary } else { t.color.text_secondary });
            let side = 36. * zoom;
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
        root.when(translucent, |s| s.bg(gpui::black().opacity(0.12 * progress)))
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
            .when_some(preview_panel, |root, panel| root.child(panel))
            .child(row)
    }
}

#[test]
fn track_stays_centered_and_clamps_at_both_ends() {
    assert_eq!(track_center(12, 8, 0), 4. * SLOT);
    assert_eq!(track_center(12, 8, 6), 6.5 * SLOT);
    assert_eq!(track_center(12, 8, 11), 8. * SLOT);
}
