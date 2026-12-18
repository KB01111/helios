//! The spatial mode of Quick Access shares its focus, ranking, activation and cancellation paths.
use super::*;
use crate::views::dock_preview::LiveThumbnail;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Grid {
    pub(super) images: HashMap<(isize, u32), LiveThumbnail>,
    opened: Option<std::time::Instant>,
    pub(super) held: Option<TaskWindow>,
    pub(super) list: bool,
}

pub(super) fn agent_query(query: &str) -> Option<&str> {
    let rest = query.strip_prefix("/agent")?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

fn dimensions(n: usize, w: f32, h: f32) -> (usize, f32, f32) {
    let n = n.max(1);
    let cols = ((n as f32 * w / h / 1.6).sqrt().ceil() as usize).clamp(1, n);
    (cols, w / cols as f32, h / n.div_ceil(cols) as f32)
}

impl Palette {
    pub(super) fn grid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let store = self.store.read(cx);
        let can_move = store.takeover_phase == crate::takeover::Phase::Active;
        let current = store.state.workspace.clone();
        let mut spaces = vec![(None, "Desktop".to_string())];
        spaces.extend(store.workspaces.iter().map(|s| (Some(s.id.clone()), s.name.clone())));
        let mut strip = div().id("workspace-strip").flex().gap_2().overflow_x_scroll().w_full().px_4();
        for (i, (id, name)) in spaces.into_iter().enumerate() {
            let active = id == current;
            let accent = hsla(t.color.accent);
            strip = strip.child(
                div()
                    .id(("space", i))
                    .flex_none()
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(if active { accent.opacity(0.35).into() } else { crate::theme::elevated_fill(&t) })
                    .hover(move |d| d.bg(accent.opacity(0.5)))
                    .child(name)
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            let held = this.overview.held.take();
                            this.store.update(cx, |s, cx| {
                                if let Some(source) = held {
                                    s.overview_drop(&source, None, id.clone());
                                } else {
                                    s.set_workspace(id.clone(), cx);
                                    s.set_palette(false, cx);
                                }
                            });
                            cx.notify();
                        }),
                    ),
            );
        }
        let opened = self.overview.opened.get_or_insert_with(std::time::Instant::now);
        let progress = (opened.elapsed().as_secs_f32() / 0.18).min(1.);
        let zoom = if progress < 1. && win32::animations_enabled() {
            window.request_animation_frame();
            1. + 0.10 * (1. - progress).powi(3)
        } else {
            1.
        };
        let size = window.viewport_size();
        let w = (f32::from(size.width) - 32.).max(1.);
        let h = (f32::from(size.height) - 128.).max(1.);
        let tasks: Vec<_> = self
            .results
            .iter()
            .enumerate()
            .filter_map(|(i, r)| match &r.target.target {
                Target::Window(task) => Some((i, task.clone())),
                _ => None,
            })
            .collect();
        let (cols, cw, ch) = dimensions(tasks.len(), w, h);
        let (cw, ch) = (cw * zoom, ch * zoom);
        let mut old = std::mem::take(&mut self.overview.images);
        let mut root = div()
            .id("overview")
            .size_full()
            .relative()
            .pt_4()
            .bg(gpui::black().opacity(0.78))
            .text_color(hsla(t.color.text_primary))
            .track_focus(&self.focus)
            .key_context("QuickAccess")
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &crate::CloseOverlay, _, cx| {
                cx.stop_propagation();
                if this.query.is_empty() {
                    this.close(cx);
                    this.store.update(cx, |s, _| s.return_to_summoner());
                } else {
                    this.set_query(String::new(), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.overview.held = None;
                }),
            )
            .child(strip)
            .child(div().px_4().py_3().truncate().child(if self.overview.held.is_some() {
                if can_move {
                    "Drop on a workspace to move, or a window to swap".to_owned()
                } else {
                    "Drop on a window to swap. Workspace moves require desktop takeover.".to_owned()
                }
            } else if self.query.is_empty() {
                "Search windows, apps or commands   ·   Calculate   ·   /agent for plugin commands   ·   Tab for list"
                    .to_owned()
            } else {
                format!("{}   ·   Tab for all results", self.query)
            }));
        if tasks.is_empty() {
            root = root.child(div().px_4().child("No open windows. Type to launch an app."));
        }
        for (slot, (i, task)) in tasks.into_iter().enumerate() {
            let x = 22. - w * (zoom - 1.) / 2. + (slot % cols) as f32 * cw;
            let y = 110. - h * (zoom - 1.) / 2. + (slot / cols) as f32 * ch;
            let key = (task.hwnd, task.pid);
            let mut live = false;
            if cw > 40.
                && ch > 64.
                && let Some(mut image) = old.remove(&key).or_else(|| LiveThumbnail::open(window, &task))
            {
                live = image.present(
                    gpui::Bounds::new(point(px(x + 8.), px(y + 8.)), gpui::size(px(cw - 28.), px(ch - 56.))),
                    window.scale_factor(),
                    1.,
                );
                if live {
                    self.overview.images.insert(key, image);
                }
            }
            let source = task.clone();
            let accent = hsla(t.color.accent);
            root = root.child(
                div()
                    .id(("overview-card", i))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px((cw - 12.).max(1.)))
                    .h(px((ch - 12.).max(1.)))
                    .overflow_hidden()
                    .rounded_xl()
                    .border_2()
                    .border_color(if self.selected == i { accent } else { hsla(t.color.hairline) })
                    .bg(crate::theme::elevated_fill(&t))
                    .cursor_pointer()
                    .hover(move |d| d.border_color(accent))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.overview.held = Some(source.clone());
                            this.selected = i;
                            cx.notify();
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(source) = this.overview.held.take() {
                                cx.notify();
                                if (source.hwnd, source.pid) == key {
                                    this.run(i, Default::default(), window, cx);
                                } else {
                                    this.store.read(cx).overview_drop(&source, Some(&task), None);
                                }
                            }
                        }),
                    )
                    .child(div().absolute().bottom_2().left_3().right_3().truncate().child(if live {
                        self.results[i].title.clone()
                    } else {
                        format!("□  {}", self.results[i].title)
                    })),
            );
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_stays_inside_viewport() {
        for n in 1..100 {
            let (cols, w, h) = dimensions(n, 1100., 720.);
            assert!(w * cols as f32 <= 1100.01 && h * n.div_ceil(cols) as f32 <= 720.01);
        }
    }
    #[test]
    fn agent_prefix_is_a_whole_command() {
        assert_eq!(agent_query("/agent  run "), Some("run"));
        assert_eq!(agent_query("/agents"), None);
    }
}
