//! The spatial mode of Quick Access shares its focus, ranking, activation and cancellation paths.
use super::*;
use crate::views::dock_preview::LiveThumbnail;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Grid {
    pub(super) images: HashMap<(isize, u32), (Option<LiveThumbnail>, u8)>,
    zoom: Option<crate::glide::Glide>,
    frames: HashMap<(isize, u32), crate::glide::RectSpring>,
    ring: Option<crate::glide::RectSpring>,
    pub(super) held: Option<TaskWindow>,
    pub(super) list: bool,
    edit: Option<WorkspaceEdit>,
    editor_buttons: Option<[FocusHandle; 2]>,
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

struct WorkspaceEdit {
    operation: &'static str,
    id: Option<String>,
    name: String,
}

impl WorkspaceEdit {
    fn append(&mut self, text: &str) {
        if self.operation != "delete"
            && !text.chars().any(char::is_control)
            && self.name.encode_utf16().count() + text.encode_utf16().count() <= 48
        {
            self.name.push_str(text);
        }
    }

    fn valid(&self) -> bool {
        !self.name.trim().is_empty() && (self.operation == "create" || self.id.is_some())
    }
}

impl Palette {
    fn submit_workspace(&mut self, cx: &mut Context<Self>) {
        if !self.overview.edit.as_ref().is_some_and(WorkspaceEdit::valid) {
            return;
        }
        let Some(edit) = self.overview.edit.take() else { return };
        let name = (edit.operation != "delete").then(|| edit.name.trim().to_owned());
        self.store.update(cx, |store, cx| store.edit_workspace(edit.operation, edit.id, name, cx));
        self.close(cx);
    }

    fn workspace_editor(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = theme(cx);
        let edit = self.overview.edit.as_ref().expect("editing");
        let deleting = edit.operation == "delete";
        let title = match edit.operation {
            "create" => "New workspace",
            "rename" => "Rename workspace",
            _ => "Delete workspace?",
        };
        let hint = if deleting {
            "Windows will return to Work. Enter to delete, Esc to cancel."
        } else {
            "Type a name. Enter to save, Esc to cancel."
        };
        let accent = hsla(t.color.accent_bright);
        let buttons =
            self.overview.editor_buttons.get_or_insert_with(|| [cx.focus_handle(), cx.focus_handle()]).clone();
        let valid = edit.valid();
        let targets = buttons.clone();
        let button = |label: &'static str, confirm: bool| {
            crate::theme::chip(&t)
                .id(label)
                .role(Role::Button)
                .aria_label(label)
                .track_focus(&buttons[usize::from(confirm)])
                .tab_index(0)
                .cursor_pointer()
                .focus_visible(move |s| s.border_color(accent))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if confirm {
                        this.submit_workspace(cx);
                    } else {
                        this.overview.edit = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }))
                .child(label)
        };
        div()
            .size_full()
            .flex()
            .justify_center()
            .items_center()
            .bg(gpui::black().opacity(0.8))
            .text_color(hsla(t.color.text_primary))
            .track_focus(&self.focus)
            .key_context("QuickAccess")
            .on_action(cx.listener(|this, _: &crate::CloseOverlay, window, cx| {
                this.overview.edit = None;
                window.focus(&this.focus, cx);
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key == "tab" {
                    let stops = [this.focus.clone(), targets[0].clone(), targets[1].clone()];
                    let count = if valid { 3 } else { 2 };
                    let at = stops.iter().position(|h| h.is_focused(window)).unwrap_or(0);
                    let step = if key.modifiers.shift { count - 1 } else { 1 };
                    window.focus(&stops[(at + step) % count], cx);
                    window.prevent_default();
                } else if this.focus.is_focused(window) {
                    if key.key == "enter" {
                        if !event.is_held {
                            this.submit_workspace(cx);
                        }
                    } else if let Some(edit) = &mut this.overview.edit
                        && edit.operation != "delete"
                        && !key.modifiers.control
                        && !key.modifiers.alt
                        && !key.modifiers.platform
                    {
                        match key.key.as_str() {
                            "backspace" => {
                                edit.name.pop();
                            }
                            "space" => edit.append(" "),
                            _ => {
                                if let Some(text) = &key.key_char {
                                    edit.append(text);
                                }
                            }
                        }
                        cx.notify();
                    }
                } else {
                    return;
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("workspace-editor")
                    .role(Role::Dialog)
                    .aria_label(title)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .bg(hsla(t.color.glass_elevated))
                    .child(title)
                    .child(
                        div()
                            .id("workspace-name")
                            .when(!deleting, |field| {
                                field
                                    .role(Role::TextInput)
                                    .aria_label("Workspace name")
                                    .aria_value(SharedString::from(edit.name.clone()))
                                    .aria_placeholder("Workspace name")
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)),
                                    )
                            })
                            .border_1()
                            .border_color(accent)
                            .p_2()
                            .child(if edit.name.is_empty() { "Workspace name".into() } else { edit.name.clone() }),
                    )
                    .child(hint)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button("Cancel", false))
                            .when(edit.valid(), |d| d.child(button(if deleting { "Delete" } else { "Save" }, true))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn grid(&mut self, progress: f32, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        if self.overview.edit.is_some() {
            self.overview.images.clear();
            return self.workspace_editor(cx);
        }
        let t = theme(cx);
        let store = self.store.read(cx);
        let can_move = !store.state.windowed
            && store.tiler_available()
            && self
                .overview
                .held
                .as_ref()
                .is_some_and(|source| crate::tiler_win32::movable_window(source.hwnd as _, source.pid));
        let current = store.state.workspace.clone();
        let mut spaces = vec![(None, "Work".to_string())];
        spaces.extend(store.workspaces.iter().map(|s| (Some(s.id.clone()), s.name.clone())));
        let mut strip = div().id("workspace-strip").flex().gap_2().overflow_x_scroll().w_full().px_4();
        for (i, (id, name)) in spaces.into_iter().enumerate() {
            let active = id == current;
            let accent = hsla(t.color.accent);
            let keyboard_id = id.clone();
            let accepting = self.overview.held.as_ref().is_none_or(|_| can_move && !active);
            strip = strip.child(
                div()
                    .id(("space", i))
                    .role(Role::Button)
                    .aria_label(format!("{name} workspace"))
                    .aria_toggled(if active { gpui::Toggled::True } else { gpui::Toggled::False })
                    .tab_index(0)
                    .border_2()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |s| s.border_color(accent))
                    .on_click(cx.listener(move |this, event, _, cx| {
                        if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                            this.store.update(cx, |s, cx| {
                                s.set_workspace(keyboard_id.clone(), cx);
                                s.set_palette(false, cx);
                            });
                            cx.stop_propagation();
                        }
                    }))
                    .flex_none()
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .when(accepting, |d| d.cursor_pointer().hover(move |d| d.bg(accent.opacity(0.5))))
                    .bg(if active { accent.opacity(0.35).into() } else { crate::theme::elevated_fill(&t) })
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
        let chosen = store.active_workspace().filter(|w| !w.id.starts_with("desktop:"));
        for (operation, label) in [
            ("create", "New workspace"),
            ("rename", "Rename"),
            ("earlier", "Move left"),
            ("later", "Move right"),
            ("delete", "Delete"),
        ] {
            if operation != "create" && chosen.is_none() {
                continue;
            }
            let id = chosen.map(|w| w.id.clone());
            let name = chosen.map(|w| w.name.clone()).unwrap_or_default();
            let accent = hsla(t.color.accent_bright);
            strip = strip.child(
                crate::theme::chip(&t)
                    .id(operation)
                    .role(Role::Button)
                    .aria_label(label)
                    .tab_index(0)
                    .cursor_pointer()
                    .flex_none()
                    .focus_visible(move |s| s.border_color(accent))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if matches!(operation, "earlier" | "later") {
                            this.store.update(cx, |store, cx| store.edit_workspace(operation, id.clone(), None, cx));
                            this.close(cx);
                            return;
                        }
                        this.overview.held = None;
                        this.overview.edit = Some(WorkspaceEdit {
                            operation,
                            id: if operation == "create" { None } else { id.clone() },
                            name: if operation == "create" { String::new() } else { name.clone() },
                        });
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))
                    .child(label),
            );
        }
        let now = std::time::Instant::now();
        let animate = win32::animations_enabled();
        let zoom = self.overview.zoom.get_or_insert_with(|| crate::glide::Glide::at(1.1, now));
        zoom.spring_to(1., std::time::Duration::from_millis(150), animate, now);
        let (zoom, mut moving) = zoom.sample(now);
        let mut frames = std::mem::take(&mut self.overview.frames);
        let translucent = t.color.glass_elevated.alpha() < 1.;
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

        let mut old = std::mem::take(&mut self.overview.images);
        let mut root = div()
            .id("overview")
            .size_full()
            .relative()
            .pt_4()
            .bg(gpui::black().opacity(if translucent { 0.78 * progress } else { 1. }))
            .text_color(hsla(t.color.text_primary))
            .track_focus(&self.focus)
            .key_context("QuickAccess")
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "w" && event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt && !event.keystroke.modifiers.shift
                    && !event.keystroke.modifiers.platform && this.focus.is_focused(window) {
                    if !event.is_held && let Some(Target::Window(task)) = this.results.get(this.selected).map(|r| &r.target.target) {
                        let key = (task.hwnd, task.pid);
                        this.store.update(cx, |store, cx| crate::views::dock::close_tasks(store, &[key], cx));
                    }
                    cx.stop_propagation();
                } else if event.keystroke.key == "f6" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    cx.stop_propagation();
                } else if this.focus.is_focused(window) || !matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    this.on_key(event, window, cx);
                }
            }))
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
                cx.listener(|this, _, _, cx| {
                    if this.overview.held.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(strip.relative().top(px(-12.*(1.-progress))))
            .child(div().px_4().py_3().truncate().child(if self.overview.held.is_some() {
                if can_move {
                    "Drop on a workspace to move, or a window to swap".to_owned()
                } else {
                    "Drop on a window to swap. Workspace moves need an eligible app in desktop mode.".to_owned()
                }
            } else if self.query.is_empty() {
                "Search windows, apps or commands   ·   Calculate   ·   /agent for plugin commands   ·   Tab for list · F6 for controls · Ctrl+W to close"
                    .to_owned()
            } else {
                format!("{}   ·   Tab for all results", self.query)
            }));
        if tasks.is_empty() {
            root = root.child(div().px_4().child("No open windows. Type to launch an app."));
        }
        let mut retry = false;
        for (slot, (i, task)) in tasks.into_iter().enumerate() {
            let key = (task.hwnd, task.pid);
            let target = [22. + (slot % cols) as f32 * cw, 110. + (slot / cols) as f32 * ch, cw, ch];
            let mut frame = frames.remove(&key).unwrap_or_else(|| crate::glide::RectSpring::at(target, now));
            frame.retarget(target, crate::glide::SPATIAL_SPRING, animate, now);
            let ([x, y, cw, ch], reflow) = frame.sample(now);
            self.overview.frames.insert(key, frame);
            moving |= reflow;
            let x = 22. - w * (zoom - 1.) / 2. + (x - 22.) * zoom;
            let y = 110. - h * (zoom - 1.) / 2. + (y - 110.) * zoom;
            let (cw, ch) = (cw * zoom, ch * zoom);
            if self.selected == i {
                let ring = self.overview.ring.get_or_insert_with(|| crate::glide::RectSpring::at(target, now));
                ring.retarget(target, crate::glide::SNAPPY_SPRING, animate, now);
            }
            let mut live = false;
            if cw > 40. && ch > 64. {
                // Keep one registration per card across animation frames. After
                // repeated failures show the title until the card leaves the grid.
                let (mut image, mut failures) = old.remove(&key).unwrap_or_default();
                if image.is_none() && failures < 3 {
                    image = LiveThumbnail::open(window, &task);
                    if image.is_none() {
                        failures += 1;
                        retry |= failures < 3;
                    }
                }
                if let Some(thumbnail) = &mut image {
                    live = thumbnail.present(
                        gpui::Bounds::new(point(px(x + 8.), px(y + 8.)), gpui::size(px(cw - 28.), px(ch - 56.))),
                        window.scale_factor(),
                        if translucent { progress } else { 1. },
                    );
                    if live {
                        failures = 0;
                    } else {
                        failures += 1;
                        if failures >= 3 {
                            image = None;
                        } else {
                            thumbnail.hide();
                            retry = true;
                        }
                    }
                }
                self.overview.images.insert(key, (image, failures));
            }
            let source = task.clone();
            let accent = hsla(t.color.accent);
            root = root.child(
                div()
                    .id(("overview-card", i))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, _, cx| {
                            this.store.update(cx, |store, cx| crate::views::dock::close_tasks(store, &[key], cx));
                            cx.stop_propagation();
                        }),
                    )
                    .role(Role::Button)
                    .aria_label(self.results[i].title.clone())
                    .aria_selected(self.selected == i)
                    .tab_index(0)
                    .focus_visible(move |s| s.border_color(accent).border_4())
                    .on_click(cx.listener(move |this, event, window, cx| {
                        if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                            this.run(i, Default::default(), window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px((cw - 12.).max(1.)))
                    .h(px((ch - 12.).max(1.)))
                    .overflow_hidden()
                    .rounded_xl()
                    .border_2()
                    .border_color(hsla(t.color.hairline))
                    .when(translucent, |s| s.opacity(progress))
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
        if let Some(ring) = &self.overview.ring
            && matches!(self.results.get(self.selected).map(|r| &r.target.target), Some(Target::Window(_)))
        {
            let ([x, y, cw, ch], sliding) = ring.sample(now);
            moving |= sliding;
            root = root.child(
                div()
                    .absolute()
                    .left(px(22. - w * (zoom - 1.) / 2. + (x - 22.) * zoom))
                    .top(px(110. - h * (zoom - 1.) / 2. + (y - 110.) * zoom))
                    .w(px((cw * zoom - 12.).max(1.)))
                    .h(px((ch * zoom - 12.).max(1.)))
                    .rounded_xl()
                    .border_2()
                    .border_color(hsla(t.color.accent_bright)),
            );
        }
        if retry || moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workspace_names_follow_the_hub_utf16_limit_and_delete_requires_an_id() {
        let mut edit = WorkspaceEdit { operation: "create", id: None, name: " ".into() };
        assert!(!edit.valid());
        edit.append("invalid\n");
        assert!(!edit.valid());
        edit.append(&"x".repeat(46));
        edit.append("🌏");
        assert_eq!(edit.name.len(), 47);
        assert!(edit.valid());
        edit.operation = "delete";
        assert!(!edit.valid());
    }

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
