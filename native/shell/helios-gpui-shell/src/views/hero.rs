//! The hero block: the time-of-day eyebrow, the wall clock, the localized date and the app count chip. It wakes
//! once a minute, on the minute, and repaints only when the text it shows changed.

use gpui::{
    Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, px,
};

use super::{now_minute, until_next_minute};
use crate::clock::{self, Minute};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, chip, chip_hover, eyebrow, glyph, hsla, icon, mono, tabular, theme};

/// Fixed height of the block (the clock is laid out from it, never measured).
pub const HEIGHT: f32 = 196.;

pub struct HeroClock {
    store: Entity<Store>,
    now: Minute,
    date: SharedString,
    twenty_four_hour: bool,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl HeroClock {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(until_next_minute()).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |_, _, event, cx| {
                if *event == StoreEvent::Apps {
                    cx.notify(); // The app count changed.
                }
            }),
        ];
        Self {
            store,
            now: now_minute(),
            date: crate::win32::localized_date().into(),
            twenty_four_hour: crate::win32::uses_24_hour_clock(),
            _tick: tick,
            _subscriptions: subscriptions,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let now = now_minute();
        let date: SharedString = crate::win32::localized_date().into();
        if now != self.now || date != self.date {
            self.now = now;
            self.date = date;
            cx.notify();
        }
    }
}

impl Render for HeroClock {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let ty = &t.type_scale;
        let count = self.store.read(cx).desktop_apps().len();
        let loaded = self.store.read(cx).apps_loaded;
        let badge = loaded.then(|| {
            mono(&t)
                .h(px(20.))
                .min_w(px(20.))
                .px(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(hsla(t.color.accent))
                .text_size(px(11.5))
                .font_weight(FontWeight::BOLD)
                .text_color(gpui::white())
                .child(count.to_string())
        });
        let chip_label = if loaded { "apps on this desktop" } else { "Finding your apps…" };
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .child(eyebrow(&t, clock::eyebrow(self.now), ty.eyebrow))
            .child(
                div()
                    .mt(px(2.))
                    .text_size(px(ty.clock))
                    .line_height(px(ty.clock * 1.06))
                    .font_weight(FontWeight::BOLD)
                    .font_features(tabular())
                    .text_color(hsla(t.color.text_primary))
                    .child(clock::format_clock(self.now, self.twenty_four_hour)),
            )
            .child(
                div()
                    .text_size(px(ty.date))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(hsla(t.color.text_date))
                    .child(self.date.clone()),
            )
            .child(
                div().mt(px(14.)).flex().child(
                    chip(&t)
                        .id("app-count")
                        .h(px(30.))
                        .pl(px(if loaded { 5. } else { 14. }))
                        .pr(px(10.))
                        .gap(px(8.))
                        .text_size(px(12.5))
                        .cursor_pointer()
                        .hover(chip_hover(&t))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.store.update(cx, |store, cx| store.set_drawer(Some(Default::default()), cx));
                        }))
                        .children(badge)
                        .child(chip_label)
                        .child(icon(glyph::CHEVRON, 13., hsla(t.color.accent_bright))),
                ),
            )
    }
}
