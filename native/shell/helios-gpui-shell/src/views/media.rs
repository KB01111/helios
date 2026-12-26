//! The Now playing widget: the current media session (any app that reports to Windows' media controls) with its
//! cover art, a progress line and previous, play or pause, and next. The glass is washed in a tint taken from the
//! art, so the card changes color with the music while every other card stays neutral.
//!
//! It repaints when the session changes and, while something plays and the desktop can be seen, once a second for
//! the progress line. An unmounted or paused card has no progress timer; a covered card skips repainting.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, ElementId, Entity, FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, MouseButton,
    ObjectFit, ParentElement, Render, Role, StatefulInteractiveElement, Styled, StyledImage, Subscription, Task,
    Window, div, img, linear_color_stop, linear_gradient, px,
};

use super::widgets::tooltip;
use crate::media::{MediaCommand, NowPlaying, format_time};
use crate::store::{Store, StoreEvent};
use crate::theme::{Hue, ThemeGlobal, card, card_header, chip, chip_hover, glow, glyph, hsla, icon, mono, theme};
use crate::widget_grid::{Footprint, WidgetKind};
use crate::win32;

pub struct MediaCard {
    store: Entity<Store>,
    mounted: bool,
    _ticker: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl MediaCard {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _subscriptions: vec![
                cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
                cx.subscribe_in(&store, window, |this, _, event, window, cx| {
                    if !this.mounted {
                        return;
                    }
                    match event {
                        StoreEvent::Media => {
                            this.sync_ticker(window, cx);
                            cx.notify();
                        }
                        StoreEvent::Widgets | StoreEvent::Apps => cx.notify(),
                        _ => {}
                    }
                }),
            ],
            store,
            mounted: false,
            _ticker: None,
        }
    }

    pub(super) fn mount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mounted {
            return;
        }
        self.mounted = true;
        self.sync_ticker(window, cx);
        // Hidden-session events were not forwarded to the cached body. Invalidate once on remount.
        cx.notify();
    }

    pub(super) fn unmount(&mut self) {
        self.mounted = false;
        self._ticker = None;
    }

    fn advancing(&self, cx: &App) -> bool {
        self.store.read(cx).now_playing.as_ref().is_some_and(|playing| playing.playing && playing.timeline.is_some())
    }

    fn sync_ticker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !should_poll(self.mounted, self.advancing(cx)) {
            self._ticker = None;
            return;
        }
        if self._ticker.is_some() {
            return;
        }
        self._ticker = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update_in(cx, |this, window, cx| {
                    // The current session may have changed before its notification is processed.
                    if should_poll(this.mounted, this.advancing(cx))
                        && win32::hwnd_of(window).is_none_or(|hwnd| !win32::desktop_occluded(hwnd))
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
    }
}

fn rgb(tint: [u8; 3]) -> Hsla {
    gpui::rgb((u32::from(tint[0]) << 16) | (u32::from(tint[1]) << 8) | u32::from(tint[2])).into()
}

fn artwork(t: &helios_theme::Theme, playing: &NowPlaying, size: f32) -> impl IntoElement {
    let radius = px((size / 6.).clamp(8., 14.));
    match &playing.art {
        Some(art) => div()
            .flex_none()
            .size(px(size))
            .rounded(radius)
            .border_1()
            .border_color(gpui::white().opacity(0.10))
            .overflow_hidden()
            .child(img(ImageSource::Render(art.image.clone())).size_full().rounded(radius).object_fit(ObjectFit::Cover))
            .into_any_element(),
        None => div()
            .flex_none()
            .size(px(size))
            .rounded(radius)
            .flex()
            .items_center()
            .justify_center()
            .bg(hsla(t.color.accent).opacity(0.16))
            .border_1()
            .border_color(hsla(t.color.hairline))
            .child(icon(glyph::MUSIC, (size * 0.36).min(40.), hsla(t.color.accent_bright)))
            .into_any_element(),
    }
}

/// The round play or pause button: the one filled control on the card.
fn play_button(t: &helios_theme::Theme, playing: bool, size: f32, store: Entity<Store>) -> impl IntoElement {
    let accent = hsla(t.color.accent);
    let focus_glow = glow(t);
    div()
        .id("media-play")
        .role(Role::Button)
        .aria_label(if playing { "Pause" } else { "Play" })
        .tab_index(0)
        .flex_none()
        .size(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(accent)
        .border_1()
        .border_color(hsla(t.color.accent_bright).opacity(0.6))
        .cursor_pointer()
        .hover(move |s| s.bg(crate::theme::mix(accent, gpui::white(), 0.12)))
        .active(move |s| s.bg(crate::theme::mix(accent, gpui::black(), 0.12)))
        // The ring uses the glyph's colour, which contrasts with the fill (a white contrast highlight included).
        .focus_visible(move |s| s.border_2().border_color(hsla(crate::access::on_accent())).shadow(focus_glow.clone()))
        .tooltip(tooltip(if playing { "Pause" } else { "Play" }))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |_, _, cx| store.update(cx, |s, cx| s.media_command(MediaCommand::TogglePlay, cx)))
        .child(icon(if playing { glyph::PAUSE } else { glyph::PLAY }, size * 0.42, hsla(crate::access::on_accent())))
}

fn transport_button(
    t: &helios_theme::Theme,
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: &'static str,
    enabled: bool,
    on_activate: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let hover_fill = gpui::white().opacity(0.08);
    let focus_ring = hsla(t.color.accent_bright);
    let focus_glow = glow(t);
    div()
        .id(id.into())
        .role(Role::Button)
        .aria_label(label)
        // gpui-fast 0.1.20 has no disabled state for accessibility (see "Accessibility" in gpui-shell.md); until it
        // does, a disabled button says so in its description, like disabled menu items.
        .when(!enabled, |button| button.aria_description("Unavailable"))
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.metrics.control_radius))
        .border_1()
        .border_color(gpui::transparent_black())
        .tooltip(tooltip(label))
        .when(enabled, |this| {
            this.tab_index(0)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_fill))
                .active(move |s| s.bg(hover_fill.opacity(0.4)))
                .focus_visible(move |s| s.border_color(focus_ring).shadow(focus_glow.clone()))
                .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                .on_click(move |_, window, cx| on_activate(window, cx))
        })
        .when(!enabled, |this| this.opacity(0.35))
        .child(match glyph {
            "−10" | "+10" => {
                div().text_size(px(11.)).text_color(hsla(t.color.text_body)).child(glyph).into_any_element()
            }
            _ => icon(glyph, 15., hsla(t.color.text_body)).into_any_element(),
        })
}

fn controls(t: &helios_theme::Theme, playing: &NowPlaying, play_size: f32, store: &Entity<Store>) -> impl IntoElement {
    let (previous, next) = (store.clone(), store.clone());
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .child(transport_button(
            t,
            "media-previous",
            glyph::PREVIOUS,
            "Previous",
            playing.can_previous,
            move |_, cx| {
                previous.update(cx, |s, cx| s.media_command(MediaCommand::Previous, cx));
            },
        ))
        .when(playing.can_seek && playing.timeline.is_some(), |this| {
            let back = store.clone();
            this.child(transport_button(t, "media-back", "−10", "Back 10 seconds", true, move |_, cx| {
                back.update(cx, |s, cx| s.media_command(MediaCommand::SeekBy(-10), cx));
            }))
        })
        .when(playing.can_toggle, |this| this.child(play_button(t, playing.playing, play_size, store.clone())))
        .when(playing.can_seek && playing.timeline.is_some(), |this| {
            let forward = store.clone();
            this.child(transport_button(t, "media-forward", "+10", "Forward 10 seconds", true, move |_, cx| {
                forward.update(cx, |s, cx| s.media_command(MediaCommand::SeekBy(10), cx));
            }))
        })
        .child(transport_button(t, "media-next", glyph::NEXT, "Next", playing.can_next, move |_, cx| {
            next.update(cx, |s, cx| s.media_command(MediaCommand::Next, cx));
        }))
}

fn progress(t: &helios_theme::Theme, playing: &NowPlaying, tint: Hsla, times: bool) -> Option<impl IntoElement> {
    let timeline = playing.timeline?;
    let now = Instant::now();
    let fraction = timeline.progress_at(now, playing.playing);
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div().relative().h(px(3.)).w_full().rounded_full().bg(gpui::white().opacity(0.10)).child(
                    div().absolute().left_0().top_0().h_full().w(gpui::relative(fraction)).rounded_full().bg(tint),
                ),
            )
            .when(times, |this| {
                this.child(
                    mono(t)
                        .flex()
                        .justify_between()
                        .text_size(px(10.5))
                        .text_color(hsla(t.color.text_secondary))
                        .child(format_time(timeline.position_at(now, playing.playing)))
                        .child(format_time(timeline.duration)),
                )
            }),
    )
}

impl Render for MediaCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let store = self.store.read(cx);
        let large = store.widgets().get(WidgetKind::Media).is_some_and(|w| w.size == Footprint::Large);
        let playing = store.now_playing.clone();
        let player = playing.as_ref().map(|p| store.player_name(&p.app_id));

        let Some(playing) = playing else {
            return card(&t, Hue::Accent)
                .id("media-card")
                .child(card_header(&t, glyph::MUSIC, "Now playing", Hue::Accent, div()))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_none()
                                .size(px(44.))
                                .rounded(px(10.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(gpui::white().opacity(0.04))
                                .border_1()
                                .border_color(hsla(t.color.hairline))
                                .child(icon(glyph::MUSIC, 18., hsla(t.color.text_secondary))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(t.type_scale.body))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(hsla(t.color.text_primary))
                                        .child("Nothing playing"),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .line_height(px(17.))
                                        .text_color(hsla(t.color.text_secondary))
                                        .child("Play music or a video in any app and it shows up here."),
                                ),
                        ),
                )
                .into_any_element();
        };

        let tint = playing.art.as_ref().map(|art| rgb(art.tint)).unwrap_or_else(|| hsla(t.color.accent_bright));
        // The cover-art wash: the tint pooled in the top-left corner, fading out before the controls.
        let wash = div().absolute().inset_0().rounded(px(t.metrics.card_radius)).bg(linear_gradient(
            135.,
            linear_color_stop(tint.opacity(0.30), 0.),
            linear_color_stop(tint.opacity(0.0), 0.75),
        ));
        let show_store = self.store.clone();
        let chip_ring = hsla(t.color.accent_bright);
        let chip_glow = glow(&t);
        let player_chip = div()
            .id("media-player")
            .role(Role::Button)
            .aria_label("Show the player")
            .tab_index(0)
            .rounded(px(t.metrics.control_radius))
            .border_1()
            .border_color(gpui::transparent_black())
            .focus_visible(move |s| s.border_color(chip_ring).shadow(chip_glow.clone()))
            .child(
                chip(&t)
                    .max_w(px(150.))
                    .cursor_pointer()
                    .hover(chip_hover(&t))
                    .child(div().min_w_0().truncate().child(player.unwrap_or_default()))
                    .child(icon(glyph::CHEVRON, 12., hsla(t.color.text_secondary))),
            )
            .tooltip(tooltip("Show the player"))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_click(move |_, _, cx| show_store.update(cx, |store, cx| store.show_player(cx)));

        let title = div()
            .min_w_0()
            .truncate()
            .text_size(px(if large { 16. } else { 14. }))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.color.text_primary))
            .child(playing.title.clone());
        // Browsers often report a title and no artist; then the title stands alone.
        let artist = (!playing.artist.is_empty()).then(|| {
            div()
                .min_w_0()
                .truncate()
                .text_size(px(12.5))
                .text_color(hsla(t.color.text_body))
                .child(playing.artist.clone())
        });

        let body =
            if large {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div().flex().gap(px(14.)).items_end().child(artwork(&t, &playing, 132.)).child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(title).children(artist),
                        ),
                    )
                    .child(div().flex_1())
                    .children(progress(&t, &playing, tint, true))
                    .child(div().flex().justify_center().child(controls(&t, &playing, 40., &self.store)))
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(artwork(&t, &playing, 52.))
                            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(title).children(artist))
                            .child(controls(&t, &playing, 32., &self.store)),
                    )
                    .children(progress(&t, &playing, tint, false))
            };

        card(&t, Hue::Accent)
            .id("media-card")
            .child(wash)
            .child(card_header(&t, glyph::MUSIC, "Now playing", Hue::Accent, player_chip))
            .child(body)
            .into_any_element()
    }
}

fn should_poll(mounted: bool, advancing: bool) -> bool {
    mounted && advancing
}

#[cfg(test)]
mod tests {
    use super::should_poll;

    #[test]
    fn media_card_only_polls_when_mounted_and_advancing() {
        assert!(should_poll(true, true));
        assert!(!should_poll(true, false));
        assert!(!should_poll(false, true));
        assert!(!should_poll(false, false));
    }
}
