//! Small shared pieces: tooltips, context menus and icon buttons.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext, Context, ElementId, FocusHandle, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Render, Role, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Window,
    anchored, deferred, div, px,
};
use helios_theme::Theme;

use super::{Action, Anchor};
use crate::theme::{hsla, icon, popover_shadow, theme};

/// A floating label above the pointer, shown after a short delay.
pub struct Tooltip(SharedString, Rc<ScrollHandle>);

thread_local! {
    // The edge host clips to a native region. Keep only a weak reference so a
    // dismissed tooltip never leaves a transparent input target behind.
    static LABEL: std::cell::RefCell<Option<(gpui::WindowId, std::rc::Weak<ScrollHandle>)>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn tooltip_bounds(window: &Window) -> Option<gpui::Bounds<gpui::Pixels>> {
    LABEL.with_borrow(|label| {
        let (id, handle) = label.as_ref()?;
        if *id != window.window_handle().window_id() {
            return None;
        }
        Some(handle.upgrade()?.bounds())
    })
}

impl Render for Tooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        LABEL.set(Some((window.window_handle().window_id(), Rc::downgrade(&self.1))));
        div()
            .id("floating-tooltip")
            .track_scroll(&self.1)
            .px(px(8.))
            .py(px(4.))
            .rounded(px(t.metrics.control_radius))
            .bg(hsla(t.color.glass_elevated))
            .border_1()
            .border_color(hsla(t.color.hairline_hover))
            .shadow(popover_shadow(&t))
            .text_size(px(t.type_scale.label))
            .text_color(hsla(t.color.text_primary))
            .child(self.0.clone())
    }
}

pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone(), Rc::new(ScrollHandle::new()))).into()
}

#[derive(Clone)]
pub struct MenuItem {
    pub label: SharedString,
    glyph: Option<&'static str>,
    pub enabled: bool,
    pub action: Action,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>, action: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { label: label.into(), glyph: None, enabled: true, action: Rc::new(action) }
    }

    pub fn with_icon(mut self, glyph: &'static str) -> Self {
        self.glyph = Some(glyph);
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

pub struct MenuState {
    pub(super) progress: f32,
    anchor: Anchor,
    corner: gpui::Anchor,
    pub(super) focus: FocusHandle,
    previous_focus: Option<FocusHandle>,
    selected: Rc<Cell<Option<usize>>>,
    pub(super) scroll: ScrollHandle,
}

impl MenuState {
    pub fn open(anchor: Anchor, window: &mut Window, cx: &mut App) -> Self {
        let menu = Self::popup(anchor, cx);
        let menu = Self { previous_focus: window.focused(cx), ..menu };
        window.focus(&menu.focus, cx);
        menu
    }

    /// The popup host focuses this handle in its own window. Leave desktop focus intact.
    pub fn popup(anchor: Anchor, cx: &mut App) -> Self {
        Self {
            anchor,
            progress: 1.,
            corner: gpui::Anchor::TopLeft,
            focus: cx.focus_handle(),
            previous_focus: None,
            selected: Rc::new(Cell::new(None)),
            scroll: ScrollHandle::new(),
        }
    }

    pub fn above(mut self) -> Self {
        self.corner = gpui::Anchor::BottomRight;
        self
    }

    pub(super) fn left_of_anchor(mut self) -> Self {
        self.corner = gpui::Anchor::TopRight;
        self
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
/// `label` names the menu for screen readers ("Firefox options", "Power"): several surfaces share this one.
pub fn render_menu(
    t: &Theme,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    menu: &MenuState,
    items: Vec<MenuItem>,
    window: &Window,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let close = Rc::new(close);
    let enabled: Vec<_> = items.iter().enumerate().filter(|(_, item)| item.enabled).map(|(i, _)| i).collect();
    let selected = menu.selected.get().filter(|index| enabled.contains(index)).or_else(|| enabled.first().copied());
    menu.selected.set(selected);
    let selection = menu.selected.clone();
    let bring_into_view = menu.scroll.clone();
    let available = window.viewport_size();
    let max_height = (available.height - px(16.)).max(px(0.));
    let max_width = (available.width - px(16.)).clamp(px(0.), px(480.));
    let count = items.len();
    let rows = items.iter().cloned().enumerate().map(|(index, item)| {
        let close = close.clone();
        div()
            .id(ElementId::NamedInteger(SharedString::from("menu-item"), index as u64))
            .role(Role::MenuItem)
            .aria_label(item.label.clone())
            .aria_position_in_set(index + 1)
            .aria_size_of_set(count)
            .when(!item.enabled, |row| row.aria_description("Unavailable"))
            // The menu keeps keyboard focus; the highlighted row is what a screen reader announces.
            .when(item.enabled && selected == Some(index), |row| row.aria_active_descendant())
            .h(px(28.0_f32.max(t.type_scale.body * 1.35 + 8.)))
            .flex_none()
            .px(px(10.))
            .flex()
            .items_center()
            .rounded(px(t.metrics.control_radius))
            .text_size(px(t.type_scale.body))
            .text_color(if item.enabled {
                hsla(t.color.text_primary)
            } else {
                hsla(t.color.text_secondary).opacity(0.6)
            })
            .border_1()
            .border_color(gpui::transparent_black())
            .when(item.enabled && selected == Some(index), |row| {
                row.bg(hsla(t.color.accent).opacity(0.18)).border_color(hsla(t.color.accent_bright))
            })
            .when_enabled(item.enabled, hsla(t.color.accent).opacity(0.22))
            .when(item.enabled, |row| {
                let action = item.action.clone();
                row.on_click(move |_, window, cx| {
                    close(window, cx);
                    action(window, cx);
                })
            })
            .when_some(item.glyph, |row, symbol| row.gap(px(9.)).child(icon(symbol, 15., hsla(t.color.text_body))))
            .child(div().min_w_0().truncate().child(item.label.clone()))
    });
    let rows = rows.collect::<Vec<_>>();
    let outside = close.clone();
    let escape = close.clone();
    let escape_key = close.clone();
    deferred(
        anchored().anchor(menu.corner).position(menu.anchor).snap_to_window_with_margin(px(8.)).child(
            div()
                .id(id)
                .relative()
                .top(px(-8. * (1. - menu.progress)))
                .opacity(if t.color.glass_elevated.alpha() < 1. { menu.progress } else { 1. })
                .role(Role::Menu)
                .aria_label(label)
                .track_focus(&menu.focus)
                .on_action(move |_: &crate::CloseOverlay, window, cx| {
                    cx.stop_propagation();
                    escape(window, cx);
                })
                .on_key_down(move |event, window, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => {
                            escape_key(window, cx);
                        }
                        key @ ("up" | "down" | "home" | "end") => {
                            if let Some(next) = menu_step(key, selection.get(), &enabled) {
                                selection.set(Some(next));
                                bring_into_view.scroll_to_item(next);
                                window.refresh();
                            }
                        }
                        "enter" | "space" => {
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
                .min_w(px(196.).min(max_width))
                .max_w(max_width)
                .max_h(max_height)
                .overflow_y_scroll()
                .track_scroll(&menu.scroll)
                .p(px(5.))
                .flex()
                .flex_col()
                .rounded(px(t.metrics.popover_radius - 4.))
                .bg(hsla(t.color.glass_elevated))
                .border_1()
                .border_color(hsla(t.color.hairline_hover))
                .shadow(popover_shadow(t))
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

/// Arrow, Home and End keys in a menu: the next enabled item index, wrapping at the ends.
fn menu_step(key: &str, current: Option<usize>, enabled: &[usize]) -> Option<usize> {
    if enabled.is_empty() {
        return None;
    }
    let pos = current.and_then(|index| enabled.iter().position(|&n| n == index));
    let next = match (key, pos) {
        ("up", Some(i)) => (i + enabled.len() - 1) % enabled.len(),
        ("down", Some(i)) => (i + 1) % enabled.len(),
        ("up" | "end", _) => enabled.len() - 1,
        ("down" | "home", _) => 0,
        _ => return None,
    };
    Some(enabled[next])
}

/// Arrow keys in a tab list (the mode tabs): the index to select after `key`, or `None` for any other key. Wraps.
pub fn tab_step(key: &str, current: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "left" | "up" => Some((current + count - 1) % count),
        "right" | "down" => Some((current + 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

/// [`tab_step`] for a key press in a tab list: modified keys (Ctrl+Right and the like) belong to someone else.
pub fn tab_key(keystroke: &gpui::Keystroke, current: usize, count: usize) -> Option<usize> {
    let modifiers = &keystroke.modifiers;
    if modifiers.control || modifiers.alt || modifiers.shift || modifiers.platform {
        return None;
    }
    tab_step(&keystroke.key, current, count)
}

/// A 28×28 icon button with the control radius, a faint hover fill and a tooltip. A tab stop: Enter and Space press
/// it once focused.
pub fn icon_button(
    t: &Theme,
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: impl Into<SharedString>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let hover_fill = gpui::white().opacity(0.08);
    let label = label.into();
    div()
        .id(id.into())
        .role(Role::Button)
        .aria_label(label.clone())
        .tab_index(0)
        // The 1px border is always there (transparent) so the focus ring only recolours it and nothing shifts.
        .border_1()
        .border_color(gpui::transparent_black())
        .focus_visible({
            let ring = hsla(t.color.accent_bright);
            move |s| s.border_color(ring)
        })
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.metrics.control_radius))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_fill))
        .active(move |s| s.bg(hover_fill.opacity(0.4)))
        .tooltip(tooltip(label))
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(icon(glyph, 15., hsla(t.color.text_body)))
}

#[cfg(test)]
mod tests {
    use super::{menu_step, tab_key, tab_step};
    use gpui::Keystroke;

    #[test]
    fn menu_navigation_skips_disabled_items_and_supports_home_and_end() {
        let enabled = [1, 3, 4];
        assert_eq!(menu_step("down", Some(1), &enabled), Some(3));
        assert_eq!(menu_step("down", Some(4), &enabled), Some(1));
        assert_eq!(menu_step("up", Some(1), &enabled), Some(4));
        assert_eq!(menu_step("home", Some(3), &enabled), Some(1));
        assert_eq!(menu_step("end", Some(1), &enabled), Some(4));
        assert_eq!(menu_step("down", None, &enabled), Some(1));
        assert_eq!(menu_step("up", None, &enabled), Some(4));
        assert_eq!(menu_step("down", None, &[]), None);
    }

    #[test]
    fn arrow_keys_move_through_the_tabs_and_wrap() {
        assert_eq!(tab_step("right", 0, 3), Some(1));
        assert_eq!(tab_step("right", 2, 3), Some(0));
        assert_eq!(tab_step("left", 0, 3), Some(2));
        assert_eq!(tab_step("down", 0, 3), Some(1), "Down moves like Right");
        assert_eq!(tab_step("up", 0, 3), Some(2), "Up moves like Left");
        assert_eq!(tab_step("home", 2, 3), Some(0));
        assert_eq!(tab_step("end", 0, 3), Some(2));
        assert_eq!(tab_step("enter", 1, 3), None, "Enter presses the focused tab instead");
        assert_eq!(tab_step("right", 0, 0), None);
    }

    #[test]
    fn a_modified_arrow_is_left_to_others() {
        let key = |source| Keystroke::parse(source).unwrap();
        assert_eq!(tab_key(&key("right"), 0, 3), Some(1));
        assert_eq!(tab_key(&key("end"), 0, 3), Some(2));
        for chord in ["ctrl-right", "alt-right", "shift-right", "win-right"] {
            assert_eq!(tab_key(&key(chord), 0, 3), None, "{chord}");
        }
    }
}
