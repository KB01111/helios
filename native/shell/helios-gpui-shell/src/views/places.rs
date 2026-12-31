//! Small, optional Windows places and the desktop's context actions.
use std::io;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, MouseButton, MouseDownEvent, ParentElement, Role,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, KF_FLAG_DEFAULT, SHGetKnownFolderPath, SHQUERYRBINFO, SHQueryRecycleBinW,
};

use super::{
    Anchor, HomeView, desktop,
    widgets::{MenuItem, MenuState, tooltip},
};
use crate::{
    store::{Store, StoreEvent},
    theme::{chip, chip_hover, glyph, hsla, icon},
    win32,
};

#[derive(Clone, Copy)]
pub(super) enum Place {
    Computer,
    Downloads,
    Bin,
}

impl Place {
    const ALL: [Self; 3] = [Self::Computer, Self::Downloads, Self::Bin];

    fn details(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Computer => ("This PC", glyph::MONITOR, "shell:MyComputerFolder"),
            Self::Downloads => ("Downloads", glyph::EXPLORER, "shell:Downloads"),
            Self::Bin => ("Recycle Bin", glyph::CLEAR, "shell:RecycleBinFolder"),
        }
    }
}

// Keep the strip in the left column. At very small sizes the menu still offers every place.
pub(super) fn layout(width: f32, height: f32, hidden: bool) -> Option<bool> {
    (!hidden && width >= 184. && height >= 180.).then_some(width >= 490.)
}

#[derive(Clone, Copy)]
pub(super) enum Page {
    Desktop,
    Customize,
    Place(Place),
}

pub(super) struct DesktopMenu {
    pub state: MenuState,
    page: Page,
    anchor: Anchor,
    summary: Option<String>,
    // Dropping the menu cancels delivery of the query, even if another menu opens immediately.
    _query: Option<gpui::Task<()>>,
}

pub(super) struct Strip {
    pub(super) labels: bool,
    store: Entity<Store>,
    home: gpui::WeakEntity<HomeView>,
    motion: super::PageMotion,
}
impl Strip {
    pub(super) fn new(home: gpui::WeakEntity<HomeView>, store: Entity<Store>, index: usize) -> Self {
        Self { labels: false, store, home, motion: super::PageMotion::new(index) }
    }
    pub(super) fn enter(&mut self, cx: &mut Context<Self>) {
        self.motion.enter(-20.);
        cx.notify();
    }
    pub(super) fn switch_mode(&mut self, cx: &mut Context<Self>) {
        self.motion.mode(self.store.read(cx));
        cx.notify();
    }
}
impl gpui::Render for Strip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let (offset, fade) = self.motion.sample(window, cx);
        let labels = self.labels;
        let t = &crate::theme::theme(cx);
        let ring = hsla(t.color.accent_bright);
        div()
            .relative()
            .left(px(offset))
            .opacity(fade)
            .flex()
            .flex_none()
            .gap(px(8.))
            .mb(px(14.))
            .child(
                chip(t)
                    .id("desktop-files")
                    .role(Role::Button)
                    .aria_label("Browse files")
                    .tab_index(0)
                    .h(px(36.))
                    .cursor_pointer()
                    .bg(hsla(t.color.accent).opacity(0.20))
                    .border_color(hsla(t.color.accent).opacity(0.42))
                    .hover(chip_hover(t))
                    .focus_visible(move |s| s.border_color(ring))
                    .tooltip(tooltip("Browse files on the desktop"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let _ = this.home.update(cx, |home, cx| home.open_files(window, cx));
                    }))
                    .child(icon(glyph::FOLDER, 17., ring))
                    .when(labels, |button| button.child("Files")),
            )
            .children(Place::ALL.map(|place| {
                let (title, symbol, target) = place.details();
                let store = self.store.clone();
                chip(t)
                    .id(title)
                    .role(Role::Button)
                    .aria_label(title)
                    .tab_index(0)
                    .h(px(36.))
                    .bg(hsla(t.color.wallpaper_top).opacity(0.65))
                    .cursor_pointer()
                    .hover(chip_hover(t))
                    .focus_visible(move |s| s.border_color(ring))
                    .tooltip(tooltip(format!("Open {title}")))
                    .on_click(move |_, _, cx| open(&store, title, target, cx))
                    .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "f10" && event.keystroke.modifiers.shift {
                            cx.stop_propagation();
                            let size = window.viewport_size();
                            let _ = this.home.update(cx, |home, cx| {
                                home.open_desktop_menu(
                                    Page::Place(place),
                                    gpui::point(size.width / 2., size.height / 2.),
                                    window,
                                    cx,
                                )
                            });
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            let _ = this.home.update(cx, |home, cx| {
                                home.open_desktop_menu(Page::Place(place), event.position, window, cx)
                            });
                        }),
                    )
                    .child(icon(symbol, 17., hsla(t.color.text_primary)))
                    .when(labels, |button| button.child(title))
            }))
    }
}

impl HomeView {
    pub(super) fn open_desktop_menu(
        &mut self,
        page: Page,
        anchor: Anchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = matches!(page, Page::Place(Place::Bin)).then(|| {
            let run = cx.background_spawn(async { bin_summary() });
            cx.spawn(async move |this, cx| {
                let summary = run.await.unwrap_or_else(|_| "Bin size unavailable".into());
                let _ = this.update(cx, |home, cx| {
                    if let Some(menu) = &mut home.desktop_menu {
                        menu.summary = Some(summary);
                        cx.notify();
                    }
                });
            })
        });
        self.desktop_menu = Some(DesktopMenu {
            state: MenuState::open(anchor, window, cx),
            page,
            anchor,
            summary: None,
            _query: query,
        });
        cx.notify();
    }

    pub(super) fn place_menu(&self, menu: &DesktopMenu, cx: &Context<Self>) -> (&'static str, Vec<MenuItem>) {
        let store = &self.store;
        let launch = |name, target| {
            let store = store.clone();
            MenuItem::new(format!("Open {name}"), move |_, cx| open(&store, name, target, cx))
        };
        let visibility = {
            let hidden = store.read(cx).state.hide_places;
            let store = store.clone();
            let launcher = self.dock.read(cx).launcher_focus.clone();
            MenuItem::new(if hidden { "Show desktop places" } else { "Hide desktop places" }, move |window, cx| {
                if !hidden && !store.read(cx).show_grid() {
                    window.focus(&launcher, cx);
                }
                store.update(cx, |s, cx| s.toggle_places(cx));
            })
        };
        let navigate = |title: &'static str, page| {
            let home = cx.entity().downgrade();
            let anchor = menu.anchor;
            MenuItem::new(title, move |window, cx| {
                let _ = home.update(cx, |home, cx| home.open_desktop_menu(page, anchor, window, cx));
            })
        };
        if matches!(menu.page, Page::Customize) {
            let mut items = vec![navigate("Back to desktop options", Page::Desktop)];
            items.extend(desktop::desktop_menu_items(store, cx));
            return ("Customize desktop", items);
        }
        if let Page::Place(place) = menu.page {
            let (name, _, target) = place.details();
            let mut items = vec![launch(name, target)];
            items.push(match place {
                Place::Bin => {
                    MenuItem::new(menu.summary.clone().unwrap_or_else(|| "Checking bin size…".into()), |_, _| {})
                        .enabled(false)
                }
                Place::Computer => launch("system information", "ms-settings:about"),
                Place::Downloads => launch("storage settings", "ms-settings:storagesense"),
            });
            items.push(visibility);
            return (name, items);
        }
        let home = cx.entity().downgrade();
        let search = store.clone();
        let bar = store.clone();
        let classic = store.read(cx).state.classic_bar;
        let settings = store.clone();
        let edit_store = store.clone();
        let editing = store.read(cx).editing_widgets;
        let mut items = vec![
            MenuItem::new(if editing { "Cancel editing" } else { "Edit Desktop" }, move |_, cx| {
                edit_store.update(cx, |store, cx| store.set_editing_widgets(!editing, cx));
            })
            .with_icon(glyph::PALETTE),
            MenuItem::new("Quick Access", move |_, cx| search.update(cx, |s, cx| s.set_palette(true, cx)))
                .with_icon(glyph::SEARCH),
            MenuItem::new("Browse files here", move |window, cx| {
                let _ = home.update(cx, |home, cx| home.open_files(window, cx));
            })
            .with_icon(glyph::FILE),
            launch("Desktop folder", "shell:Desktop").with_icon(glyph::FOLDER),
            new_folder_item(store).with_icon(glyph::ADD),
            MenuItem::new(if classic { "Use Smooth on Desktop" } else { "Use classic Helios bar" }, move |_, cx| {
                bar.update(cx, |s, cx| s.toggle_bar(cx))
            })
            .with_icon(glyph::SETTINGS),
        ];
        if store.read(cx).smooth {
            let indicators = store.clone();
            let enabled = store.read(cx).state.island;
            items.push(MenuItem::new(
                if enabled { "Hide top indicators" } else { "Show top indicators" },
                move |_, cx| indicators.update(cx, |s, cx| s.toggle_island(cx)),
            ));
            use helios_ipc::shell::ShellMode;
            for (label, mode) in [("Work", ShellMode::Work), ("Play", ShellMode::Play), ("Games", ShellMode::Games)] {
                let modes = store.clone();
                items.push(MenuItem::new(label, move |_, cx| modes.update(cx, |s, cx| s.select_mode(mode, cx))));
            }
        }
        items.extend(Place::ALL.map(|place| {
            let (name, symbol, target) = place.details();
            launch(name, target).with_icon(symbol)
        }));
        items.push(visibility.with_icon(glyph::ALL_APPS));
        items.push(launch("display settings", "ms-settings:display").with_icon(glyph::BRIGHTNESS));
        items.push(
            MenuItem::new("Helios settings", move |_, cx| settings.update(cx, |s, cx| s.open_settings(None, cx)))
                .with_icon(glyph::SETTINGS),
        );
        items.push(navigate("Widgets and appearance  ›", Page::Customize).with_icon(glyph::PALETTE));
        ("Desktop options", items)
    }
}

pub(super) fn open(store: &Entity<Store>, name: &str, target: &str, cx: &mut App) {
    store.update(cx, |store, cx| {
        store.clear_summoner();
        if let Err(error) = win32::shell_open(target, None, None, None) {
            store.notice = Some(format!("Could not open {name}: {error}"));
            cx.emit(StoreEvent::Hub);
        }
    });
}

fn new_folder_item(store: &Entity<Store>) -> MenuItem {
    let store = store.clone();
    MenuItem::new("New folder on Desktop", move |_, cx| {
        store.update(cx, |_, cx| {
            let run = cx.background_spawn(async { new_desktop_folder() });
            cx.spawn(async move |this, cx| {
                let result = run.await;
                let _ = this.update(cx, |s, cx| {
                    let folder = match result {
                        Ok(folder) => folder,
                        Err(error) => {
                            s.notice = Some(format!("Could not create a desktop folder: {error}"));
                            cx.emit(StoreEvent::Hub);
                            return;
                        }
                    };
                    s.clear_summoner();
                    if let Err(error) = win32::shell_open(&folder, None, None, None) {
                        let name = folder.file_name().unwrap_or_default().to_string_lossy();
                        s.notice = Some(format!("Created {name} on Desktop but could not open it: {error}"));
                        cx.emit(StoreEvent::Hub);
                    }
                });
            })
            .detach();
        })
    })
}

fn bin_summary() -> io::Result<String> {
    let mut info = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    // SAFETY: null requests all volumes. The initialized buffer lives through the synchronous query.
    unsafe { SHQueryRecycleBinW(windows::core::PCWSTR::null(), &mut info) }.map_err(io::Error::other)?;
    let (items, bytes) = (info.i64NumItems, info.i64Size);
    Ok(match items {
        0 => "Recycle Bin is empty".into(),
        n => {
            format!("Recycle Bin · {n} {} · {:.1} MiB", if n == 1 { "item" } else { "items" }, bytes as f64 / 1048576.)
        }
    })
}

fn new_desktop_folder() -> io::Result<PathBuf> {
    create_folder(&known_folder(&FOLDERID_Desktop)?)
}

pub(super) fn known_folder(id: &windows::core::GUID) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    // SAFETY: copy the known folder path before releasing the shell-owned allocation.
    let desktop = unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(io::Error::other)?;
        let owned = std::ffi::OsString::from_wide(path.as_wide());
        windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast()));
        PathBuf::from(owned)
    };
    Ok(desktop)
}

fn create_folder(parent: &Path) -> io::Result<PathBuf> {
    for number in 1..=1000 {
        let path = parent.join(if number == 1 { "New folder".into() } else { format!("New folder ({number})") });
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "No free folder name"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a Windows user profile with a Recycle Bin"]
    fn queries_windows_bin_without_modifying_it() {
        assert!(bin_summary().unwrap().starts_with("Recycle Bin"));
    }

    #[test]
    fn places_fit_or_fall_back_to_the_menu() {
        assert_eq!(layout(520., 400., false), Some(true));
        assert_eq!(layout(200., 400., false), Some(false));
        assert_eq!(layout(120., 400., false), None);
        assert_eq!(layout(480., 140., false), None);
        assert_eq!(layout(480., 400., true), None);
    }

    #[test]
    fn creates_unique_folders_without_touching_existing_files() {
        let parent = std::env::temp_dir().join(format!("helios-places-{}", std::process::id()));
        std::fs::create_dir(&parent).unwrap();
        let existing = parent.join("New folder");
        std::fs::write(&existing, "keep").unwrap();
        assert_eq!(create_folder(&parent).unwrap(), parent.join("New folder (2)"));
        assert_eq!(create_folder(&parent).unwrap(), parent.join("New folder (3)"));
        assert_eq!(std::fs::read_to_string(existing).unwrap(), "keep");
        std::fs::remove_dir_all(parent).unwrap();
    }
}
