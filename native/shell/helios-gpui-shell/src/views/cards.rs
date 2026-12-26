//! The bodies of the larger desktop widgets: Projects, Night and System. Each is its own entity with its own refresh
//! cadence; [`super::desktop::DesktopCanvas`] places them on the widget grid and they fill whatever slot they get.

use std::time::Duration;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, ElementId, Entity, ExternalPaths, FontWeight, InteractiveElement, IntoElement, ParentElement,
    PathPromptOptions, Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div,
    px,
};

use super::widgets::{icon_button, tooltip};
use super::{now_minute, until_next_minute};
use crate::clock::{self, Minute, SleepWindow};
use crate::state::{CodingApp, Project};
use crate::store::{Store, StoreEvent};
use crate::theme::{
    Hue, ThemeGlobal, card, card_header, chip, chip_hover, glyph, hsla, icon, mono, readout, tabular, theme,
};
use crate::widget_grid::{Footprint, WidgetKind};
use crate::win32;

/// These two cards sit directly on the wallpaper. Keep the theme tint, with enough coverage for bright photos.
fn context_card(t: &helios_theme::Theme) -> gpui::Div {
    crate::theme::widget_surface(t).size_full().overflow_hidden().hover(crate::theme::widget_hover(t))
}

// Projects -------------------------------------------------------------------------------------------------------

pub struct ProjectsCard {
    store: Entity<Store>,
    dropping: bool,
    _subscriptions: Vec<Subscription>,
}

impl ProjectsCard {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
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
                store.update(cx, |store, cx| store.edit_project(&folder, true, cx));
            }
        })
        .detach();
    }

    fn drop_paths(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.dropping = false;
        for path in paths.paths().iter().filter(|p| p.is_dir()) {
            let folder = path.display().to_string();
            self.store.update(cx, |store, cx| store.edit_project(&folder, true, cx));
        }
        cx.notify();
    }
}

pub(super) fn open_terminal(folder: &std::path::Path) -> std::io::Result<()> {
    let quoted = format!("-d \"{}\"", folder.display());
    win32::shell_open("wt.exe", None, Some(&quoted), None)
        .or_else(|_| win32::shell_open("cmd.exe", None, None, Some(folder)))
}

fn find_terminal_command_in(command: &str, path_env: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    for entry in std::env::split_paths(path_env) {
        let trimmed = entry.to_string_lossy();
        let trimmed = trimmed.trim().trim_matches('"');
        if trimmed.is_empty() || trimmed.starts_with(r"\\") {
            continue;
        }
        let dir = std::path::Path::new(trimmed);
        if !dir.is_absolute() {
            continue;
        }
        for ext in [".exe", ".cmd"] {
            let candidate = dir.join(format!("{command}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub(super) fn open_project_coding_app(app: &CodingApp, folder: &std::path::Path) -> std::io::Result<()> {
    if let Some(tool) = app.target.strip_prefix("terminal:") {
        // Mirror ProductivityApps.TerminalTools. Never pass arbitrary snapshot text to PowerShell.
        let command = match tool {
            "codex" => "codex",
            "claude" => "claude",
            "opencode" => "opencode",
            "gemini" => "gemini",
            "aider" => "aider",
            _ => return Err(std::io::Error::other("Unknown terminal tool")),
        };
        let path_env = std::env::var_os("PATH").unwrap_or_default();
        let executable = find_terminal_command_in(command, &path_env).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{command} is no longer on PATH. Refresh the library after reinstalling it."),
            )
        })?;
        let escaped = executable.to_string_lossy().replace('\'', "''");
        let arguments = format!("-NoLogo -NoProfile -NoExit -Command \"& '{escaped}'\"");
        let mut system = [0; 260];
        // SAFETY: system is writable for the duration of the call.
        let len = unsafe { windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut system)) } as usize;
        if len == 0 || len >= system.len() {
            return Err(std::io::Error::other("Could not find Windows PowerShell"));
        }
        let powershell = format!(r"{}\WindowsPowerShell\v1.0\powershell.exe", String::from_utf16_lossy(&system[..len]));
        win32::shell_open(&powershell, None, Some(&arguments), Some(folder))
    } else if !app.accepts_folder {
        win32::shell_open(&app.target, None, None, None)
    } else if std::path::Path::new(&app.target).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("lnk")) {
        // Let the shell resolve the shortcut and keep its launch settings. Quote the folder argument
        // and double trailing backslashes so a drive root's backslash cannot escape the closing quote.
        let path = folder.to_string_lossy();
        let trailing = path.len() - path.trim_end_matches('\\').len();
        let arguments = format!("\"{path}{}\"", "\\".repeat(trailing));
        win32::shell_open(&app.target, None, Some(&arguments), Some(folder))
    } else {
        std::process::Command::new(&app.target).arg(folder).current_dir(folder).spawn().map(|_| ())
    }
}

fn project_row(
    t: &helios_theme::Theme,
    index: usize,
    project: &Project,
    store: &Entity<Store>,
    cx: &App,
) -> impl IntoElement {
    let coding = store.read(cx).coding_app.clone();
    let (explorer, terminal, ide, unpin) =
        (project.path.clone(), project.path.clone(), project.path.clone(), project.path.clone());
    let unpin_store = store.clone();
    let coding_store = store.clone();
    let explorer_store = store.clone();
    let terminal_store = store.clone();
    let ide_label =
        coding.as_ref().map_or_else(|| "Choose a coding app in Launcher".into(), |app| format!("Open {}", app.name));
    div()
        .id(ElementId::NamedInteger("project".into(), index as u64))
        .role(Role::ListItem)
        .aria_label(project.name.clone())
        .aria_description(match &project.branch {
            Some(branch) => format!("{}, branch {branch}", project.short_path),
            None => project.short_path.clone(),
        })
        .tooltip(tooltip(format!("{} · {}", project.name, project.short_path)))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(t.metrics.control_radius))
        .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.05)))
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
                        .text_size(px(t.type_scale.body))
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
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(icon(glyph::BRANCH, 10., hsla(t.color.accent_bright)))
                                .child(
                                    mono(t)
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(t.type_scale.label))
                                        .text_color(hsla(t.color.accent_bright))
                                        .child(branch.clone()),
                                )
                        }))
                        .child(
                            mono(t)
                                .min_w_0()
                                .truncate()
                                .text_size(px(t.type_scale.label))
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
                    move |_, cx| {
                        if let Err(error) = win32::shell_open(&explorer, None, None, None) {
                            explorer_store.update(cx, |store, cx| {
                                store.notice = Some(format!("Could not open explorer: {error}"));
                                cx.emit(StoreEvent::Hub);
                            });
                        }
                    },
                ))
                .child(icon_button(
                    t,
                    ElementId::NamedInteger("terminal".into(), index as u64),
                    glyph::TERMINAL,
                    "Terminal here",
                    move |_, cx| {
                        if let Err(error) = open_terminal(&terminal) {
                            terminal_store.update(cx, |store, cx| {
                                store.notice = Some(format!("Could not open terminal: {error}"));
                                cx.emit(StoreEvent::Hub);
                            });
                        }
                    },
                ))
                .child(icon_button(
                    t,
                    ElementId::NamedInteger("ide".into(), index as u64),
                    glyph::CODE,
                    ide_label,
                    move |_, cx| {
                        let result = if let Some(app) = &coding {
                            open_project_coding_app(app, &ide)
                        } else {
                            win32::open_hub_settings(Some("apps"))
                        };
                        if let Err(error) = result {
                            coding_store.update(cx, |store, cx| {
                                store.notice = Some(format!("Could not open the coding app: {error}"));
                                cx.emit(StoreEvent::Hub);
                            });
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
                        unpin_store.update(cx, |store, cx| store.edit_project(&folder, false, cx));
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
            .role(Role::Button)
            .aria_label("Pin folder")
            .tab_index(0)
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .cursor_pointer()
            .hover(chip_hover(&t))
            .tooltip(tooltip("Pin a folder (or drop one on this card)"))
            .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
            .child(icon(glyph::ADD, 13., hsla(t.color.accent_bright)))
            .when(t.type_scale.label <= 18., |button| button.child("Pin folder"));
        let dropping = self.dropping;
        let body = if projects.is_empty() {
            div()
                .id("project-dropzone")
                .flex()
                .items_center()
                .flex_1()
                .min_h_0()
                .justify_center()
                .rounded(px(t.metrics.control_radius))
                .when(dropping, |this| this.bg(hsla(t.color.accent).opacity(0.10)))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.05)))
                .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
                .text_size(px(t.type_scale.body))
                .text_center()
                .text_color(hsla(t.color.text_body))
                .child("Drop a folder here")
                .into_any_element()
        } else {
            div()
                .id("project-list")
                .role(Role::List)
                .aria_label("Projects")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.))
                .mx(px(-10.))
                .children(projects.iter().enumerate().map(|(i, p)| project_row(&t, i, p, &self.store, cx)))
                .into_any_element()
        };
        let drop_accent = hsla(t.color.accent_bright);
        context_card(&t)
            .id("projects-card")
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
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let wake = clock::parse_hhmm(&store.read(cx).state.wake).unwrap_or(7 * 60);
        let store_for_events = store.clone();
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(until_next_minute()).await;
                let updated = this.update(cx, |this, cx| {
                    let now = now_minute();
                    if now != this.now {
                        this.now = now;
                        let s = this.store.read(cx);
                        if !s.widgets_collapsed
                            && s.desktop_widgets(cx).get(WidgetKind::Night).is_some_and(|w| !w.hidden)
                        {
                            cx.notify();
                        }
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
            _subscriptions: vec![
                cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
                cx.subscribe(&store_for_events, |_, _, event, cx| {
                    if *event == StoreEvent::Widgets {
                        cx.notify();
                    }
                }),
            ],
        }
    }
}

impl Render for SleepCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let night = self.night;
        let tonight = night.is_night(self.now);
        let large = self.store.read(cx).widgets().get(WidgetKind::Night).is_some_and(|w| w.size == Footprint::Large);
        let progress = if tonight { night.progress(self.now) } else { 0. };
        let sleep = hsla(t.color.sleep);
        let display_store = self.store.clone();
        // A flat track: the night's hue up to now. The accent is kept for state, so the thumb is plain text color.
        let track = div()
            .relative()
            .h(px(4.))
            .w_full()
            .rounded_full()
            .bg(gpui::white().opacity(0.08))
            .child(div().absolute().left_0().top_0().h_full().w(gpui::relative(progress)).rounded_full().bg(sleep))
            .when(tonight, |this| {
                this.child(
                    div()
                        .absolute()
                        .top(px(-3.))
                        .left(gpui::relative(progress))
                        .child(div().ml(px(-5.)).size(px(10.)).rounded_full().bg(hsla(t.color.text_primary))),
                )
            });
        let button = |id: &'static str, glyph: &'static str, label: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .flex_1()
                .h(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded(px(t.metrics.control_radius))
                .bg(gpui::white().opacity(0.04))
                .border_1()
                .border_color(hsla(t.color.hairline))
                .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                .text_size(px(t.type_scale.label))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .cursor_pointer()
                .hover(chip_hover(&t))
                .child(icon(glyph, 12., hsla(t.color.text_body)))
                .child(label)
        };
        let headline = if tonight { night.headline(self.now) } else { "Bedtime" };
        let detail = if tonight {
            format!("{} of sleep left", clock::format_duration(night.remaining(self.now)))
        } else {
            format!("{} – {}", clock::format_hhmm(night.bedtime), clock::format_hhmm(night.wake))
        };
        card(&t, Hue::Sleep)
            .child(card_header(
                &t,
                glyph::MOON,
                if tonight { "Good night" } else { "Night" },
                Hue::Sleep,
                readout(&t, "Wake", clock::format_hhmm(night.wake), Hue::Sleep),
            ))
            .child(
                div()
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.type_scale.headline))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .child(headline),
                    )
                    .child(
                        mono(&t)
                            .flex_none()
                            .text_size(px(t.type_scale.label))
                            .text_color(hsla(t.color.text_secondary))
                            .child(detail),
                    ),
            )
            .when(large, |this| {
                this.child(
                    div()
                        .text_size(px(t.type_scale.body))
                        .line_height(px(19.))
                        .text_color(hsla(t.color.text_body))
                        .child(if tonight {
                            "Turn the display off and the desktop waits for you, or lock it on your way out."
                        } else {
                            "This widget counts down the sleep you have left once bedtime comes."
                        }),
                )
            })
            .child(div().flex().flex_col().gap(px(4.)).child(track).when(large, |this| {
                this.child(
                    div()
                        .flex()
                        .justify_between()
                        .font_features(tabular())
                        .text_size(px(11.))
                        .text_color(hsla(t.color.text_secondary))
                        .child(clock::format_hhmm(night.bedtime))
                        .child(clock::format_hhmm(night.wake)),
                )
            }))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(button("display-off", glyph::DISPLAY, "Display off").on_click(move |_, _, cx| {
                        if let Some(hwnd) = display_store.read(cx).hwnd {
                            win32::display_off(hwnd);
                        }
                    }))
                    .child(button("lock", glyph::LOCK, "Lock").on_click(|_, _, _| {
                        let _ = win32::lock();
                    })),
            )
    }
}

// System vitals --------------------------------------------------------------------------------------------------

const HISTORY: usize = 30;

#[derive(Default)]
struct UsageHistory(std::collections::VecDeque<[f32; 2]>);

impl UsageHistory {
    fn push(&mut self, cpu: f32, memory: f32) {
        if self.0.len() == HISTORY {
            self.0.pop_front();
        }
        self.0.push_back([cpu.clamp(0., 1.), memory.clamp(0., 1.)]);
    }

    fn chart(&self, t: &helios_theme::Theme, index: usize, label: &'static str, detail: String) -> gpui::Div {
        let color = if index == 0 { hsla(t.color.accent_bright) } else { Hue::Signal.color(t) };
        let empty = HISTORY - self.0.len();
        div()
            .flex()
            .flex_col()
            .gap(px(3.))
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(t.type_scale.label))
                    .child(label)
                    .child(mono(t).text_color(hsla(t.color.text_body)).child(detail)),
            )
            .child(div().flex().items_end().gap(px(3.)).flex_1().min_h_0().children((0..HISTORY).map(|i| {
                let bar = div().flex_1().rounded(px(2.)).min_h(px(2.));
                if i < empty {
                    bar.h(px(2.)).bg(hsla(t.color.hairline))
                } else {
                    let value = self.0[i - empty][index];
                    let tint = if value >= 0.8 { hsla(t.color.warn) } else { color };
                    bar.h(gpui::relative(value)).bg(tint.opacity(0.35 + 0.65 * (i + 1) as f32 / HISTORY as f32))
                }
            })))
    }
}

/// Skip the first counter reading after startup, a hidden interval, or an error: it only establishes the baseline.
/// Outer `None` means no display/history update. Clear the displayed reading once on occlusion or failure.
fn sample_visible<S: Default, T>(
    sampler: &mut Option<S>,
    visible: bool,
    read: impl FnOnce(&mut S) -> Option<T>,
) -> Option<Option<T>> {
    if !visible {
        return sampler.take().map(|_| None);
    }
    let priming = sampler.is_none();
    let sample = read(sampler.get_or_insert_default());
    if sample.is_none() {
        *sampler = None;
        return Some(None);
    }
    if priming { None } else { Some(sample) }
}

pub struct VitalsCard {
    history: UsageHistory,
    show_history: bool,
    sample: Option<win32::VitalsSample>,
    _sampler: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl VitalsCard {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            history: UsageHistory::default(),
            show_history: false,
            sample: None,
            _sampler: None,
            _subscriptions: vec![cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify())],
        }
    }

    /// The canvas mounts the live body only when the arranged slot actually exists.
    pub(super) fn start_sampling(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._sampler.is_some() {
            return;
        }
        self._sampler = Some(cx.spawn_in(window, async move |this, cx| {
            let mut vitals = None;
            loop {
                // A mounted card still needs a cheap visibility check to resume after a covering app closes.
                // No counters are sampled while the desktop is occluded.
                let Ok(visible) = this.update_in(cx, |_, window, _| {
                    crate::win32::hwnd_of(window).is_none_or(|hwnd| !win32::desktop_occluded(hwnd))
                }) else {
                    break;
                };
                if let Some(sample) = sample_visible(&mut vitals, visible, win32::Vitals::sample) {
                    let changed = this.update(cx, |this, cx| {
                        let displayed = |sample: Option<win32::VitalsSample>| {
                            sample
                                .map(|s| (cpu_detail(s), memory_detail(s), lit_segments(s.cpu), lit_segments(s.memory)))
                        };
                        let previous = std::mem::replace(&mut this.sample, sample);
                        if let Some(s) = sample {
                            this.history.push(s.cpu, s.memory);
                        }
                        if displayed(previous) != displayed(sample) || (this.show_history && sample.is_some()) {
                            cx.notify();
                        }
                    });
                    if changed.is_err() {
                        break;
                    }
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        }));
    }

    /// Returns whether the displayed reading was invalidated, so the retained view can be refreshed.
    pub(super) fn stop_sampling(&mut self) -> bool {
        // Dropping the foreground task cancels its pending timer; a missing slot costs no polling.
        self._sampler = None;
        // The entity outlives its arranged slot. Do not display a pre-unmount sample as current on remount.
        self.sample.take().is_some()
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

/// Quantize like the sampler so sub-step changes do not redraw a meter.
fn meter(t: &helios_theme::Theme, label: &'static str, value: f32, detail: SharedString) -> impl IntoElement {
    let lit = lit_segments(value);
    let color = if lit > METER_SEGMENTS * 4 / 5 { hsla(t.color.warn) } else { hsla(t.color.text_body) };
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(px(t.type_scale.label))
                .child(div().text_color(hsla(t.color.text_body)).child(label))
                .child(mono(t).text_color(hsla(t.color.text_secondary)).child(detail)),
        )
        .child(
            div()
                .h(px(3.))
                .w_full()
                .rounded_full()
                .bg(hsla(t.color.hairline))
                .child(div().w(gpui::relative(lit as f32 / METER_SEGMENTS as f32)).h_full().rounded_full().bg(color)),
        )
}

impl Render for VitalsCard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let open_task_manager = icon_button(&t, "task-manager", glyph::MONITOR, "Task Manager", |_, _| {
            let _ = win32::shell_open("taskmgr.exe", None, None, None);
        });
        let toggle = chip(&t)
            .id("system-history")
            .role(Role::Button)
            .tab_index(0)
            .aria_label(if self.show_history { "Show current usage" } else { "Show recent usage" })
            .tooltip(tooltip("Switch between live meters and the last 30 readings"))
            .cursor_pointer()
            .hover(chip_hover(&t))
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_history = !this.show_history;
                cx.notify();
            }))
            .map(|button| {
                if t.type_scale.label > 18. {
                    button.child(icon(
                        if self.show_history { glyph::GAUGE } else { glyph::PULSE },
                        14.,
                        hsla(t.color.text_body),
                    ))
                } else {
                    button.child(if self.show_history { "Live" } else { "History" })
                }
            });
        let actions = div().flex().items_center().gap(px(6.)).child(toggle).child(open_task_manager);
        let body = match self.sample {
            Some(sample) if self.show_history => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap(px(8.))
                .child(self.history.chart(&t, 0, "Processor", cpu_detail(sample)))
                .child(self.history.chart(&t, 1, "Memory", memory_detail(sample)))
                .into_any_element(),
            Some(sample) => div()
                .flex()
                .flex_col()
                .flex_1()
                .justify_center()
                .gap(px(8.))
                .child(meter(&t, "CPU", sample.cpu, cpu_detail(sample).into()))
                .child(meter(&t, "Memory", sample.memory, memory_detail(sample).into()))
                .into_any_element(),
            None => div()
                .text_size(px(t.type_scale.label))
                .text_color(hsla(t.color.text_secondary))
                .child("Reading counters…")
                .into_any_element(),
        };
        context_card(&t).child(card_header(&t, glyph::PULSE, "System", Hue::Signal, actions)).child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::find_terminal_command_in;

    #[test]
    fn history_keeps_only_recent_samples_and_bounds_the_bars() {
        let mut history = super::UsageHistory::default();
        for i in 0..=super::HISTORY {
            history.push(i as f32 / 10., -0.5);
        }
        assert_eq!(history.0.len(), super::HISTORY);
        assert_eq!(history.0.front(), Some(&[0.1, 0.]));
        assert_eq!(history.0.back(), Some(&[1., 0.]));
    }

    #[test]
    fn terminal_command_lookup_skips_ps1_and_prefers_exe_or_cmd() {
        let dir = std::env::temp_dir().join(format!("helios-cards-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("codex.ps1"), "exit 1").unwrap();
        let cmd = dir.join("codex.cmd");
        std::fs::write(&cmd, "@echo off").unwrap();

        let found = find_terminal_command_in("codex", dir.as_os_str());
        assert_eq!(found.as_deref(), Some(cmd.as_path()));

        let exe = dir.join("codex.exe");
        std::fs::write(&exe, "").unwrap();
        let found = find_terminal_command_in("codex", dir.as_os_str());
        assert_eq!(found.as_deref(), Some(exe.as_path()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopped_vitals_card_invalidates_current_reading_but_keeps_history() {
        let sample = super::win32::VitalsSample { cpu: 0.4, memory: 0.6, memory_used_gb: 6., memory_total_gb: 10. };
        let mut card = super::VitalsCard {
            history: super::UsageHistory::default(),
            show_history: false,
            sample: Some(sample),
            _sampler: None,
            _subscriptions: Vec::new(),
        };
        card.history.push(sample.cpu, sample.memory);
        assert!(card.stop_sampling());
        assert!(!card.stop_sampling());
        // The retained entity renders "Reading counters…" on remount until a fresh reading.
        assert_eq!(card.sample, None);
        assert_eq!(card.history.0.back(), Some(&[0.4, 0.6]));
    }

    #[test]
    fn vitals_priming_never_inserts_false_zero_or_bridges_hidden_time() {
        let mut sampler = None::<u8>;
        let read = |reads: &mut u8| {
            let previous = *reads;
            *reads += 1;
            Some(previous)
        };
        // A fresh counter's first result is zero because no interval elapsed yet.
        assert_eq!(super::sample_visible(&mut sampler, true, read), None);
        assert_eq!(super::sample_visible(&mut sampler, true, read), Some(Some(1)));
        // Clear the retained reading on the first hidden tick, then stay idle until visible.
        assert_eq!(
            super::sample_visible(&mut sampler, false, |_| -> Option<u8> { panic!("hidden counter read") }),
            Some(None)
        );
        assert_eq!(
            super::sample_visible(&mut sampler, false, |_| -> Option<u8> { panic!("hidden counter read") }),
            None
        );
        assert_eq!(sampler, None);
        assert_eq!(super::sample_visible(&mut sampler, true, read), None);
        assert_eq!(super::sample_visible(&mut sampler, true, read), Some(Some(1)));
        // A failed read clears the interval baseline, too.
        assert_eq!(super::sample_visible(&mut sampler, true, |_| None::<u8>), Some(None));
        assert_eq!(sampler, None);
        assert_eq!(super::sample_visible(&mut sampler, true, read), None);
        assert_eq!(super::sample_visible(&mut sampler, true, read), Some(Some(1)));
    }
}
