//! Every monitor gets the Helios desktop, not only the primary one. The primary display carries the full shell (top
//! bar, icons, widgets, dock); every other display gets a wallpaper window of its own, at the bottom of the z-order
//! and never activated, so a secondary monitor shows the same sky (or the Windows wallpaper) instead of Explorer's
//! desktop. Displays that come and go (a dock, a projector, a TV for couch play) are followed through GPUI's display
//! notifications, and when Windows makes another display primary the full shell moves there. In a window
//! (`--windowed`, F11) the shell is an app, and the extra windows close.

use std::collections::HashMap;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, DisplayId, Entity, IntoElement, ParentElement, Render, Styled,
    Subscription, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div,
};

use crate::store::{Store, StoreEvent};
use crate::views::Wallpaper;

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
pub fn start(store: &Entity<Store>, cx: &mut App) {
    let displays = cx.observe_displays({
        let store = store.clone();
        move |_, cx| sync(&store, cx)
    });
    let windowed = cx.subscribe(store, |store, event, cx| {
        if *event == StoreEvent::Windowed {
            sync(&store, cx);
        }
    });
    cx.set_global(SecondaryDesktops { windows: HashMap::new(), _subscriptions: vec![displays, windowed] });
    sync(store, cx);
}

/// Opens, moves and closes secondary windows to match the displays now connected.
pub fn sync(store: &Entity<Store>, cx: &mut App) {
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
            cx.new(|cx| SecondaryDesktop::new(store, cx))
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

/// A secondary display's desktop: the wallpaper alone.
pub struct SecondaryDesktop {
    wallpaper: Entity<Wallpaper>,
}

impl SecondaryDesktop {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self { wallpaper: cx.new(|cx| Wallpaper::new(store, cx)) }
    }
}

impl Render for SecondaryDesktop {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.wallpaper.clone())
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
