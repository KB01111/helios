//! A temporary non-activating host keeps the full wallpaper window at HWND_BOTTOM.
use super::dock::Dock;
use crate::{edge, glide::Glide, store::Store, takeover::Phase, win32};
use gpui::{
    App, Bounds, Context, Entity, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, prelude::*, px, size,
};
use std::time::{Duration, Instant};
use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::*};

struct Reveal {
    dock: Entity<Dock>,
    slide: Glide,
    closing: bool,
    region: Vec<[i32; 4]>,
}

fn set_region(hwnd: windows::Win32::Foundation::HWND, bounds: &[[i32; 4]]) -> bool {
    use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, RGN_OR, SetWindowRgn};
    // SAFETY: Windows owns the combined region only after SetWindowRgn succeeds.
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        if region.is_invalid() {
            return false;
        }
        for &[x, y, right, bottom] in bounds {
            let part = CreateRectRgn(x, y, right, bottom);
            let _ = CombineRgn(Some(region), Some(region), Some(part), RGN_OR);
            let _ = DeleteObject(part.into());
        }
        if SetWindowRgn(hwnd, Some(region), true) == 0 {
            let _ = DeleteObject(region.into());
            return false;
        }
        true
    }
}

impl Render for Reveal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::theme::bar_theme(cx);
        let height = t.metrics.dock_height;
        let (amount, moving) = self.slide.sample(Instant::now());
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        div().size_full().relative().child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(t.metrics.dock_bottom_margin - (1. - amount) * (height + t.metrics.dock_bottom_margin)))
                .h(px(height))
                .flex()
                .justify_center()
                .child(self.dock.clone()),
        )
    }
}

pub fn watch_edge(store: Entity<Store>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut popup: Option<WindowHandle<Reveal>> = None;
        let mut last_inside = Instant::now();
        loop {
            let active = popup.is_some() || cx.update(|cx| store.read(cx).takeover_phase == Phase::Active);
            cx.background_executor().timer(Duration::from_millis(if active { 50 } else { 500 })).await;
            cx.update(|cx| {
                let s = store.read(cx);
                if s.takeover_phase != Phase::Active && popup.is_none() {
                    return;
                }
                let Some(shell) = s.hwnd else { return };
                let mut pt = POINT::default();
                // SAFETY: primary display metrics and a stack-owned cursor position.
                let (w, h, maximized) = unsafe {
                    if GetCursorPos(&mut pt).is_err() {
                        return;
                    }
                    (
                        GetSystemMetrics(SM_CXSCREEN),
                        GetSystemMetrics(SM_CYSCREEN),
                        IsZoomed(GetForegroundWindow()).as_bool(),
                    )
                };
                let touched = edge::bottom_touch(pt.x, pt.y, w, h);
                if !touched && popup.is_none() {
                    return;
                }
                let eligible = s.takeover_phase == Phase::Active
                    && maximized
                    && win32::desktop_occluded(shell)
                    && s.drawer.is_none()
                    && !s.palette_open;
                let now = Instant::now();
                if let Some(handle) = popup {
                    let closed = handle
                        .update(cx, |view, window, cx| {
                            let Some(hwnd) = win32::hwnd_of(window) else {
                                window.remove_window();
                                return true;
                            };
                            let scale = window.scale_factor();
                            let physical = |v: gpui::Pixels| (f32::from(v) * scale).round() as i32;
                            let bounds: Vec<_> = view
                                .dock
                                .read(cx)
                                .input_bounds()
                                .into_iter()
                                .map(|b| {
                                    [physical(b.left()), physical(b.top()), physical(b.right()), physical(b.bottom())]
                                })
                                .collect();
                            if bounds != view.region && set_region(hwnd, &bounds) {
                                view.region = bounds;
                            }
                            // SAFETY: hit testing respects the host's native region.
                            let inside = unsafe { WindowFromPoint(pt) == hwnd };
                            if eligible && (touched || inside) {
                                last_inside = now;
                            }
                            let closing = !eligible || now.duration_since(last_inside) > Duration::from_millis(300);
                            if closing != view.closing {
                                view.closing = closing;
                                view.slide.retarget(
                                    if closing { 0. } else { 1. },
                                    Duration::from_millis(135),
                                    win32::animations_enabled(),
                                    now,
                                );
                                cx.notify();
                            }
                            if closing && !view.slide.sample(now).1 {
                                window.remove_window();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(true);
                    if closed {
                        popup = None;
                    }
                    return;
                }
                if !eligible {
                    return;
                }
                last_inside = now;
                store.update(cx, Store::refresh_windows_now);
                let s = store.read(cx);
                let width = 360. + 52. * s.dock.len() as f32 + 24. * s.workspaces.len() as f32;
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(336.)), cx))),
                    kind: WindowKind::PopUp,
                    show: false,
                    focus: false,
                    titlebar: None,
                    is_movable: false,
                    is_resizable: false,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                };
                popup = cx
                    .open_window(options, |window, cx| {
                        let scale = window.scale_factor();
                        let width = ((width * scale) as i32).min(w);
                        let height = (336. * scale) as i32;
                        if let Some(hwnd) = win32::hwnd_of(window) {
                            win32::set_no_activate(hwnd, true);
                            set_region(hwnd, &[]);
                            // SAFETY: position only this temporary host, without stealing focus.
                            unsafe {
                                let _ = SetWindowPos(
                                    hwnd,
                                    Some(HWND_TOPMOST),
                                    (w - width) / 2,
                                    h - height,
                                    width,
                                    height,
                                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                );
                            }
                        }
                        let dock = cx.new(|cx| Dock::new(store.clone(), window, cx));
                        let mut slide = Glide::at(0., now);
                        slide.retarget(1., Duration::from_millis(160), win32::animations_enabled(), now);
                        cx.new(|_| Reveal { dock, slide, closing: false, region: Vec::new() })
                    })
                    .ok();
            });
        }
    })
    .detach();
}
