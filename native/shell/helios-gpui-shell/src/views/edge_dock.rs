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

pub(super) fn set_region(hwnd: windows::Win32::Foundation::HWND, bounds: &[[i32; 4]]) -> bool {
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

pub fn watch_edge(store: Entity<Store>, desktop: WindowHandle<super::HomeView>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut popup: Option<WindowHandle<Reveal>> = None;
        let mut parked: Option<WindowHandle<Reveal>> = None;
        let mut geometry = None;
        let mut last_inside = Instant::now();
        let mut near_until = Instant::now();
        let mut previous = None;
        loop {
            let active = popup.is_some() || cx.update(|cx| store.read(cx).takeover_phase == Phase::Active);
            let delay = if !active {
                500
            } else if Instant::now() < near_until {
                16
            } else {
                50
            };
            cx.background_executor().timer(Duration::from_millis(delay)).await;
            cx.update(|cx| {
                if (store.read(cx).takeover_phase != Phase::Active || last_inside.elapsed() > Duration::from_secs(30))
                    && let Some(handle) = parked.take()
                {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                let s = store.read(cx);
                if s.takeover_phase != Phase::Active && popup.is_none() {
                    return;
                }
                let Some(shell) = s.hwnd else { return };
                let mut pt = POINT::default();
                // SAFETY: primary display metrics and a stack-owned cursor position.
                let (w, h) = unsafe {
                    if GetCursorPos(&mut pt).is_err() {
                        return;
                    }
                    (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
                };
                let now = Instant::now();
                if previous != Some((pt.x, pt.y)) && (0..w).contains(&pt.x) && (h - 160..h).contains(&pt.y) {
                    near_until = now + Duration::from_millis(500);
                }
                previous = Some((pt.x, pt.y));
                let touched = edge::bottom_touch(pt.x, pt.y, w, h);
                if !touched && popup.is_none() {
                    return;
                }
                let eligible = s.takeover_phase == Phase::Active
                    && !crate::session::hidden()
                    && s.drawer.is_none()
                    && !s.palette_open;
                if let Some(handle) = popup {
                    let closed = handle
                        .update(cx, |view, window, cx| {
                            let Some(hwnd) = win32::hwnd_of(window) else {
                                window.remove_window();
                                return true;
                            };
                            let scale = window.scale_factor();
                            let physical = |v: gpui::Pixels| (f32::from(v) * scale).round() as i32;
                            // GPUI measures from the client area. SetWindowRgn includes the
                            // invisible resize frame, which can crop the rightmost label.
                            let mut origin = POINT::default();
                            let mut frame = windows::Win32::Foundation::RECT::default();
                            unsafe {
                                if !windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut origin).as_bool()
                                    || GetWindowRect(hwnd, &mut frame).is_err()
                                {
                                    return false;
                                }
                            }
                            let dx = origin.x - frame.left;
                            let dy = origin.y - frame.top;
                            let bounds: Vec<_> = view
                                .dock
                                .read(cx)
                                .input_bounds()
                                .into_iter()
                                .chain(super::widgets::tooltip_bounds(window))
                                .map(|b| {
                                    [
                                        dx + physical(b.left()),
                                        dy + physical(b.top()),
                                        dx + physical(b.right()),
                                        dy + physical(b.bottom()),
                                    ]
                                })
                                .collect();
                            if bounds != view.region && set_region(hwnd, &bounds) {
                                view.region = bounds;
                            }
                            // SAFETY: hit testing respects the host's native region.
                            let inside = unsafe { WindowFromPoint(pt) == hwnd }
                                || view.region.first().is_some_and(|&slab| {
                                    edge::approaching_dock(
                                        pt.x,
                                        pt.y,
                                        w,
                                        h,
                                        [
                                            frame.left + slab[0],
                                            frame.top + slab[1],
                                            frame.left + slab[2],
                                            frame.top + slab[3],
                                        ],
                                    )
                                });
                            if eligible && !view.region.is_empty() && (touched || inside) {
                                last_inside = now;
                            }
                            let closing = !eligible || now.duration_since(last_inside) > Duration::from_millis(550);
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
                                // Keep the GPU host warm briefly, without an input region or
                                // live previews. A fresh Dock resets menus and hover on reuse.
                                unsafe {
                                    let _ = ShowWindow(hwnd, SW_HIDE);
                                }
                                set_region(hwnd, &[]);
                                view.region.clear();
                                view.dock.update(cx, |dock, cx| dock.dismiss(cx));
                                parked = Some(handle);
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
                // Borderless and snapped windows can cover the dock without being maximized.
                // Hit test the measured slab at the pointer's x-coordinate before showing the host.
                let Ok(covered) = desktop.update(cx, |home, window, cx| {
                    let slab = home.dock.read(cx).slab_bounds();
                    let Some((left, y)) = win32::to_screen(window, gpui::point(slab.left(), slab.center().y)) else {
                        return false;
                    };
                    let width = (f32::from(slab.size.width) * window.scale_factor()).round() as i32;
                    if !(left..left + width).contains(&pt.x) {
                        return false;
                    }
                    // SAFETY: reads the window and owning process at a screen point.
                    unsafe {
                        let hit = WindowFromPoint(POINT { x: pt.x, y });
                        let mut pid = 0;
                        !hit.is_invalid()
                            && GetWindowThreadProcessId(hit, Some(&mut pid)) != 0
                            && pid != std::process::id()
                    }
                }) else {
                    return;
                };
                if !covered {
                    return;
                }
                last_inside = now;
                if win32::desktop_occluded(shell) {
                    store.update(cx, Store::refresh_windows_now);
                }
                let s = store.read(cx);
                let width = 360. + 52. * s.dock.len() as f32 + 24. * s.workspaces.len() as f32;
                let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(shell) } as f32 / 96.;
                let current = Some((w, h, width, scale));
                if let Some(handle) = parked.take() {
                    let reused = handle.update(cx, |view, window, cx| {
                        if geometry == current
                            && let Some(hwnd) = win32::hwnd_of(window)
                        {
                            view.dock = cx.new(|cx| Dock::new(store.clone(), window, cx));
                            view.closing = false;
                            view.slide.retarget(1., Duration::from_millis(160), win32::animations_enabled(), now);
                            unsafe {
                                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                            }
                            cx.notify();
                            return true;
                        }
                        window.remove_window();
                        false
                    });
                    if reused.unwrap_or(false) {
                        popup = Some(handle);
                        return;
                    }
                }
                geometry = current;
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
