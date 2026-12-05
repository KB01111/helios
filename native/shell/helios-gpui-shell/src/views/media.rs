//! The Now playing widget: the current media session (any app that reports to Windows' media controls) with its
//! cover art, a progress line and previous, play or pause, and next. The glass is washed in a tint taken from the
//! art, so the card changes color with the music while every other card stays neutral.
//!
//! It repaints when the session changes and, while something plays and the desktop can be seen, once a second for
//! the progress line. Paused, hidden or covered, it draws nothing.

use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Entity, FontWeight, Hsla, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement, Render,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, Task, Window, div, img, linear_color_stop,
    linear_gradient, px,
};

use super::widgets::{icon_button, tooltip};
use crate::media::{MediaCommand, NowPlaying, format_time};
use crate::store::{Store, StoreEvent};
use crate::theme::{Hue, ThemeGlobal, card, card_header, chip, chip_hover, glyph, hsla, icon, mono, theme};
use crate::widget_grid::{Footprint, WidgetKind};
use crate::win32;

pub struct MediaCard {
    store: Entity<Store>,
    _ticker: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl MediaCard {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ticker_store = store.clone();
        let ticker = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let alive = this.update_in(cx, |_, window, cx| {
                    let advancing = ticker_store
                        .read(cx)
                        .now_playing
                        .as_ref()
                        .is_some_and(|playing| playing.playing && playing.timeline.is_some());
                    let visible = win32::hwnd_of(window).is_none_or(|hwnd| !win32::desktop_occluded(hwnd));
                    if advancing && visible {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            _subscriptions: vec![
                cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
                cx.subscribe(&store, |_, _, event, cx| {
                    if matches!(event, StoreEvent::Media | StoreEvent::Widgets | StoreEvent::Apps) {
                        cx.notify();
                    }
                }),
            ],
            store,
            _ticker: ticker,
        }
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
    div()
        .id("media-play")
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
        .tooltip(tooltip(if playing { "Pause" } else { "Play" }))
        .on_click(move |_, _, cx| store.read(cx).media_command(MediaCommand::TogglePlay))
        .child(icon(if playing { glyph::PAUSE } else { glyph::PLAY }, size * 0.42, gpui::white()))
}

fn controls(t: &helios_theme::Theme, playing: &NowPlaying, play_size: f32, store: &Entity<Store>) -> impl IntoElement {
    let (previous, next) = (store.clone(), store.clone());
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .child(
            icon_button(t, "media-previous", glyph::PREVIOUS, "Previous", move |_, cx| {
                previous.read(cx).media_command(MediaCommand::Previous);
            })
            .when(!playing.can_previous, |this| this.opacity(0.35)),
        )
        .when(playing.can_toggle, |this| this.child(play_button(t, playing.playing, play_size, store.clone())))
        .child(
            icon_button(t, "media-next", glyph::NEXT, "Next", move |_, cx| {
                next.read(cx).media_command(MediaCommand::Next);
            })
            .when(!playing.can_next, |this| this.opacity(0.35)),
        )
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
        let large = store.state.widgets.get(WidgetKind::Media).is_some_and(|w| w.size == Footprint::Large);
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
        let player_chip = div()
            .id("media-player")
            .child(
                chip(&t)
                    .max_w(px(150.))
                    .cursor_pointer()
                    .hover(chip_hover(&t))
                    .child(div().min_w_0().truncate().child(player.unwrap_or_default()))
                    .child(icon(glyph::CHEVRON, 12., hsla(t.color.text_secondary))),
            )
            .tooltip(tooltip("Show the player"))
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
