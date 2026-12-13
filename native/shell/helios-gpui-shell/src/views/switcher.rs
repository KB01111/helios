//! Passive Alt+Tab popup. The owner handles selection and activation synchronously.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, ElementId, ImageSource, RenderImage, Role, SharedString, Window, div, img, prelude::*, px};

use crate::glide::Glide;
use crate::theme::{glyph, hsla, icon, popover_surface, theme, ui_fallbacks};
use crate::win32;

const SLOT: f32 = 112.;
const ENTER: Duration = Duration::from_millis(100);
const SLIDE: Duration = Duration::from_millis(115);

pub struct Entry {
    pub title: String,
    pub icon: Option<Arc<RenderImage>>,
    pub minimized: bool,
}

pub struct SwitcherView {
    entries: Vec<Entry>,
    selected: usize,
    entrance: Glide,
    marker: Glide,
}

impl SwitcherView {
    pub fn new() -> Self {
        let now = Instant::now();
        Self { entries: Vec::new(), selected: 0, entrance: Glide::at(1., now), marker: Glide::at(0., now) }
    }

    pub fn present(&mut self, entries: Vec<Entry>, selected: usize, cx: &mut Context<Self>) {
        let now = Instant::now();
        self.selected = selected.min(entries.len().saturating_sub(1));
        self.entries = entries;
        self.marker = Glide::at(self.selected as f32, now);
        self.entrance = Glide::at(0., now);
        self.entrance.retarget(1., ENTER, win32::animations_enabled(), now);
        cx.notify();
    }

    pub fn update_selection(&mut self, entries: Vec<Entry>, selected: usize, cx: &mut Context<Self>) {
        let now = Instant::now();
        let animate = win32::animations_enabled();
        self.selected = selected.min(entries.len().saturating_sub(1));
        self.entries = entries;
        self.entrance.retarget(1., ENTER, animate, now);
        self.marker.retarget(self.selected as f32, SLIDE, animate, now);
        cx.notify();
    }

    pub fn hide(&mut self, _cx: &mut Context<Self>) {
        // The owner hides the HWND immediately. A pending frame must not start another redraw.
        self.entries.clear();
    }
}

impl Render for SwitcherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.entries.is_empty() {
            return div().id("window-switcher");
        }
        let now = Instant::now();
        let (progress, entering) = self.entrance.sample(now);
        let (marker, sliding) = self.marker.sample(now);
        if entering || sliding {
            cx.on_next_frame(window, |view, _, cx| {
                if !view.entries.is_empty() {
                    cx.notify();
                }
            });
        }

        let t = theme(cx);
        let accent = hsla(t.color.accent);
        let label = t.type_scale.label;
        // Scale the plate and icons around fixed feet. Titles never reflow as the popup settles.
        let inset = px(3. * (1. - progress));
        let size = 34. + 2. * progress;
        let count = self.entries.len();
        // The popup never takes focus (the key hook drives it), so the selected option is what a screen reader
        // announces: its title, whether it is minimized, and its place in the list.
        let mut root = div()
            .id("window-switcher")
            .role(Role::ListBox)
            .aria_label("Open windows")
            .relative()
            .size_full()
            .font_family(SharedString::from(t.font.ui.clone()));
        root.text_style().font_fallbacks = Some(ui_fallbacks());
        // Keep opaque themes (including Windows contrast themes) opaque throughout.
        root.when(t.color.glass_elevated.alpha() < 1., |root| root.opacity(0.65 + 0.35 * progress))
            .child(popover_surface(&t).absolute().left(inset).right(inset).top(inset).bottom_0())
            .child(div().absolute().left(px(10.)).top(px(8.)).bottom(px(8.)).flex().children(
                self.entries.iter().enumerate().map(|(index, entry)| {
                    let selected = index == self.selected;
                    let color = hsla(if selected { t.color.text_primary } else { t.color.text_secondary });
                    let image = match &entry.icon {
                        Some(image) => img(ImageSource::Render(image.clone())).size(px(size)).into_any_element(),
                        None => icon(glyph::WINDOWED, size, color).into_any_element(),
                    };
                    let name =
                        if entry.minimized { format!("{}, minimized", entry.title) } else { entry.title.clone() };
                    div()
                        .id(ElementId::NamedInteger("window".into(), index as u64))
                        .role(Role::ListBoxOption)
                        .aria_label(name)
                        .aria_selected(selected)
                        .aria_position_in_set(index + 1)
                        .aria_size_of_set(count)
                        .when(selected, |tile| tile.aria_active_descendant())
                        .w(px(SLOT))
                        .h_full()
                        .flex_none()
                        .px(px(3.))
                        .child(
                            div()
                                .size_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(px(5.))
                                .rounded(px(12.))
                                .border_2()
                                .border_color(if selected { accent } else { accent.opacity(0.) })
                                .child(div().h(px(36.)).flex_none().flex().items_end().child(image))
                                .child(
                                    div()
                                        .w(px(SLOT - 20.))
                                        .text_center()
                                        .text_size(px(label))
                                        .line_height(px((label * 1.3).ceil()))
                                        .text_color(color)
                                        .truncate()
                                        .child(entry.title.clone()),
                                )
                                .when(entry.minimized, |tile| {
                                    tile.relative()
                                        .child(div().absolute().right(px(8.)).top(px(9.)).w(px(9.)).h(px(2.)).bg(color))
                                }),
                        )
                }),
            ))
            .child(
                div()
                    .absolute()
                    .left(px(10. + SLOT * (marker.min((self.entries.len() - 1) as f32) + 0.5) - 13.))
                    .bottom(px(7.))
                    .w(px(26.))
                    .h(px(4.))
                    .rounded_full()
                    .bg(accent),
            )
    }
}
