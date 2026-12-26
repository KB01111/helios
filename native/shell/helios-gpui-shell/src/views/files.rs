//! An on-demand folder browser in the space normally occupied by desktop shortcuts.
mod manager;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AppContext, ClipboardItem, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, ParentElement, PathPromptOptions, Render, Role, ScrollHandle,
    StatefulInteractiveElement, Styled, Task, Window, div, px,
};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads};

use super::{
    HomeView,
    places::known_folder,
    widgets::{MenuItem, MenuState, render_menu, tooltip},
};
use crate::{
    file_search::{self, Found, Listing},
    palette,
    store::Store,
    theme::{chip, chip_hover, glass_fill, glyph, hsla, icon, theme},
    win32,
};

impl HomeView {
    pub(super) fn open_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.is_none() {
            self.before_files = window.focused(cx);
        }
        let home = cx.entity().downgrade();
        let files = cx.new(|cx| Files::new(self.store.clone(), home, cx));
        let focus = files.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.files = Some(files);
        cx.notify();
    }

    pub(super) fn close_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.files.take().is_none() {
            return;
        }
        self.reveal_desktop(cx);
        let target = crate::focus::return_target(
            self.before_files.take(),
            |h| h.is_rendered(window),
            || {
                if self.store.read(cx).show_grid() {
                    self.grid.read(cx).focus_handle(cx)
                } else {
                    self.dock.read(cx).launcher_focus.clone()
                }
            },
        );
        window.focus(&target, cx);
        cx.notify();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Location {
    Desktop,
    Downloads,
    Documents,
    Folder(PathBuf),
}

impl Location {
    fn path(&self) -> std::io::Result<PathBuf> {
        match self {
            Self::Desktop => known_folder(&FOLDERID_Desktop),
            Self::Downloads => known_folder(&FOLDERID_Downloads),
            Self::Documents => known_folder(&FOLDERID_Documents),
            Self::Folder(path) => Ok(path.clone()),
        }
    }

    fn title(&self) -> String {
        match self {
            Self::Desktop => "Desktop".into(),
            Self::Downloads => "Downloads".into(),
            Self::Documents => "Documents".into(),
            Self::Folder(path) => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        }
    }
}

#[derive(Default)]
struct Browser {
    // An empty stack is the user's Desktop. Back never leaves a known folder for its filesystem parent.
    history: Vec<Location>,
    listing: Option<Listing>,
    query: String,
    selected: usize,
}

impl Browser {
    fn here(&self) -> &Location {
        self.history.last().unwrap_or(&Location::Desktop)
    }

    fn matches(&self) -> impl Iterator<Item = &Found> {
        let filter = self.query.to_lowercase();
        self.listing.iter().flat_map(|l| &l.items).filter(move |entry| {
            let name = entry.name();
            (filter.starts_with('.') || !name.starts_with('.'))
                && (filter.is_empty() || name.to_lowercase().contains(&filter))
        })
    }

    fn navigate(&mut self, destination: Option<Location>) {
        match destination {
            Some(Location::Desktop) => self.history.clear(),
            Some(location) => {
                if !matches!(location, Location::Folder(_)) {
                    self.history.clear();
                }
                self.history.push(location);
            }
            None => {
                self.history.pop();
            }
        }
        self.query.clear();
        self.selected = 0;
    }
}

pub(super) struct Files {
    page: super::PageMotion,
    store: Entity<Store>,
    home: gpui::WeakEntity<HomeView>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    browser: Browser,
    folder: Option<PathBuf>,
    read_error: Option<String>,
    message: Option<String>,
    load: Option<Task<()>>,
    drop_check: Option<Task<()>>,
    menu: Option<MenuState>,
    manager_config: PathBuf,
    manager_exe: Option<PathBuf>,
    manager_loading: bool,
    manager_busy: bool,
    manager_notice: Option<String>,
}

impl Files {
    fn new(store: Entity<Store>, home: gpui::WeakEntity<HomeView>, cx: &mut Context<Self>) -> Self {
        let manager_config = store.read(cx).data_dir().join(manager::CONFIG_NAME);
        let mut files = Self {
            page: super::PageMotion::new(0),
            store,
            home,
            focus: cx.focus_handle().tab_stop(true),
            scroll: ScrollHandle::new(),
            browser: Browser::default(),
            folder: None,
            read_error: None,
            message: None,
            load: None,
            drop_check: None,
            menu: None,
            manager_config,
            manager_exe: None,
            manager_loading: true,
            manager_busy: true,
            manager_notice: Some("Loading WinRust preference…".into()),
        };
        files.page.enter(12.);
        files.refresh(cx);
        files.load_manager(cx);
        files
    }

    fn load_manager(&mut self, cx: &mut Context<Self>) {
        let config = self.manager_config.clone();
        let worker = manager::preference_io(move || manager::load(&config));
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.manager_loading = false;
                this.manager_busy = false;
                match result {
                    Ok(path) => {
                        this.manager_exe = path;
                        this.manager_notice = None;
                    }
                    Err(error) => this.manager_notice = Some(format!("WinRust configuration unavailable: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.drop_check = None;
        self.menu = None;
        self.browser.listing = None;
        self.browser.selected = 0;
        self.read_error = None;
        self.message = None;
        self.folder = None;
        self.scroll = ScrollHandle::new();
        let location = self.browser.here().clone();
        let worker = cx.background_spawn(async move {
            location.path().map(|path| {
                let listing = file_search::read_folder(&path);
                (path, listing)
            })
        });
        // Replacing this task cancels delivery of an earlier directory read.
        self.load = Some(cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok((path, listing)) => {
                        this.folder = Some(path);
                        match listing {
                            Ok(list) => this.browser.listing = Some(list),
                            Err(error) => this.read_error = Some(format!("Could not read folder: {error}")),
                        }
                    }
                    Err(error) => this.read_error = Some(format!("Could not locate folder: {error}")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn navigate(&mut self, destination: Option<Location>, window: &mut Window, cx: &mut Context<Self>) {
        self.page.enter(if destination.is_some() { 12. } else { -12. });
        self.browser.navigate(destination);
        window.focus(&self.focus, cx);
        self.refresh(cx);
    }

    fn launch(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.store.update(cx, |store, _| store.clear_summoner());
        self.message = win32::shell_open(path, None, None, None).err().map(|e| format!("Could not open item: {e}"));
        cx.notify();
    }

    fn choose_manager(&mut self, cx: &mut Context<Self>) {
        if self.manager_busy {
            return;
        }
        self.manager_busy = true;
        let config = self.manager_config.clone();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose your trusted WinRust rust-explorer.exe (standalone installation)".into()),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let chosen = match paths.await {
                Ok(Ok(Some(paths))) => paths.into_iter().next(),
                Ok(Ok(None)) => None,
                _ => {
                    let _ = this.update(cx, |this, cx| {
                        this.manager_busy = false;
                        this.manager_notice = Some("WinRust executable picker failed".into());
                        cx.notify();
                    });
                    return;
                }
            };
            let Some(chosen) = chosen else {
                let _ = this.update(cx, |this, cx| {
                    this.manager_busy = false;
                    cx.notify();
                });
                return;
            };
            // Admit the explicit selection only while this panel is still live. The FIFO worker validates
            // (canonicalization can block on disk) and saves in one job, before any reopened panel loads.
            // Dismissing the panel after admission does not cancel its selection. No executable is launched.
            let Ok(worker) = this.update(cx, |_, _| manager::select_executable(config, chosen)) else {
                return;
            };
            let saved = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.manager_busy = false;
                match saved {
                    Ok(path) => {
                        this.manager_exe = Some(path);
                        this.manager_notice = None;
                    }
                    Err(error) => this.manager_notice = Some(format!("Could not select WinRust: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn forget_manager(&mut self, cx: &mut Context<Self>) {
        if self.manager_busy {
            return;
        }
        self.manager_busy = true;
        let config = self.manager_config.clone();
        let worker = manager::preference_io(move || manager::forget(&config));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.manager_busy = false;
                match result {
                    Ok(()) => {
                        this.manager_exe = None;
                        this.manager_notice = None;
                    }
                    Err(error) => this.manager_notice = Some(format!("Could not forget WinRust: {error}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_manager(&mut self, cx: &mut Context<Self>) {
        if self.manager_busy {
            return;
        }
        let (Some(exe), Some(folder)) = (self.manager_exe.clone(), self.folder.clone()) else { return };
        let summon_generation = self.store.read(cx).summon_generation;
        self.manager_busy = true;
        self.manager_notice = None;
        cx.notify();
        let worker = cx.background_spawn(async move { manager::launch(&exe, &folder) });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.manager_busy = false;
                match result {
                    Ok(()) => this.store.update(cx, |store, _| store.clear_summoner_if_current(summon_generation)),
                    Err(error) => {
                        this.manager_notice =
                            Some(format!("WinRust unavailable: {error}. Open in File Explorer instead."));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.browser.matches().nth(index).cloned() else { return };
        self.browser.selected = index;
        window.focus(&self.focus, cx);
        if item.folder {
            self.navigate(Some(Location::Folder(item.path)), window, cx);
        } else {
            self.launch(item.path, cx);
        }
    }

    fn copy_path(&mut self, cx: &mut Context<Self>) {
        if let Some(item) = self.browser.matches().nth(self.browser.selected) {
            cx.write_to_clipboard(ClipboardItem::new_string(item.path.to_string_lossy().into_owned()));
            self.message = Some("Path copied".into());
            cx.notify();
        }
    }

    pub(super) fn dismiss_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            menu.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn show_menu(&mut self, index: usize, at: super::Anchor, window: &mut Window, cx: &mut Context<Self>) {
        self.browser.selected = index;
        window.focus(&self.focus, cx);
        self.menu = Some(MenuState::open(at, window, cx));
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let selected = self.browser.selected;
        let browser = &mut self.browser;
        match key.key.as_str() {
            "c" if key.modifiers.control => self.copy_path(cx),
            "f10" if key.modifiers.shift && browser.matches().nth(selected).is_some() => {
                let origin = self.scroll.bounds_for_item(selected).map(|b| b.center()).unwrap_or_default();
                self.show_menu(selected, origin, window, cx);
            }
            _ if key.modifiers.control || key.modifiers.alt || key.modifiers.platform => return,
            "enter" => self.activate(selected, window, cx),
            "f5" => self.refresh(cx),
            "backspace" if browser.query.is_empty() => self.navigate(None, window, cx),
            k @ ("up" | "down" | "home" | "end" | "pageup" | "pagedown") => {
                let next = palette::step(browser.selected, browser.matches().count(), k, 8);
                browser.selected = next;
                self.scroll.scroll_to_item(next);
                if browser.listing.is_some() {
                    self.message = None;
                }
            }
            _ if browser.listing.is_some() => {
                match key.key.as_str() {
                    "backspace" => {
                        browser.query.pop();
                    }
                    "space" => browser.query.push(' '),
                    _ => {
                        let Some(text) = key.key_char.as_deref().filter(|s| !s.chars().any(char::is_control)) else {
                            return;
                        };
                        browser.query.push_str(text);
                    }
                }
                browser.selected = 0;
                self.scroll.scroll_to_item(0);
                self.message = None;
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for Files {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let ring = hsla(t.color.accent_bright);
        let body = hsla(t.color.text_body);
        let (lift, opacity) = self.page.sample(window, cx);
        let browser = &self.browser;
        let button_with_id = |id: &'static str, label: &'static str| {
            chip(&t)
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .h(px(32.))
                .cursor_pointer()
                .hover(chip_hover(&t))
                .focus_visible(move |s| s.border_color(ring))
                .tooltip(tooltip(label))
        };
        let button = |label| button_with_id(label, label);
        let manager_label = manager::selection_label(self.manager_loading, self.manager_exe.is_some());
        let locations =
            [("Desktop", Location::Desktop), ("Downloads", Location::Downloads), ("Documents", Location::Documents)]
                .map(|(title, location)| {
                    let active = browser.here() == &location;
                    button(title)
                        .when(active, |s| s.bg(hsla(t.color.accent).opacity(0.24)).border_color(ring))
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.navigate(Some(location.clone()), window, cx)),
                        )
                        .child(title)
                });
        let count = browser.matches().count();
        let menu = self.menu.as_ref().map(|state| {
            let open = cx.entity().downgrade();
            let copy = open.clone();
            let close = open.clone();
            let mut items = vec![
                MenuItem::new("Open", move |window, cx| {
                    let _ = open.update(cx, |this, cx| this.activate(this.browser.selected, window, cx));
                })
                .with_icon(glyph::EXPLORER),
                MenuItem::new("Copy path", move |_, cx| {
                    let _ = copy.update(cx, |this, cx| this.copy_path(cx));
                })
                .with_icon(glyph::FILE),
            ];
            if let Some(item) = browser.matches().nth(browser.selected).filter(|item| item.folder) {
                for (title, glyph, editor) in
                    [("Terminal here", glyph::TERMINAL, false), ("Open in coding app", glyph::CODE, true)]
                {
                    let owner = cx.entity().downgrade();
                    let folder = item.path.clone();
                    items.push(
                        MenuItem::new(title, move |_, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                let result = if editor {
                                    match &this.store.read(cx).coding_app {
                                        Some(app) => super::cards::open_project_coding_app(app, &folder),
                                        None => win32::open_hub_settings(Some("apps")),
                                    }
                                } else {
                                    super::cards::open_terminal(&folder)
                                };
                                this.message = result.err().map(|e| format!("{title} failed: {e}"));
                                cx.notify();
                            });
                        })
                        .with_icon(glyph),
                    );
                }
            }
            render_menu(&t, "file-menu", "File options", state, items, window, move |window, cx| {
                let _ = close.update(cx, |this, cx| {
                    this.dismiss_menu(window, cx);
                });
            })
        });
        let rows = browser.matches().enumerate().map(|(index, item)| {
            let selected = browser.selected == index;
            let name = item.name();
            div()
                .id(ElementId::NamedInteger("file".into(), index as u64))
                .role(Role::ListBoxOption)
                .aria_label(name.clone())
                .aria_description(if item.folder { "Folder" } else { "File" })
                .aria_selected(selected)
                .aria_position_in_set(index + 1)
                .aria_size_of_set(count)
                .when(selected, |row| row.aria_active_descendant().bg(hsla(t.color.accent).opacity(0.22)))
                .flex()
                .flex_none()
                .items_center()
                .h(px(38.))
                .gap(px(10.))
                .px(px(10.))
                .rounded(px(t.metrics.control_radius))
                .cursor_pointer()
                .hover(|s| s.bg(hsla(t.color.text_primary).opacity(0.10)))
                .tooltip(tooltip(item.path.to_string_lossy().into_owned()))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.show_menu(index, event.position, window, cx);
                    }),
                )
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() == 2 || matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        this.activate(index, window, cx);
                    } else {
                        this.browser.selected = index;
                        this.message = None;
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }
                }))
                .child(icon(
                    if item.folder { glyph::FOLDER } else { glyph::FILE },
                    17.,
                    if item.folder { ring } else { body },
                ))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when(item.folder, |row| row.child(icon(glyph::CHEVRON, 14., body)))
        });
        let status =
            self.message.clone().or_else(|| self.read_error.clone()).unwrap_or_else(|| match &browser.listing {
                None => "Loading…".into(),
                Some(list) if list.truncated => "Partial list · Open in Explorer for all items".into(),
                Some(_) if count == 0 && browser.query.is_empty() => "No visible items".into(),
                Some(_) if count == 0 => "No matching items".into(),
                Some(_) => format!(
                    "{count} {} · Type to filter · Double-click or press Enter to open",
                    if count == 1 { "item" } else { "items" }
                ),
            });
        div()
            .id("desktop-browser")
            .relative()
            .top(px(lift))
            .opacity(opacity)
            .when(lift.abs() > 0., |s| s.w(gpui::relative(1. - 0.015 * (lift.abs() / 12.).min(1.))).mx_auto())
            .size_full()
            .flex()
            .flex_col()
            .p(px(14.))
            .gap(px(10.))
            .bg(glass_fill(&t))
            .rounded(px(t.metrics.popover_radius))
            .border_1()
            .border_color(hsla(t.color.hairline))
            .text_size(px(t.type_scale.body))
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div().flex().items_center().gap(px(6.)).flex_wrap().children(locations).child(div().flex_1()).child(
                    button("Close files")
                        .on_click(cx.listener(|this, _, window, cx| {
                            let _ = this.home.update(cx, |home, cx| home.close_files(window, cx));
                        }))
                        .child(icon(glyph::CLOSE, 16., body)),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(!browser.history.is_empty(), |row| {
                        row.child(
                            button("Back")
                                .child("Back")
                                .on_click(cx.listener(|this, _, window, cx| this.navigate(None, window, cx))),
                        )
                    })
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(
                        if browser.query.is_empty() {
                            browser.here().title()
                        } else {
                            format!("Filter: {}", browser.query)
                        },
                    ))
                    .child(button("Refresh").child("Refresh").on_click(cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.refresh(cx);
                    })))
                    .when_some(self.folder.clone(), |row, path| {
                        row.child(
                            button("Open in File Explorer")
                                .on_click(cx.listener(move |this, _, _, cx| this.launch(path.clone(), cx)))
                                .child(icon(glyph::EXPLORER, 17., body)),
                        )
                    }),
            )
            .child(
                div()
                    .id("files-list")
                    .role(Role::ListBox)
                    .aria_label(browser.here().title())
                    .track_focus(&self.focus)
                    .tab_index(0)
                    .on_key_down(cx.listener(Self::on_key))
                    .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.border_color(ring))
                    .on_drop(cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                        this.drop_check = None;
                        let [path] = paths.paths() else {
                            this.message = Some("Drop one folder to browse it".into());
                            cx.notify();
                            return;
                        };
                        let path = path.clone();
                        let check = cx.background_spawn(async move { path.is_dir().then_some(path) });
                        this.drop_check = Some(cx.spawn_in(window, async move |this, cx| {
                            let folder = check.await;
                            let _ = this.update_in(cx, |this, window, cx| {
                                if let Some(path) = folder {
                                    this.dismiss_menu(window, cx);
                                    this.navigate(Some(Location::Folder(path)), window, cx);
                                } else {
                                    this.message = Some("Drop one folder to browse it".into());
                                    cx.notify();
                                }
                            });
                        }));
                    }))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .rounded(px(t.metrics.control_radius))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .focus_visible(move |s| s.border_color(ring))
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .when_some(manager_label, |row, label| {
                        row.child(
                            button_with_id("winrust-manager-select", label)
                                .child(label)
                                .when(self.manager_busy, |control| control.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| this.choose_manager(cx))),
                        )
                    })
                    .when(self.manager_exe.is_some(), |row| {
                        row.child(
                            button("Open current folder in WinRust")
                                .child("Open in WinRust")
                                .when(self.manager_busy || self.folder.is_none(), |control| control.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| this.open_manager(cx))),
                        )
                        .child(
                            button("Forget WinRust executable")
                                .child("Forget")
                                .when(self.manager_busy, |control| control.opacity(0.5))
                                .on_click(cx.listener(|this, _, _, cx| this.forget_manager(cx))),
                        )
                    })
                    .when_some(self.manager_notice.clone(), |row, notice| {
                        row.child(
                            div()
                                .id("winrust-manager-notice")
                                .role(Role::Label)
                                .aria_label(notice.clone())
                                .flex_1()
                                .min_w_0()
                                .text_size(px(t.type_scale.label))
                                .child(notice),
                        )
                    })
                    .when(self.manager_notice.is_none(), |row| {
                        row.child(
                            div().flex_1().min_w_0().truncate().text_size(px(t.type_scale.label)).child(
                                self.manager_exe.as_ref().map(|path| path.display().to_string()).unwrap_or_else(|| {
                                    "Optional standalone file manager; Explorer stays available".into()
                                }),
                            ),
                        )
                    }),
            )
            .child(div().text_size(px(t.type_scale.label)).text_color(body).child(status))
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_retraces_subfolders_and_root_changes_discard_the_old_branch() {
        let mut browser = Browser::default();
        browser.navigate(Some(Location::Downloads));
        browser.navigate(Some(Location::Folder(PathBuf::from("Downloads/work"))));
        browser.query = "report".into();
        browser.selected = 9;
        browser.navigate(None);
        assert_eq!(browser.here(), &Location::Downloads);
        assert!(browser.query.is_empty());
        assert_eq!(browser.selected, 0);
        browser.navigate(Some(Location::Documents));
        browser.navigate(None);
        assert_eq!(browser.here(), &Location::Desktop);
        browser.navigate(None);
        assert_eq!(browser.here(), &Location::Desktop);
    }

    #[test]
    fn filtering_preserves_the_original_path_and_selection_order() {
        let mut browser = Browser {
            listing: Some(Listing {
                items: ["alpha", "Report.pdf", "second report.txt", ".Report"]
                    .map(|name| Found { path: PathBuf::from("Downloads").join(name), folder: false })
                    .to_vec(),
                truncated: false,
            }),
            query: "REpoRT".into(),
            ..Browser::default()
        };
        let names = browser.matches().map(Found::name).collect::<Vec<_>>();
        assert_eq!(names, ["Report.pdf", "second report.txt"]);
        assert_eq!(browser.matches().next().unwrap().path, PathBuf::from("Downloads/Report.pdf"));
        browser.query.clear();
        assert_eq!(browser.matches().count(), 3, "hide dotfiles by default");
        browser.query = ".rePORT".into();
        assert_eq!(browser.matches().map(Found::name).collect::<Vec<_>>(), [".Report"]);
        browser.query = "Downloads".into();
        assert_eq!(browser.matches().count(), 0, "only search the name");
    }

    #[test]
    #[ignore = "requires a Windows user profile with all three known folders"]
    fn windows_can_resolve_the_browse_roots_without_creating_them() {
        for root in [Location::Desktop, Location::Downloads, Location::Documents] {
            assert!(root.path().unwrap().is_absolute());
        }
    }
}
