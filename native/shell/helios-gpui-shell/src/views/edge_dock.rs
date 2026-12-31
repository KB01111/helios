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
    layout: crate::stage::Layout,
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
        let now = Instant::now();
        if !win32::animations_enabled() {
            self.slide.settle(now);
        }
        let (amount, moving) = self.slide.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let gap = self.layout.dock.gap(&t.metrics);
        div().size_full().relative().child(
            super::stage::strip(
                self.layout.dock_edge,
                self.layout.bounds(&t.metrics).0,
                gap - (1. - amount) * (height + gap),
                height,
            )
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
                // The native child owns the visual dock only after its readiness is confirmed.
                // Close any live reveal immediately; do not animate a competing app rail.
                if crate::pixelperch::native_dock_active(cx) {
                    if let Some(handle) = popup.take() {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    if let Some(handle) = parked.take() {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    return;
                }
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
                let layout = s.state.stage.layout(&s.stage_display);
                let side = layout.dock_edge;
                let (x, y, width, height) = side.bottom_coordinates(pt.x, pt.y, w, h);
                if previous != Some((pt.x, pt.y)) && (0..width).contains(&x) && (height - 160..height).contains(&y) {
                    near_until = now + Duration::from_millis(500);
                }
                previous = Some((pt.x, pt.y));
                let touched = edge::bottom_touch(x, y, width, height);
                if !touched && popup.is_none() {
                    return;
                }
                let eligible = !s.smooth
                    && s.takeover_phase == Phase::Active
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
                                    let (a, b, _, _) =
                                        side.bottom_coordinates(frame.left + slab[0], frame.top + slab[1], w, h);
                                    let (c, d, _, _) = side.bottom_coordinates(
                                        frame.left + slab[2] - 1,
                                        frame.top + slab[3] - 1,
                                        w,
                                        h,
                                    );
                                    edge::approaching_dock(
                                        x,
                                        y,
                                        width,
                                        height,
                                        [a.min(c), b.min(d), a.max(c) + 1, b.max(d) + 1],
                                    )
                                });
                            if eligible && !view.region.is_empty() && (touched || inside) {
                                last_inside = now;
                            }
                            let closing = !eligible
                                || view.layout != layout
                                || now.duration_since(last_inside) > Duration::from_millis(550);
                            if closing != view.closing {
                                view.closing = closing;
                                view.slide.spring_to(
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
                let occluded = win32::desktop_occluded(shell);
                let Ok(covered) = desktop.update(cx, |home, window, cx| {
                    if occluded {
                        return true;
                    }
                    let slab = home.dock.read(cx).slab_bounds();
                    let Some((left, top)) = win32::to_screen(window, slab.origin) else { return false };
                    let Some((right, bottom)) = win32::to_screen(window, gpui::point(slab.right(), slab.bottom()))
                    else {
                        return false;
                    };
                    let (x, y) = if side.vertical() {
                        if !(top..bottom).contains(&pt.y) {
                            return false;
                        }
                        ((left + right) / 2, pt.y)
                    } else {
                        if !(left..right).contains(&pt.x) {
                            return false;
                        }
                        (pt.x, (top + bottom) / 2)
                    };
                    // SAFETY: reads the window and owning process at a screen point.
                    unsafe {
                        let hit = WindowFromPoint(POINT { x, y });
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
                if occluded {
                    store.update(cx, Store::refresh_windows_now);
                }
                let scale = unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(shell) } as f32 / 96.;
                let current = Some((w, h, layout, scale));
                let depth = (336. * scale) as i32;
                let (width, height) = if side.vertical() { (depth.min(w), h) } else { (w, depth.min(h)) };
                if let Some(handle) = parked.take() {
                    let reused = handle.update(cx, |view, window, cx| {
                        if geometry == current
                            && let Some(hwnd) = win32::hwnd_of(window)
                        {
                            view.dock = cx.new(|cx| Dock::new(store.clone(), window, cx));
                            view.closing = false;
                            view.slide.spring_to(1., crate::glide::SNAPPY_SPRING, win32::animations_enabled(), now);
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
                    window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(width as f32 / scale), px(height as f32 / scale)),
                        cx,
                    ))),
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
                        if let Some(hwnd) = win32::hwnd_of(window) {
                            win32::set_no_activate(hwnd, true);
                            set_region(hwnd, &[]);
                            // SAFETY: position only this temporary host, without stealing focus.
                            unsafe {
                                let _ = SetWindowPos(
                                    hwnd,
                                    Some(HWND_TOPMOST),
                                    if side == crate::stage::Edge::Right { w - width } else { 0 },
                                    if side == crate::stage::Edge::Bottom { h - height } else { 0 },
                                    width,
                                    height,
                                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                );
                            }
                        }
                        let dock = cx.new(|cx| Dock::new(store.clone(), window, cx));
                        let mut slide = Glide::at(0., now);
                        slide.spring_to(1., crate::glide::SNAPPY_SPRING, win32::animations_enabled(), now);
                        cx.new(|_| Reveal { layout, dock, slide, closing: false, region: Vec::new() })
                    })
                    .ok();
            });
        }
    })
    .detach();
}
