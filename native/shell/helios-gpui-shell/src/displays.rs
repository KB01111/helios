//! Every monitor gets the Helios desktop, not only the primary one. The primary display carries the full shell (top
//! bar, icons, widgets, dock). Secondary windows host their own bar and dock above the wallpaper.
//! Each uses the stage layout for its display. Displays that come and go (a dock, a projector, a TV for couch play) are followed through GPUI's display
//! notifications, and when Windows makes another display primary the full shell moves there. In a window
//! (`--windowed`, F11) the shell is an app, and the extra windows close.

use std::collections::HashMap;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, DisplayId, Entity, IntoElement, ParentElement, Render, Styled,
    Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div,
};

use crate::store::{Store, StoreEvent};
use crate::views::{
    Wallpaper,
    widgets::{MenuItem, MenuState, render_menu},
};
use gpui::InteractiveElement;

/// Which secondary displays need a window opened and which open windows belong to displays that are gone.
pub fn plan<K: Copy + Eq + std::hash::Hash>(wanted: &[K], open: &[K]) -> (Vec<K>, Vec<K>) {
    let to_open = wanted.iter().copied().filter(|k| !open.contains(k)).collect();
    let to_close = open.iter().copied().filter(|k| !wanted.contains(k)).collect();
    (to_open, to_close)
}

/// The secondary displays' windows, by display.
#[derive(Default)]
pub struct SecondaryDesktops {
    windows: HashMap<DisplayId, (Bounds<gpui::Pixels>, AnyWindowHandle)>,
    _subscriptions: Vec<Subscription>,
}

impl gpui::Global for SecondaryDesktops {}

/// Starts following the displays. Call once, after the main window is open.
pub fn start(store: &Entity<Store>, main_window: AnyWindowHandle, cx: &mut App) {
    let displays = cx.observe_displays({
        let store = store.clone();
        move |_, cx| {
            let connected = cx.displays();
            store.update(cx, |s, cx| {
                if s.stage_target
                    .as_ref()
                    .is_some_and(|target| !connected.iter().any(|d| d.uuid().is_ok_and(|id| id.to_string() == *target)))
                {
                    s.stage_target = None;
                }
                cx.emit(StoreEvent::Widgets);
            });
            sync(&store, main_window, cx)
        }
    });
    let windowed = cx.subscribe(store, move |store, event, cx| {
        if *event == StoreEvent::Windowed {
            sync(&store, main_window, cx);
        }
    });
    cx.set_global(SecondaryDesktops { windows: HashMap::new(), _subscriptions: vec![displays, windowed] });
    sync(store, main_window, cx);
}

/// Opens, moves and closes secondary windows to match the displays now connected.
fn sync(store: &Entity<Store>, main_window: AnyWindowHandle, cx: &mut App) {
    let desktop = !store.read(cx).state.windowed;
    // The full shell belongs on the primary display: when Windows makes another one primary, follow it. The secondary
    // windows below then swap places with it.
    if desktop && let Some(hwnd) = store.read(cx).hwnd {
        crate::win32::move_to_primary(hwnd);
    }
    let primary = cx.primary_display().map(|d| d.id());
    let wanted: Vec<(DisplayId, Bounds<gpui::Pixels>)> = if desktop {
        cx.displays().iter().filter(|d| Some(d.id()) != primary).map(|d| (d.id(), d.bounds())).collect()
    } else {
        Vec::new()
    };
    let mut windows = std::mem::take(&mut cx.global_mut::<SecondaryDesktops>().windows);
    // A display whose bounds changed (resolution, arrangement) gets a fresh window in the right place.
    let current: Vec<DisplayId> = windows
        .iter()
        .filter(|(id, (bounds, _))| wanted.iter().any(|(w, b)| w == *id && b == bounds))
        .map(|(id, _)| *id)
        .collect();
    let ids: Vec<DisplayId> = wanted.iter().map(|(id, _)| *id).collect();
    let (to_open, _) = plan(&ids, &current);
    let stale: Vec<DisplayId> = windows.keys().copied().filter(|id| !current.contains(id)).collect();
    for id in stale {
        if let Some((_, handle)) = windows.remove(&id) {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }
    for id in to_open {
        let Some(&(_, bounds)) = wanted.iter().find(|(w, _)| *w == id) else { continue };
        let store = store.clone();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Fullscreen(bounds)),
            display_id: Some(id),
            titlebar: None,
            focus: false,
            kind: WindowKind::Normal,
            is_movable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Opaque,
            app_id: Some("helios-gpui-shell".into()),
            ..Default::default()
        };
        let opened = cx.open_window(options, move |window, cx| {
            if let Some(hwnd) = crate::win32::hwnd_of(window) {
                crate::win32::style_shell_window_only(hwnd, true);
                crate::zorder::pin_to_bottom(hwnd);
            }
            cx.new(|cx| SecondaryDesktop::new(store, main_window, window, cx))
        });
        match opened {
            Ok(handle) => {
                windows.insert(id, (bounds, handle.into()));
            }
            Err(error) => eprintln!("helios-gpui-shell: cannot open the desktop on a secondary display: {error}"),
        }
    }
    cx.global_mut::<SecondaryDesktops>().windows = windows;
}

/// Secondary surfaces share the app inventory and use their own display layout.
pub struct SecondaryDesktop {
    menu: Option<MenuState>,
    wallpaper: Entity<Wallpaper>,
    store: Entity<Store>,
    bar: Entity<crate::views::top_bar::TopBar>,
    dock: Entity<crate::views::dock::Dock>,
    _subscriptions: Vec<Subscription>,
}

impl SecondaryDesktop {
    fn new(store: Entity<Store>, main_window: AnyWindowHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            menu: None,
            wallpaper: cx.new(|cx| Wallpaper::new(store.clone(), cx)),
            bar: cx.new(|cx| crate::views::top_bar::TopBar::new(store.clone(), main_window, window, cx)),
            dock: cx.new(|cx| crate::views::dock::Dock::new(store.clone(), window, cx)),
            _subscriptions: vec![
                cx.subscribe(&store, |_, _, event, cx| {
                    if *event == StoreEvent::Widgets {
                        cx.notify()
                    }
                }),
                cx.observe_global::<crate::theme::ThemeGlobal>(|_, cx| cx.notify()),
            ],
            store,
        }
    }
}

impl Render for SecondaryDesktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = self.menu.as_ref().map(|m| {
            let owner = cx.entity().downgrade();
            let store = self.store.clone();
            let target = crate::views::stage::display_key(window, cx);
            let edit = MenuItem::new("Edit Desktop", move |_, cx| {
                store.update(cx, |s, cx| {
                    if let Some(hwnd) = s.hwnd {
                        crate::win32::bring_forward(hwnd);
                    }
                    s.set_editing_widgets(true, cx);
                    s.stage_target = Some(target.clone());
                    cx.emit(StoreEvent::Widgets);
                });
            });
            render_menu(
                &crate::theme::theme(cx),
                "display-menu",
                "Desktop",
                m,
                vec![edit],
                window,
                move |window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        if let Some(menu) = this.menu.take() {
                            menu.restore_focus(window, cx);
                        }
                        cx.notify();
                    });
                },
            )
        });
        div()
            .size_full()
            .child(div().size_full().child(self.wallpaper.clone()).on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    window.prevent_default();
                    this.menu = Some(MenuState::open(event.position, window, cx));
                    cx.notify();
                }),
            ))
            .children(crate::views::stage::surfaces(
                crate::views::stage::layout(&self.store, window, cx),
                &crate::theme::theme(cx),
                &self.bar,
                &self.dock,
            ))
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::plan;

    #[test]
    fn opens_new_displays_and_closes_departed_ones() {
        let (open, close) = plan(&[2, 3], &[1, 2]);
        assert_eq!(open, vec![3]);
        assert_eq!(close, vec![1]);
        let (open, close) = plan::<u32>(&[], &[4]);
        assert!(open.is_empty());
        assert_eq!(close, vec![4]);
    }
}
