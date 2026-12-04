//! Small shared pieces: tooltips, context menus and icon buttons.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, ElementId, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, anchored, deferred,
    div, px,
};
use helios_theme::Theme;

use super::{Action, Anchor};
use crate::theme::{glass_shadow, hsla, icon, theme};

/// A floating label above the pointer, shown after a short delay.
pub struct Tooltip(pub SharedString);

impl Render for Tooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(hsla(t.color.glass_elevated))
            .border_1()
            .border_color(hsla(t.color.hairline))
            .shadow(glass_shadow(&t))
            .text_size(px(12.))
            .text_color(hsla(t.color.text_primary))
            .child(self.0.clone())
    }
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

#[derive(Clone)]
pub struct MenuItem {
    pub label: SharedString,
    pub enabled: bool,
    pub action: Action,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>, action: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { label: label.into(), enabled: true, action: Rc::new(action) }
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

pub struct MenuState {
    anchor: Anchor,
    focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    selected: Rc<Cell<Option<usize>>>,
}

impl MenuState {
    pub fn open(anchor: Anchor, window: &mut Window, cx: &mut App) -> Self {
        let menu = Self {
            anchor,
            focus: cx.focus_handle(),
            previous_focus: window.focused(cx),
            selected: Rc::new(Cell::new(None)),
        };
        window.focus(&menu.focus, cx);
        menu
    }

    pub fn restore_focus(&self, window: &mut Window, cx: &mut App) {
        if self.focus.is_focused(window) {
            if let Some(previous) = &self.previous_focus {
                window.focus(previous, cx);
            } else {
                window.blur(cx);
            }
        }
    }
}

/// A context menu drawn above everything else. Choosing an item, Escape, or clicking outside closes it.
pub fn render_menu(
    t: &Theme,
    id: impl Into<ElementId>,
    menu: &MenuState,
    items: Vec<MenuItem>,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let close = Rc::new(close);
    let enabled: Vec<_> = items.iter().enumerate().filter(|(_, item)| item.enabled).map(|(i, _)| i).collect();
    let selected = menu.selected.get().filter(|index| enabled.contains(index)).or_else(|| enabled.first().copied());
    menu.selected.set(selected);
    let selection = menu.selected.clone();
    let rows = items.iter().cloned().enumerate().map(|(index, item)| {
        let close = close.clone();
        div()
            .id(ElementId::NamedInteger(SharedString::from("menu-item"), index as u64))
            .h(px(32.))
            .px(px(12.))
            .flex()
            .items_center()
            .rounded(px(8.))
            .text_size(px(13.))
            .text_color(if item.enabled {
                hsla(t.color.text_primary)
            } else {
                hsla(t.color.text_secondary).opacity(0.6)
            })
            .when(item.enabled && selected == Some(index), |row| row.bg(hsla(t.color.accent).opacity(0.18)))
            .when_enabled(item.enabled, hsla(t.color.accent).opacity(0.22))
            .when(item.enabled, |row| {
                let action = item.action.clone();
                row.on_click(move |_, window, cx| {
                    close(window, cx);
                    action(window, cx);
                })
            })
            .child(item.label.clone())
    });
    let rows = rows.collect::<Vec<_>>();
    let outside = close.clone();
    let escape = close.clone();
    deferred(
        anchored().position(menu.anchor).snap_to_window_with_margin(px(8.)).child(
            div()
                .id(id)
                .track_focus(&menu.focus)
                .on_action(move |_: &crate::CloseOverlay, window, cx| {
                    cx.stop_propagation();
                    escape(window, cx);
                })
                .on_key_down(move |event, window, cx| {
                    match event.keystroke.key.as_str() {
                        key @ ("up" | "down") if !enabled.is_empty() => {
                            let current = selection.get().and_then(|i| enabled.iter().position(|&n| n == i));
                            let next = match (key, current) {
                                ("up", Some(i)) => (i + enabled.len() - 1) % enabled.len(),
                                ("down", Some(i)) => (i + 1) % enabled.len(),
                                ("up", None) => enabled.len() - 1,
                                _ => 0,
                            };
                            selection.set(Some(enabled[next]));
                            window.refresh();
                        }
                        "enter" => {
                            if let Some(item) = selection.get().and_then(|i| items.get(i)).filter(|i| i.enabled) {
                                close(window, cx);
                                (item.action)(window, cx);
                            }
                        }
                        _ => {}
                    }
                    cx.stop_propagation();
                })
                .occlude()
                .min_w(px(200.))
                .p(px(6.))
                .flex()
                .flex_col()
                .rounded(px(12.))
                .bg(hsla(t.color.glass_elevated).opacity(0.98))
                .border_1()
                .border_color(hsla(t.color.hairline))
                .shadow(glass_shadow(t))
                .font_weight(FontWeight::MEDIUM)
                .on_mouse_down_out(move |_, window, cx| outside(window, cx))
                .children(rows),
        ),
    )
    .with_priority(2)
    .into_any_element()
}

trait EnabledHover {
    fn when_enabled(self, enabled: bool, hover: gpui::Hsla) -> Self;
}

impl EnabledHover for gpui::Stateful<gpui::Div> {
    fn when_enabled(self, enabled: bool, hover: gpui::Hsla) -> Self {
        if enabled { self.cursor_pointer().hover(move |s| s.bg(hover)) } else { self }
    }
}

/// A round 36×36 icon button with a soft hover fill and a tooltip.
pub fn icon_button(
    t: &Theme,
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: &'static str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let hover_fill = hsla(t.color.accent).opacity(0.18);
    div()
        .id(id.into())
        .size(px(36.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_fill))
        .active(move |s| s.bg(hover_fill.opacity(0.4)))
        .tooltip(tooltip(label))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(icon(glyph, 17., hsla(t.color.text_body)))
}
