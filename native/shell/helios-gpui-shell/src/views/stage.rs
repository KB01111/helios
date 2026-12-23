use super::*;
use crate::stage::{Bar, Change, Dock, Edge, Insets, Layout, Surface};
use gpui::{StatefulInteractiveElement, prelude::FluentBuilder};

pub(crate) fn display_key(window: &Window, cx: &App) -> String {
    window.display(cx).and_then(|d| d.uuid().ok()).map(|u| u.to_string()).unwrap_or_default()
}
pub(crate) fn layout(store: &Entity<Store>, window: &Window, cx: &App) -> Layout {
    store.read(cx).state.stage.layout(&display_key(window, cx))
}
pub(super) fn strip(edge: Edge, mut insets: Insets, gap: f32, depth: f32) -> gpui::Div {
    *insets.edge(edge) += gap;
    let d = div().absolute().flex().justify_center();
    match edge {
        Edge::Top | Edge::Bottom => d
            .left(px(insets.left))
            .right(px(insets.right))
            .h(px(depth))
            .map(|d| if edge == Edge::Top { d.top(px(insets.top)) } else { d.bottom(px(insets.bottom)) }),
        Edge::Left | Edge::Right => d
            .flex_col()
            .top(px(insets.top))
            .bottom(px(insets.bottom))
            .w(px(depth))
            .map(|d| if edge == Edge::Left { d.left(px(insets.left)) } else { d.right(px(insets.right)) }),
    }
}
pub(crate) fn surfaces(
    l: Layout,
    t: &Theme,
    bar: &Entity<top_bar::TopBar>,
    dock: &Entity<dock::Dock>,
) -> [gpui::Div; 2] {
    let m = &t.metrics;
    [
        strip(l.bar_edge, Insets::default(), 0., l.bar.thickness(m, l.bar_edge))
            .child(AnyView::from(bar.clone()).cached(full())),
        strip(l.dock_edge, l.bounds(m).0, l.dock.gap(m), m.dock_height)
            .child(AnyView::from(dock.clone()).cached(full())),
    ]
}

pub(super) struct Editor {
    store: Entity<Store>,
    widgets: Entity<desktop::DesktopCanvas>,
    motion: PageMotion,
}

impl Editor {
    pub(super) fn new(store: Entity<Store>, widgets: Entity<desktop::DesktopCanvas>) -> Self {
        Self { store, widgets, motion: PageMotion::new(0) }
    }
    pub(super) fn enter(&mut self, cx: &mut Context<Self>) {
        self.motion.enter(12.);
        cx.notify();
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (lift, opacity) = self.motion.sample(window, cx);
        let t = &theme(cx);
        let state = self.store.read(cx);
        let monitors: Vec<_> =
            cx.displays().iter().filter_map(|d| d.uuid().ok().map(|u| (u.to_string(), d.bounds().size))).collect();
        let target = state.stage_target.as_ref().unwrap_or(&state.stage_display);
        let l = state.state.stage.layout(target);
        let custom = state.state.stage.widgets(target).is_some();
        let button = |id: String, label: String, active: bool, change: Change| {
            let store = self.store.clone();
            let accent = hsla(t.color.accent_bright);
            crate::theme::chip(t)
                .id(SharedString::from(id.clone()))
                .role(gpui::Role::Button)
                .aria_label(id)
                .aria_selected(active)
                .tab_index(0)
                .cursor_pointer()
                .hover(crate::theme::chip_hover(t))
                .focus_visible(move |s| s.border_color(accent))
                .when(active, |s| s.bg(accent.opacity(0.18)).border_color(accent).text_color(accent))
                .on_click(move |_, _, cx| store.update(cx, |s, cx| s.change_stage(change, cx)))
                .child(label)
        };
        let row = || div().flex().flex_wrap().gap(px(6.));
        let label = |s: &'static str| {
            div().mt(px(6.)).text_size(px(t.type_scale.label)).text_color(hsla(t.color.text_secondary)).child(s)
        };
        let edges = |bar: bool| {
            row().children([Edge::Top, Edge::Right, Edge::Bottom, Edge::Left].map(|e| {
                button(
                    format!("{} edge {e:?}", if bar { "Bar" } else { "Dock" }),
                    format!("{e:?}"),
                    e == if bar { l.bar_edge } else { l.dock_edge },
                    if bar { Change::BarEdge(e) } else { Change::DockEdge(e) },
                )
            }))
        };
        let store = self.store.clone();
        let index = monitors.iter().position(|(id, _)| id == target).unwrap_or_default();
        let monitor = monitors
            .get(index)
            .map(|(_, size)| {
                format!("Display {}   {:.0} × {:.0}", index + 1, f32::from(size.width), f32::from(size.height))
            })
            .unwrap_or_else(|| "Current display".into());
        let next = monitors.get((index + 1) % monitors.len().max(1)).map(|m| m.0.clone());
        div()
            .id("stage-editor")
            .relative()
            .top(px(lift))
            .opacity(opacity)
            .max_w(px(440.))
            .max_h_full()
            .overflow_y_scroll()
            .rounded(px(t.metrics.card_radius))
            .bg(hsla(t.color.glass_elevated))
            .border_1()
            .border_color(hsla(t.color.hairline))
            .p(px(18.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .text_color(hsla(t.color.text_primary))
                    .child(div().text_size(px(20.)).font_weight(gpui::FontWeight::SEMIBOLD).child("Stage Editor"))
                    .child(
                        row()
                            .child(
                                crate::theme::chip(t)
                                    .id("stage-monitor")
                                    .role(gpui::Role::Button)
                                    .aria_label("Next display")
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        store.update(cx, |s, cx| {
                                            s.stage_target = next.clone();
                                            cx.emit(StoreEvent::Widgets)
                                        })
                                    })
                                    .child(if monitors.len() > 1 { format!("{monitor}  →") } else { monitor }),
                            )
                            .child(button(
                                "Toggle display override".into(),
                                if custom { "This display" } else { "Shared" }.into(),
                                custom,
                                Change::Override,
                            )),
                    )
                    .child(label(if custom {
                        "Switch to Shared to discard this override."
                    } else {
                        "Changes apply to all displays using Shared."
                    }))
                    .child(label("Bar style and edge"))
                    .child(
                        row().children(
                            Bar::STYLES
                                .iter()
                                .map(|&v| button(format!("Bar {v:?}"), format!("{v:?}"), v == l.bar, Change::Bar(v))),
                        ),
                    )
                    .child(edges(true))
                    .child(label("Dock style and edge"))
                    .child(
                        row().children(
                            Dock::STYLES.iter().map(|&v| {
                                button(format!("Dock {v:?}"), format!("{v:?}"), v == l.dock, Change::Dock(v))
                            }),
                        ),
                    )
                    .child(edges(false))
                    .when(target == &state.stage_display, |d| {
                        d.child(label("Extra grid margin"))
                            .child(row().children([0, 8, 16, 24, 32, 48].map(|v| {
                                button(format!("Margin {v}"), format!("{v}"), v == l.margin, Change::Margin(v))
                            })))
                            .child(label("Drag to snap • Right-click a widget for options"))
                    })
                    .child(row().children([("Reset all displays", true), ("Cancel", false)].map(|(name, reset)| {
                        let store = self.store.clone();
                        crate::theme::chip(t)
                            .id(name)
                            .role(gpui::Role::Button)
                            .aria_label(name)
                            .tab_index(0)
                            .cursor_pointer()
                            .hover(crate::theme::chip_hover(t))
                            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                            .on_click(move |_, _, cx| {
                                store.update(cx, |s, cx| {
                                    if reset {
                                        s.reset_stage(cx);
                                    } else {
                                        s.set_editing_widgets(false, cx);
                                    }
                                })
                            })
                            .child(name)
                    })))
                    .child(desktop::DesktopCanvas::toolbar(
                        self.widgets.clone(),
                        self.store.clone(),
                        t,
                        state.widgets().automatic(),
                        target == &state.stage_display,
                    )),
            )
    }
}
