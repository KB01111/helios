//! The performance pill: frames per second, the slowest frame and the display's rate, from GPUI's own
//! draw-duration histograms. Sampled at 4 Hz only while shown, inside a fixed-width box so a changing number never
//! re-lays out its neighbors. When nothing is drawing it says so rather than inventing a rate.

use std::time::{Duration, Instant};

use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, Window, div, px,
};
use hdrhistogram::Histogram;
use helios_theme::FrameHealth;

use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, floating_theme, hsla, mono};

/// Fixed, so a changing number never re-lays out the bar.
pub const WIDTH: f32 = 236.;
const SAMPLE: Duration = Duration::from_millis(250);
/// Stats cover the last second, so one slow frame stays readable for a moment.
const WINDOW: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, PartialEq)]
struct Reading {
    fps: u32,
    max_ms: f32,
    hz: Option<u32>,
}

pub struct Telemetry {
    store: Entity<Store>,
    reading: Option<Reading>,
    _sampler: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl Telemetry {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe_in(&store, window, |this, store, event, window, cx| {
                if *event == StoreEvent::Telemetry {
                    let visible = store.read(cx).state.telemetry_visible;
                    this.set_sampling(visible, window, cx);
                }
            }),
        ];
        let mut this = Self { store: store.clone(), reading: None, _sampler: None, _subscriptions: subscriptions };
        let visible = store.read(cx).state.telemetry_visible;
        this.set_sampling(visible, window, cx);
        this
    }

    fn set_sampling(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let log_frames = std::env::var_os("HELIOS_SHELL_FRAME_LOG").is_some();
        if !on && !log_frames {
            self._sampler = None; // Dropping the task stops it: a hidden pill costs nothing.
            return;
        }
        if self._sampler.is_some() {
            return;
        }
        self._sampler = Some(cx.spawn_in(window, async move |this, cx| {
            // (when, cumulative draw histogram, whether this sample repainted the pill itself)
            let mut history: Vec<(Instant, Histogram<u64>, bool)> = Vec::new();
            let mut interval = SAMPLE;
            loop {
                cx.background_executor().timer(interval).await;
                let sampled = this.update_in(cx, |this, window, cx| {
                    // Preserve frame logging while minimized without probing the display four times per second.
                    let minimized = crate::win32::hwnd_of(window).is_some_and(|hwnd| {
                        // SAFETY: IsIconic only queries the shell window.
                        unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(hwnd).as_bool() }
                    });
                    interval = if minimized { WINDOW } else { SAMPLE };
                    // A diagnostic capture must not force a visible counter or repaint the bar.
                    let show_reading = !minimized && this.store.read(cx).state.telemetry_visible;
                    let hz = if !show_reading {
                        None
                    } else {
                        window
                            .refresh_interval(cx)
                            .filter(|i| !i.is_zero())
                            .map(|interval| (1.0 / interval.as_secs_f64()).round() as u32)
                    };
                    (window.frame_duration_snapshot().draw_duration_histogram, hz, show_reading)
                });
                let Ok((draws, hz, show_reading)) = sampled else { break };
                let now = Instant::now();
                if log_frames {
                    log_frames_since(history.last().map(|(_, last, _)| last), &draws);
                }
                if !show_reading {
                    history.clear();
                    history.push((now, draws, false));
                    continue;
                }
                history.retain(|(at, _, _)| now.duration_since(*at) <= WINDOW);
                let reading = match history.first() {
                    Some((oldest_at, oldest, _)) => {
                        let mut recent = draws.clone();
                        let elapsed = now.duration_since(*oldest_at).as_secs_f64().max(0.001);
                        // The pill's own repaints are not the desktop's frames: leave them out, or an idle
                        // desktop would read as a few fps because the pill redrew to say "idle".
                        let own = history.iter().filter(|(_, _, repainted)| *repainted).count() as u64;
                        match recent.subtract(oldest) {
                            Ok(()) => {
                                let fps = (recent.len().saturating_sub(own) as f64 / elapsed).round() as u32;
                                // Only the pill's own repaints: report idle with no max, or that max would change
                                // the reading, which repaints the pill, which changes the max… forever.
                                let max_ms = if fps == 0 { 0.0 } else { recent.max() as f32 / 1_000_000.0 };
                                Reading { fps, max_ms, hz }
                            }
                            Err(_) => Reading { fps: 0, max_ms: 0.0, hz },
                        }
                    }
                    None => Reading { fps: 0, max_ms: 0.0, hz },
                };
                let Ok(repainted) = this.update(cx, |this, cx| {
                    let changed = this.reading.as_ref() != Some(&reading);
                    if changed {
                        this.reading = Some(reading);
                        cx.notify();
                    }
                    changed
                }) else {
                    break;
                };
                history.push((now, draws, repainted));
            }
        }));
    }
}

/// HELIOS_SHELL_FRAME_LOG: one stderr line per 250 ms sample in which frames were drawn (the sample's own frames
/// only, so lines never overlap), for measuring a release build. Includes the pill's own repaints.
fn log_frames_since(previous: Option<&Histogram<u64>>, draws: &Histogram<u64>) {
    let mut delta = draws.clone();
    if let Some(previous) = previous
        && delta.subtract(previous).is_err()
    {
        return;
    }
    if delta.is_empty() {
        return;
    }
    let ms = |q: f64| delta.value_at_quantile(q) as f64 / 1_000_000.0;
    eprintln!("frames {} p50 {:.3} p99 {:.3} max {:.3} ms", delta.len(), ms(0.5), ms(0.99), ms(1.0));
}

/// `233 fps · 3.9 ms max · 240 Hz`, or `idle · 240 Hz` when no frame was drawn in the last second.
fn format(reading: &Reading) -> String {
    let hz = reading.hz.map(|hz| format!(" · {hz} Hz")).unwrap_or_default();
    if reading.fps == 0 {
        format!("idle · 0 redraws{hz}")
    } else {
        format!("{} fps · {:.1} ms max{hz}", reading.fps, reading.max_ms)
    }
}

impl Render for Telemetry {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = floating_theme(cx);
        let error = cx.global::<ThemeGlobal>().error.clone();
        let reading = self.reading.clone().unwrap_or(Reading { fps: 0, max_ms: 0.0, hz: None });
        let health = if reading.fps == 0 { FrameHealth::Good } else { FrameHealth::classify(reading.max_ms) };
        let text: SharedString = match &error {
            Some(_) => "theme.json not applied · see log".into(),
            None => format(&reading).into(),
        };
        let _ = &self.store;
        // A micro-readout inside the top bar: no glass of its own, just a status dot and mono figures.
        div()
            .flex()
            .items_center()
            .w(px(WIDTH))
            .h(px(26.))
            .px(px(8.))
            .gap(px(7.))
            .justify_end()
            .child(div().flex_none().size(px(6.)).rounded_full().bg(hsla(if error.is_some() {
                t.color.warn
            } else {
                health.color(&t.color)
            })))
            .child(
                mono(&t).min_w_0().truncate().text_size(px(11.)).text_color(hsla(t.color.text_secondary)).child(text),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_readings() {
        assert_eq!(format(&Reading { fps: 233, max_ms: 3.94, hz: Some(240) }), "233 fps · 3.9 ms max · 240 Hz");
        assert_eq!(format(&Reading { fps: 0, max_ms: 0.0, hz: Some(240) }), "idle · 0 redraws · 240 Hz");
        assert_eq!(format(&Reading { fps: 60, max_ms: 1.0, hz: None }), "60 fps · 1.0 ms max");
    }
}
