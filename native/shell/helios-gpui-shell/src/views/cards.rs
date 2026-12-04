//! The widget rail: a bounded scroll column of cards that ends above the dock (HomeView reserves the dock's
//! height, margin and clearance), with a fade at the bottom edge when more cards wait below. Each card is its own
//! entity with its own refresh cadence.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext, Context, ElementId, Entity, ExternalPaths, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, PathPromptOptions, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, Window, div, linear_color_stop, linear_gradient, point, px,
};

use super::widgets::{icon_button, tooltip};
use super::{now_minute, until_next_minute};
use crate::clock::{self, Minute, SleepWindow};
use crate::state::Project;
use crate::store::{Store, StoreEvent};
use crate::theme::{
    Hue, ThemeGlobal, card, card_header, chip, chip_hover, glyph, hsla, icon, mono, readout, tabular, theme,
};
use crate::win32;

pub struct Rail {
    store: Entity<Store>,
    scroll: ScrollHandle,
    projects: Entity<ProjectsCard>,
    sleep: Entity<SleepCard>,
    vitals: Entity<VitalsCard>,
    night: bool,
    _subscriptions: Vec<Subscription>,
}

impl Rail {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let scroll = ScrollHandle::new();
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, _, event, cx| {
                if *event == StoreEvent::ResetView {
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
            }),
        ];
        let sleep = cx.new(|cx| SleepCard::new(store.clone(), cx));
        // The rail's own layout changes only when the night card appears or goes, not on its minute ticks.
        let night = sleep.read(cx).is_night();
        let subscriptions = subscriptions
            .into_iter()
            .chain([cx.observe(&sleep, |this: &mut Self, sleep, cx| {
                let night = sleep.read(cx).is_night();
                if night != this.night {
                    this.night = night;
                    cx.notify();
                }
            })])
            .collect();
        Self {
            projects: cx.new(|cx| ProjectsCard::new(store.clone(), cx)),
            vitals: cx.new(|cx| VitalsCard::new(window, cx)),
            sleep,
            store,
            scroll,
            night,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for Rail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let max = self.scroll.max_offset().y;
        let more_below = max > px(1.) && -self.scroll.offset().y < max - px(1.);
        let night = self.night;
        let _ = &self.store;
        div()
            .size_full()
            .relative()
            .child(
                div()
                    .id("rail")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                    .flex()
                    .flex_col()
                    .gap(px(t.metrics.card_gap))
                    // Room for the fade, so the last card can scroll fully clear of it.
                    .pb(px(24.))
                    .child(self.projects.clone())
                    .when(night, |this| this.child(self.sleep.clone()))
                    .child(self.vitals.clone()),
            )
            .when(more_below, |this| {
                this.child(
                    div().absolute().left_0().right_0().bottom_0().h(px(44.)).rounded_b(px(t.metrics.card_radius)).bg(
                        linear_gradient(
                            180.,
                            linear_color_stop(gpui::transparent_black(), 0.),
                            linear_color_stop(hsla(t.color.wallpaper_bottom).opacity(0.92), 1.),
                        ),
                    ),
                )
            })
    }
}

// Projects -------------------------------------------------------------------------------------------------------

pub struct ProjectsCard {
    store: Entity<Store>,
    dropping: bool,
    _subscriptions: Vec<Subscription>,
}

impl ProjectsCard {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |_, _, event, cx| {
                if matches!(event, StoreEvent::Projects | StoreEvent::Apps) {
                    cx.notify();
                }
            }),
        ];
        Self { store, dropping: false, _subscriptions: subscriptions }
    }

    fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Pin folder".into()),
        });
        let store = self.store.clone();
        cx.spawn(async move |_, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(folder) = paths.first()
            {
                let folder = folder.display().to_string();
                store.update(cx, |store, cx| store.pin_folder(&folder, cx));
            }
        })
        .detach();
    }

    fn drop_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.dropping = false;
        for path in paths.paths().iter().filter(|p| p.is_dir()) {
            let folder = path.display().to_string();
            self.store.update(cx, |store, cx| store.pin_folder(&folder, cx));
        }
        cx.notify();
    }
}

fn open_terminal(folder: &std::path::Path) {
    let quoted = format!("-d \"{}\"", folder.display());
    if win32::shell_open("wt.exe", None, Some(&quoted), None).is_err() {
        let _ = win32::shell_open("cmd.exe", None, None, Some(folder));
    }
}

fn project_row(
    t: &helios_theme::Theme,
    index: usize,
    project: &Project,
    store: &Entity<Store>,
    cx: &App,
) -> impl IntoElement {
    let coding = store.read(cx).coding_app().cloned();
    let (explorer, terminal, ide, unpin) =
        (project.path.clone(), project.path.clone(), project.path.clone(), project.path.clone());
    let unpin_store = store.clone();
    let ide_label: &'static str = match coding.as_ref().map(|a| a.name.as_str()) {
        Some("T3 Code") => "Open in T3 Code",
        Some("Cursor") => "Open in Cursor",
        Some("Visual Studio Code") => "Open in VS Code",
        Some(_) => "Open in your coding app",
        None => "No coding app found",
    };
    div()
        .id(ElementId::NamedInteger("project".into(), index as u64))
        .group("project")
        .flex()
        .items_center()
        .gap(px(12.))
        .p(px(10.))
        .rounded(px(14.))
        .hover(|s| s.bg(gpui::white().opacity(0.05)))
        .child(
            div()
                .size(px(34.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(10.))
                .bg(hsla(t.color.accent).opacity(0.16))
                .child(icon(glyph::FOLDER, 15., hsla(t.color.accent_bright))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(hsla(t.color.text_primary))
                        .child(project.name.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .children(project.branch.as_ref().map(|branch| {
                            div()
                                .flex_shrink_0()
                                .max_w(px(150.))
                                .h(px(18.))
                                .px(px(7.))
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .rounded_full()
                                .bg(hsla(t.color.accent).opacity(0.16))
                                .border_1()
                                .border_color(hsla(t.color.accent_bright).opacity(0.18))
                                .child(icon(glyph::BRANCH, 10., hsla(t.color.accent_bright)))
                                .child(
                                    mono(t)
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(10.5))
                                        .text_color(hsla(t.color.accent_bright))
                                        .child(branch.clone()),
                                )
                        }))
                        .child(
                            mono(t)
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(hsla(t.color.text_secondary))
                                .child(project.short_path.clone()),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .child(icon_button(
                    t,
                    ElementId::NamedInteger("explorer".into(), index as u64),
                    glyph::EXPLORER,
                    "Open in File Explorer",
                    move |_, _| {
                        let _ = win32::shell_open(&explorer.display().to_string(), None, None, None);
                    },
                ))
                .child(icon_button(
                    t,
                    ElementId::NamedInteger("terminal".into(), index as u64),
                    glyph::TERMINAL,
                    "Terminal here",
                    move |_, _| {
                        open_terminal(&terminal);
                    },
                ))
                .child(icon_button(
                    t,
                    ElementId::NamedInteger("ide".into(), index as u64),
                    glyph::CODE,
                    ide_label,
                    move |_, _| {
                        if let Some(target) = coding.as_ref().and_then(|a| a.target.clone()) {
                            let _ = win32::shell_open(&target, None, Some(&format!("\"{}\"", ide.display())), None);
                        }
                    },
                ))
                .child(icon_button(
                    t,
                    ElementId::NamedInteger("unpin".into(), index as u64),
                    glyph::CLOSE,
                    "Unpin",
                    move |_, cx| {
                        let folder = unpin.display().to_string();
                        unpin_store.update(cx, |store, cx| store.unpin_folder(&folder, cx));
                    },
                )),
        )
}

impl Render for ProjectsCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let projects = self.store.read(cx).projects.clone();
        let pin = chip(&t)
            .id("pin-folder")
            .cursor_pointer()
            .hover(chip_hover(&t))
            .tooltip(tooltip("Pin a folder (or drop one on this card)"))
            .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
            .child(icon(glyph::ADD, 13., hsla(t.color.accent_bright)))
            .child("Pin folder");
        let dropping = self.dropping;
        let body = if projects.is_empty() {
            div()
                .id("project-dropzone")
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .py(px(22.))
                .px(px(18.))
                .rounded(px(14.))
                .border_1()
                .border_dashed()
                .border_color(if dropping { hsla(t.color.accent_bright) } else { gpui::white().opacity(0.14) })
                .when(dropping, |this| this.bg(hsla(t.color.accent).opacity(0.10)))
                .cursor_pointer()
                .hover(|s| s.border_color(hsla(t.color.accent_bright).opacity(0.7)).bg(gpui::white().opacity(0.03)))
                .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
                .child(icon(glyph::FOLDER, 20., hsla(t.color.accent_bright)))
                .child(
                    div()
                        .text_center()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(hsla(t.color.text_body))
                        .child("Pin a workspace folder for one-click access to Explorer, Terminal or your coding app."),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .mx(px(-10.))
                .children(projects.iter().enumerate().map(|(i, p)| project_row(&t, i, p, &self.store, cx)))
                .into_any_element()
        };
        let drop_accent = hsla(t.color.accent_bright);
        let rim = hsla(t.color.accent_bright).opacity(0.30);
        card(&t, Hue::Accent)
            .id("projects-card")
            .hover(move |s| s.border_color(rim))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(drop_accent))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.drop_paths(paths, cx)))
            .child(card_header(&t, glyph::FOLDER, "Projects", Hue::Accent, pin))
            .child(body)
    }
}

// Good night -----------------------------------------------------------------------------------------------------

pub struct SleepCard {
    store: Entity<Store>,
    now: Minute,
    night: SleepWindow,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl SleepCard {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let wake = clock::parse_hhmm(&store.read(cx).state.wake).unwrap_or(7 * 60);
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(until_next_minute()).await;
                let updated = this.update(cx, |this, cx| {
                    let now = now_minute();
                    if now != this.now {
                        this.now = now;
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        Self {
            store,
            now: now_minute(),
            night: SleepWindow { wake, ..SleepWindow::default() },
            _tick: tick,
            _subscriptions: vec![cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify())],
        }
    }

    pub fn is_night(&self) -> bool {
        self.night.is_night(self.now)
    }
}

impl Render for SleepCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let night = self.night;
        let progress = night.progress(self.now);
        let remaining = clock::format_duration(night.remaining(self.now));
        let sleep = hsla(t.color.sleep);
        let accent = hsla(t.color.accent_bright);
        let display_store = self.store.clone();
        let track = div()
            .relative()
            .h(px(6.))
            .w_full()
            .rounded_full()
            .bg(gpui::white().opacity(0.08))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .h_full()
                    .w(gpui::relative(progress))
                    .rounded_full()
                    .bg(linear_gradient(90., linear_color_stop(sleep, 0.), linear_color_stop(accent, 1.))),
            )
            .child(
                // The thumb: centered on the progress point, with a soft halo.
                div().absolute().top(px(-5.)).left(gpui::relative(progress)).child(
                    div()
                        .ml(px(-8.))
                        .size(px(16.))
                        .rounded_full()
                        .bg(hsla(t.color.text_primary))
                        .border_2()
                        .border_color(accent)
                        .shadow(vec![gpui::BoxShadow {
                            color: accent.opacity(0.55),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(10.),
                            spread_radius: px(2.),
                            inset: false,
                        }]),
                ),
            );
        let primary = div()
            .id("display-off")
            .flex_1()
            .h(px(40.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded_full()
            // Night indigo into the accent: the one solid button on the rail, in the card's own hue.
            .bg(linear_gradient(
                90.,
                linear_color_stop(hsla(t.color.sleep), 0.),
                linear_color_stop(hsla(t.color.button_to), 1.),
            ))
            .shadow(vec![gpui::BoxShadow {
                color: gpui::white().opacity(0.22),
                offset: point(px(0.), px(1.)),
                blur_radius: px(0.),
                spread_radius: px(0.),
                inset: true,
            }])
            .text_size(px(13.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(gpui::white())
            .cursor_pointer()
            .hover(|s| s.opacity(0.92))
            .on_click(move |_, _, cx| {
                if let Some(hwnd) = display_store.read(cx).hwnd {
                    win32::display_off(hwnd);
                }
            })
            .child(icon(glyph::DISPLAY, 13., gpui::white()))
            .child("Display off");
        let secondary = div()
            .id("lock")
            .flex_1()
            .h(px(40.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded_full()
            .bg(gpui::white().opacity(0.04))
            .border_1()
            .border_color(gpui::white().opacity(0.12))
            .text_size(px(13.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.color.text_primary))
            .cursor_pointer()
            .hover(chip_hover(&t))
            .on_click(|_, _, _| {
                let _ = win32::lock();
            })
            .child(icon(glyph::LOCK, 13., hsla(t.color.text_primary)))
            .child("Lock");
        card(&t, Hue::Sleep)
            .child(card_header(
                &t,
                glyph::MOON,
                "Good night",
                Hue::Sleep,
                readout(&t, "Wake", clock::format_hhmm(night.wake), Hue::Sleep),
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(t.type_scale.headline))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .child(night.headline(self.now)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .text_size(px(t.type_scale.body))
                            .text_color(hsla(t.color.text_body))
                            .child("Sleep now and you still get\u{00A0}")
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(t.color.text_primary))
                                    .child(remaining),
                            )
                            .child("."),
                    ),
            )
            .child(
                div().flex().flex_col().gap(px(8.)).pt(px(6.)).child(track).child(
                    div()
                        .flex()
                        .justify_between()
                        .font_features(tabular())
                        .text_size(px(11.5))
                        .text_color(hsla(t.color.text_secondary))
                        .child(clock::format_hhmm(night.bedtime))
                        .child(clock::format_hhmm(night.wake)),
                ),
            )
            .child(div().flex().gap(px(10.)).pt(px(4.)).child(primary).child(secondary))
    }
}

// System vitals --------------------------------------------------------------------------------------------------

pub struct VitalsCard {
    sample: Option<win32::VitalsSample>,
    _sampler: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl VitalsCard {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sampler = cx.spawn_in(window, async move |this, cx| {
            let mut vitals = win32::Vitals::default();
            loop {
                // Read whenever the desktop can be seen, even under ordinary windows (it is the desktop, so it is
                // rarely the active window). Under a maximized or full-screen app or game it costs nothing.
                let visible = this
                    .update_in(cx, |_, window, _| {
                        crate::win32::hwnd_of(window).is_none_or(|hwnd| !win32::desktop_occluded(hwnd))
                    })
                    .unwrap_or(false);
                if visible {
                    let sample = vitals.sample();
                    let changed = this.update(cx, |this, cx| {
                        let displayed = |sample: Option<win32::VitalsSample>| {
                            sample
                                .map(|s| (cpu_detail(s), memory_detail(s), lit_segments(s.cpu), lit_segments(s.memory)))
                        };
                        let previous = std::mem::replace(&mut this.sample, sample);
                        if displayed(previous) != displayed(sample) {
                            cx.notify();
                        }
                    });
                    if changed.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        });
        Self {
            sample: None,
            _sampler: sampler,
            _subscriptions: vec![cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify())],
        }
    }
}

const METER_SEGMENTS: usize = 24;

fn lit_segments(value: f32) -> usize {
    (value.clamp(0.0, 1.0) * METER_SEGMENTS as f32).round() as usize
}

fn cpu_detail(sample: win32::VitalsSample) -> String {
    format!("{:>3.0} %", sample.cpu * 100.0)
}

fn memory_detail(sample: win32::VitalsSample) -> String {
    format!("{:.1} / {:.0} GiB", sample.memory_used_gb, sample.memory_total_gb)
}

/// Lit segments on a dark track, like a hardware gauge. The top fifth lights amber.
fn meter(t: &helios_theme::Theme, label: &'static str, value: f32, detail: SharedString) -> impl IntoElement {
    const HOT: usize = METER_SEGMENTS * 4 / 5;
    let lit = lit_segments(value);
    let (signal, warn, off) = (Hue::Signal.color(t), hsla(t.color.warn), gpui::white().opacity(0.07));
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(px(12.5))
                .child(div().text_color(hsla(t.color.text_body)).child(label))
                .child(mono(t).text_color(hsla(t.color.text_secondary)).child(detail)),
        )
        .child(div().flex().gap(px(3.)).h(px(8.)).w_full().children((0..METER_SEGMENTS).map(move |i| {
            let color = match (i < lit, i >= HOT) {
                (false, _) => off,
                (true, false) => signal.opacity(0.55 + 0.45 * i as f32 / HOT as f32),
                (true, true) => warn,
            };
            div().flex_1().h_full().rounded(px(2.)).bg(color)
        })))
}

impl Render for VitalsCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let open_task_manager = div()
            .id("task-manager")
            .child(chip(&t).cursor_pointer().hover(chip_hover(&t)).child("Task Manager").child(icon(
                glyph::CHEVRON,
                12.,
                hsla(t.color.text_secondary),
            )))
            .on_mouse_down(MouseButton::Left, |_, _, _| {
                let _ = win32::shell_open("taskmgr.exe", None, None, None);
            });
        let body = match self.sample {
            Some(sample) => div()
                .flex()
                .flex_col()
                .gap(px(14.))
                .child(meter(&t, "Processor", sample.cpu, cpu_detail(sample).into()))
                .child(meter(&t, "Memory", sample.memory, memory_detail(sample).into()))
                .into_any_element(),
            None => div()
                .text_size(px(12.5))
                .text_color(hsla(t.color.text_secondary))
                .child("Reading counters…")
                .into_any_element(),
        };
        card(&t, Hue::Signal).child(card_header(&t, glyph::PULSE, "System", Hue::Signal, open_task_manager)).child(body)
    }
}
