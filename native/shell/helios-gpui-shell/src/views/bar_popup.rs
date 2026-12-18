//! Keep the desktop at HWND_BOTTOM. Give only the open dropdown a topmost input region.
use crate::{theme, win32};
use gpui::{
    AnyElement, AnyWindowHandle, Context, Entity, FocusHandle, ScrollHandle, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, prelude::*,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub(super) trait Panel: Sized + 'static {
    const ROOT_TAB_TRAVERSAL: bool = false;

    fn active(&self) -> Option<(&ScrollHandle, &FocusHandle)>;
    fn dismiss(&mut self, cx: &mut Context<Self>);
    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement;
}

struct Popup<T> {
    owner: Entity<T>,
    region: Option<[i32; 4]>,
    _subscriptions: Vec<Subscription>,
}

pub(super) fn watch<T: Panel>(desktop: AnyWindowHandle, cx: &mut Context<T>) -> Subscription {
    // A diagnostic launch may have already requested a panel before observers attached.
    cx.notify();
    let mut showing = false;
    cx.observe_self(move |panel, cx| {
        let open = panel.active().is_some();
        if std::mem::replace(&mut showing, open) || !open {
            return;
        }
        let owner = cx.entity();
        cx.defer(move |cx| {
            let Some((_, focus)) = owner.read(cx).active() else { return };
            let focus = focus.clone();
            let Ok(bounds) = desktop.update(cx, |_, window, _| window.bounds()) else { return };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: WindowKind::PopUp,
                titlebar: None,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let result = cx.open_window(options, |window, cx| {
                window.focus(&focus, cx);
                if let Some(hwnd) = win32::hwnd_of(window) {
                    // Start with an empty region until the anchored panel has been laid out.
                    super::edge_dock::set_region(hwnd, &[]);
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                        );
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                cx.new(|cx: &mut Context<Popup<T>>| {
                    let subscriptions = vec![
                        cx.observe(&owner, |_, _, cx| cx.notify()),
                        cx.observe_window_activation(window, |this, window, cx| {
                            if !window.is_window_active() {
                                this.owner.update(cx, T::dismiss);
                            }
                        }),
                    ];
                    Popup { owner: owner.clone(), region: None, _subscriptions: subscriptions }
                })
            });
            if let Err(error) = result {
                eprintln!("Could not open top bar popup: {error}");
                owner.update(cx, T::dismiss);
            }
        });
    })
}

impl<T: Panel> Render for Popup<T> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.owner.read(cx).active().is_none() {
            window.remove_window();
            return div().into_any_element();
        }
        cx.on_next_frame(window, |this, window, cx| {
            let Some((scroll, _)) = this.owner.read(cx).active() else { return };
            let b = scroll.bounds();
            let Some(hwnd) = win32::hwnd_of(window) else { return };
            let Some((x, y)) = win32::to_screen(window, b.origin) else { return };
            let mut frame = Default::default();
            // The native frame includes invisible borders outside GPUI's client area.
            if unsafe { GetWindowRect(hwnd, &mut frame) }.is_err() {
                return;
            }
            let (left, top) = (x - frame.left, y - frame.top);
            let physical = |v: gpui::Pixels| (f32::from(v) * window.scale_factor()).ceil() as i32;
            let rect = [left, top, left + physical(b.size.width), top + physical(b.size.height)];
            if this.region != Some(rect) && super::edge_dock::set_region(hwnd, &[rect]) {
                this.region = Some(rect);
            }
        });
        let t = theme::theme(cx);
        theme::ui_text(&t)
            .size_full()
            .when(T::ROOT_TAB_TRAVERSAL, |root| {
                root.on_key_down(|event, window, cx| {
                    if event.keystroke.key == "tab" {
                        cx.stop_propagation();
                        if event.keystroke.modifiers.shift {
                            window.focus_prev(cx);
                        } else {
                            window.focus_next(cx);
                        }
                    }
                })
            })
            .child(self.owner.update(cx, |v, cx| v.body(window, cx)))
            .into_any_element()
    }
}
