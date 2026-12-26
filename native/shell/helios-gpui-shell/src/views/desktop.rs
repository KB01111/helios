//! The widget canvas: live widgets snapped to a grid of square cells on the desktop, beneath app windows. Each
//! widget is its own entity with its own refresh cadence; the canvas only places them where
//! [`WidgetLayout::arrange`](crate::widget_grid::WidgetLayout::arrange) says.
//!
//! Right-click a widget to resize, configure, pin or hide it; right-click the canvas (or use Edit) to enter Edit
//! widgets mode, where widgets show as labeled outlines that drag onto free cells and hidden ones can be added back.

use std::rc::Rc;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyView, App, AppContext, Context, DragMoveEvent, ElementId, Entity, FocusHandle, FontWeight, ImageSource,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, StyleRefinement, Styled, Subscription, Task, Window, div, img, px,
};
use helios_ipc::shell::ShellMode;
use helios_theme::Theme;

use super::cards::{ProjectsCard, SleepCard, VitalsCard};
use super::media::MediaCard;
use super::widgets::{MenuItem, MenuState, icon_button, render_menu, tab_key, tooltip};
use super::{now_minute, until_next_minute};
use crate::clock::{self, Minute};
use crate::store::{Store, StoreEvent};
use crate::theme::{
    Hue, ThemeGlobal, active_pill, card, card_header, chip, chip_hover, eyebrow, glyph, hsla, icon, mono,
    popover_surface, theme,
};
use crate::wallpaper::WallpaperSource;
use crate::widget_grid::{Footprint, LiveWidgets, Slot, WidgetKind};
use crate::win32;

/// Height of the Stage Editor toolbar.
pub const HEADER: f32 = 28.;
/// Leave just enough room for the contact shadow at the edge. The widget canvas and the app grid share it, so they
/// keep the same distance from the screen edge when the widgets are showing.
pub const EDGE: f32 = 6.;

/// The cell a widget of `span` (columns, rows) would be dropped into when the pointer is `x`, `y` from the grid's
/// top-left: clamped so the widget stays inside the grid, and `None` outside it (the strip below the grid included).
fn drop_cell(x: f32, y: f32, step: f32, gap: f32, grid: (u8, u8), span: (u8, u8)) -> Option<(u8, u8)> {
    let (columns, rows) = grid;
    if x < 0. || y < 0. || y >= f32::from(rows) * step - gap {
        return None;
    }
    let column = ((x / step) as u8).min(columns.saturating_sub(span.0));
    let row = ((y / step) as u8).min(rows.saturating_sub(span.1));
    Some((column, row))
}

/// The width the canvas may take on a `viewport_width` screen: about 30% of the desktop, so the default layout
/// (three columns) fits a 1600 px window and a wide screen gets a fourth column.
pub fn canvas_budget(t: &Theme, viewport_width: f32) -> f32 {
    let m = &t.metrics;
    ((viewport_width - 2. * m.margin_x) * 0.29).max(m.rail_width(viewport_width))
}

/// The canvas's size in cells for the space it is given, and its size in pixels.
pub fn canvas_cells(t: &Theme, width: f32, height: f32) -> (u8, u8) {
    let m = &t.metrics;
    let columns = m.widget_columns(width);
    let rows = ((height + m.card_gap) / (m.widget_cell + m.card_gap)).floor().clamp(1., 12.) as u8;
    (columns, rows)
}

pub fn canvas_width(t: &Theme, columns: u8) -> f32 {
    let m = &t.metrics;
    f32::from(columns) * m.widget_cell + f32::from(columns.saturating_sub(1)) * m.card_gap
}

/// What a widget being dragged carries.
#[derive(Clone)]
struct DraggedWidget {
    kind: WidgetKind,
    size: Footprint,
}

/// The outline that follows the pointer while a widget is dragged.
struct DragGhost {
    title: SharedString,
    width: f32,
    height: f32,
}

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        // Layer 3 while it floats, with the accent edge of the widget being moved.
        popover_surface(&t)
            .w(px(self.width))
            .h(px(self.height))
            .rounded(px(t.metrics.card_radius))
            .opacity(0.9)
            .border_color(hsla(t.color.accent_bright))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(t.type_scale.label))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(hsla(t.color.text_primary))
            .child(self.title.clone())
    }
}

/// Context menu items for right-clicking empty desktop space (shown whether widgets are visible or hidden).
pub(super) fn desktop_menu_items(store: &Entity<Store>, cx: &App) -> Vec<MenuItem> {
    let s = store.read(cx);
    let (collapsed, wallpaper) = (s.widgets_collapsed, s.state.wallpaper);
    let wallpapers = [
        (WallpaperSource::Space, "Use Deep space (OLED)"),
        (WallpaperSource::Aurora, "Use Aurora (OLED)"),
        (WallpaperSource::BlueSpace, "Use the Helios sky"),
        (WallpaperSource::Windows, "Use the Windows wallpaper"),
    ]
    .into_iter()
    .filter(|(source, _)| *source != wallpaper)
    .map(|(source, label)| {
        let store = store.clone();
        MenuItem::new(label, move |_, cx| {
            store.update(cx, |store, cx| store.set_wallpaper_source(source, cx));
        })
    });
    let current = theme(cx).preset_name();
    let theme_items = helios_theme::PRESETS.into_iter().filter(|preset| Some(*preset) != current).map(|preset| {
        let store = store.clone();
        MenuItem::new(format!("Use the {preset} theme"), move |_, cx| {
            store.update(cx, |store, cx| store.set_theme_preset(preset, cx));
        })
    });
    let mut items = Vec::new();
    if collapsed {
        let show_store = store.clone();
        items.push(MenuItem::new("Show widgets", move |_, cx| {
            show_store.update(cx, |store, cx| store.collapse_widgets(false, cx));
        }));
    }
    items.extend(wallpapers);
    items.extend(theme_items);
    items.extend(add_widget_items(store, cx));
    items
}

fn add_widget_items(store: &Entity<Store>, cx: &App) -> Vec<MenuItem> {
    let s = store.read(cx);
    let layout = s.desktop_widgets(cx);
    let (columns, rows) = s.widget_canvas;
    layout
        .hidden()
        .into_iter()
        .map(|kind| {
            let fits = layout.clone().show(kind, columns, rows);
            let store = store.clone();
            MenuItem::new(
                if fits { format!("Add {}", kind.title()) } else { format!("{} · no room", kind.title()) },
                move |_, cx| {
                    store.update(cx, |store, cx| {
                        if store.edit_widgets(cx, None, |layout, c, r| layout.show(kind, c, r)) {
                            store.collapse_widgets(false, cx);
                        }
                    });
                },
            )
            .enabled(fits)
        })
        .collect()
}

pub struct DesktopCanvas {
    store: Entity<Store>,
    views: Vec<(WidgetKind, AnyView)>,
    vitals: Entity<VitalsCard>,
    media: Entity<MediaCard>,
    live_widgets: LiveWidgets,
    menu: Option<(MenuState, Option<WidgetKind>)>,
    /// The top-left cell a dragged widget would land on, while one is dragged over the grid.
    drop_cell: Option<(WidgetKind, u8, u8)>,
    _subscriptions: Vec<Subscription>,
}

impl DesktopCanvas {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let vitals = cx.new(VitalsCard::new);
        let media = cx.new(|cx| MediaCard::new(store.clone(), window, cx));
        let views = vec![
            (WidgetKind::Clock, AnyView::from(cx.new(|cx| ClockWidget::new(store.clone(), cx)))),
            (WidgetKind::Workspace, AnyView::from(cx.new(|cx| WorkspaceWidget::new(store.clone(), cx)))),
            (WidgetKind::Power, AnyView::from(cx.new(|cx| PowerWidget::new(store.clone(), cx)))),
            (WidgetKind::Telemetry, AnyView::from(vitals.clone())),
            (WidgetKind::Night, AnyView::from(cx.new(|cx| SleepCard::new(store.clone(), cx)))),
            (WidgetKind::Projects, AnyView::from(cx.new(|cx| ProjectsCard::new(store.clone(), cx)))),
            (WidgetKind::QuickLaunch, AnyView::from(cx.new(|cx| QuickLaunchWidget::new(store.clone(), cx)))),
            (WidgetKind::Media, AnyView::from(media.clone())),
        ];
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|this, cx| {
                this.stop_dropped_live_widgets(cx);
                cx.notify();
            }),
            cx.observe_global::<crate::pixelperch::PerchGlobal>(|this, cx| {
                this.stop_dropped_live_widgets(cx);
                cx.notify();
            }),
            cx.subscribe(&store, |this, _, event, cx| match event {
                StoreEvent::Widgets | StoreEvent::Mode => {
                    this.stop_dropped_live_widgets(cx);
                    if !this.store.read(cx).editing_widgets {
                        this.drop_cell = None;
                        this.menu = None;
                    }
                    cx.notify();
                }
                StoreEvent::WidgetVisibility => {
                    this.stop_dropped_live_widgets(cx);
                    cx.notify();
                }
                StoreEvent::ResetView => {
                    this.menu = None;
                    cx.notify();
                }
                _ => {}
            }),
        ];
        Self {
            store,
            views,
            vitals,
            media,
            live_widgets: LiveWidgets::default(),
            menu: None,
            drop_cell: None,
            _subscriptions: subscriptions,
        }
    }

    fn stop_live_widgets_not_in(&mut self, allowed: LiveWidgets, cx: &mut Context<Self>) {
        let retained = self.live_widgets.retain(allowed);
        if self.live_widgets.vitals && !retained.vitals {
            self.vitals.update(cx, |card, cx| {
                if card.stop_sampling() {
                    cx.notify();
                }
            });
        }
        if self.live_widgets.media && !retained.media {
            self.media.update(cx, |card, _| card.unmount());
        }
        self.live_widgets = retained;
    }

    /// Stop obsolete tasks immediately on a layout/collapse change, even if the cached canvas is no longer drawn.
    /// Only start newly eligible tasks in render, using the exact slots that get live bodies.
    fn stop_dropped_live_widgets(&mut self, cx: &mut Context<Self>) {
        if self.live_widgets == LiveWidgets::default() {
            return;
        }
        let allowed = {
            let state = self.store.read(cx);
            if state.widgets_collapsed || state.editing_widgets {
                LiveWidgets::default()
            } else {
                let (columns, rows) = state.widget_canvas;
                LiveWidgets::from_slots(&state.desktop_widgets(cx).arrange(columns, rows), false, false)
            }
        };
        self.stop_live_widgets_not_in(allowed, cx);
    }

    fn mount_live_widgets(&mut self, live: LiveWidgets, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_live_widgets_not_in(live, cx);
        if live.vitals && !self.live_widgets.vitals {
            self.vitals.update(cx, |card, cx| card.start_sampling(window, cx));
        }
        if live.media && !self.live_widgets.media {
            self.media.update(cx, |card, cx| card.mount(window, cx));
        }
        self.live_widgets = live;
    }

    fn open_menu(
        &mut self,
        target: WidgetKind,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = Some((MenuState::open(position, window, cx), Some(target)));
        cx.notify();
    }

    fn menu_items(&self, kind: WidgetKind, cx: &mut Context<Self>) -> Vec<MenuItem> {
        let store = self.store.clone();
        let editing = store.read(cx).editing_widgets;
        let edit_item = {
            let store = store.clone();
            MenuItem::new(if editing { "Cancel editing" } else { "Edit Desktop" }, move |_, cx| {
                store.update(cx, |store, cx| store.set_editing_widgets(!editing, cx));
            })
        };
        let (layout, (columns, rows)) = {
            let store = store.read(cx);
            (store.desktop_widgets(cx), store.widget_canvas)
        };
        let current = layout.get(kind).map(|w| w.size).unwrap_or(kind.default_footprint());
        let pinned = layout.get(kind).is_some_and(|w| w.pinned);
        let mut items: Vec<MenuItem> = kind
            .footprints()
            .iter()
            .copied()
            .filter(|_| kind.footprints().len() > 1)
            .map(|size| {
                let store = store.clone();
                let label = if size == current {
                    format!("{} \u{2713}", size.label())
                } else {
                    format!("Resize to {}", size.label().to_lowercase())
                };
                MenuItem::new(label, move |_, cx| {
                    store.update(cx, |store, cx| store.edit_widgets(cx, None, |l, c, r| l.resize(kind, size, c, r)));
                })
                .enabled(size != current && layout.can_resize(kind, size, columns, rows))
            })
            .collect();
        if let Some(configure) = configure_item(kind, &store) {
            items.push(configure);
        }
        let pin_store = store.clone();
        items.push(MenuItem::new(if pinned { "Unpin" } else { "Pin in place" }, move |_, cx| {
            pin_store.update(cx, |store, cx| store.edit_widgets(cx, None, |l, c, r| l.toggle_pinned(kind, c, r)));
        }));
        let hide_store = store.clone();
        items.push(MenuItem::new("Hide", move |_, cx| {
            hide_store.update(cx, |store, cx| store.edit_widgets(cx, None, |l, _, _| l.hide(kind)));
        }));
        items.push(edit_item);
        items
    }

    fn drag_moved(&mut self, event: &DragMoveEvent<DraggedWidget>, cx: &mut Context<Self>) {
        let t = theme(cx);
        let step = t.metrics.widget_cell + t.metrics.card_gap;
        let (columns, rows) = self.store.read(cx).widget_canvas;
        let dragged = event.drag(cx).clone();
        // The listener sits on the canvas, whose first child is the grid, so the
        // canvas origin is the grid's top-left.
        let x = f32::from(event.event.position.x - event.bounds.origin.x);
        let y = f32::from(event.event.position.y - event.bounds.origin.y);
        let target = drop_cell(x, y, step, t.metrics.card_gap, (columns, rows), dragged.size.span())
            .map(|(column, row)| (dragged.kind, column, row));
        if target != self.drop_cell {
            self.drop_cell = target;
            cx.notify();
        }
    }

    fn dropped(&mut self, dragged: &DraggedWidget, cx: &mut Context<Self>) {
        if let Some((kind, column, row)) = self.drop_cell.take()
            && kind == dragged.kind
        {
            self.store.update(cx, |store, cx| {
                store.edit_widgets(cx, Some(kind), |l, c, r| l.move_widget(kind, column, row, c, r))
            });
        }
        cx.notify();
    }

    pub(super) fn toolbar(
        owner: Entity<Self>,
        store: Entity<Store>,
        t: &Theme,
        automatic: bool,
        local: bool,
    ) -> impl IntoElement + use<> {
        let done = {
            let store = store.clone();
            active_pill(t)
                .id("widgets-done")
                .role(Role::Button)
                .aria_label("Save desktop layout")
                .tab_index(0)
                .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                .h(px(24.))
                .px(px(12.))
                .flex()
                .items_center()
                .text_size(px(t.type_scale.label))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(t.color.text_primary))
                .cursor_pointer()
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.save_stage(cx)))
                .child("Save")
        };
        let mode_store = store.clone();
        let arrange = chip(t)
            .id("widget-arrangement")
            .role(Role::Button)
            .tab_index(0)
            .aria_label(if automatic { "Switch to manual placement" } else { "Arrange widgets automatically" })
            .tooltip(tooltip(if automatic {
                "Automatic placement. Click for manual layout or drag any unlocked widget."
            } else {
                "Manual placement. Click to pack toward the top right."
            }))
            .cursor_pointer()
            .hover(chip_hover(t))
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .on_click(move |_, _, cx| {
                mode_store.update(cx, |store, cx| {
                    store.edit_widgets(cx, None, |layout, _, _| layout.set_automatic(!automatic));
                })
            })
            .child(if automatic { "Auto" } else { "Manual" });
        let add = chip(t)
            .id("widget-edit-chips")
            .role(Role::Button)
            .aria_label("Add widgets")
            .tab_index(0)
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .cursor_pointer()
            .hover(chip_hover(t))
            .on_click(move |event, window, cx| {
                owner.update(cx, |this, cx| {
                    let at = event.position();
                    this.menu = Some((MenuState::open(at, window, cx), None));
                    cx.notify();
                })
            })
            .child(icon(glyph::ADD, 11., hsla(t.color.text_secondary)))
            .child("Widgets");
        div()
            .h(px(HEADER))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .when(local, |d| d.child(arrange).child(add))
            .child(div().flex_none().child(done))
    }
}

/// The Configure item for widgets that have settings or a place to manage what they show.
fn configure_item(kind: WidgetKind, store: &Entity<Store>) -> Option<MenuItem> {
    let store = store.clone();
    Some(match kind {
        WidgetKind::Clock => MenuItem::new("Date and time settings…", |_, _| {
            let _ = win32::shell_open("ms-settings:dateandtime", None, None, None);
        }),
        WidgetKind::Power => MenuItem::new("Power settings…", |_, _| {
            let _ = win32::shell_open("ms-settings:powersleep", None, None, None);
        }),
        WidgetKind::Telemetry => MenuItem::new("Open Task Manager", |_, _| {
            let _ = win32::shell_open("taskmgr.exe", None, None, None);
        }),
        WidgetKind::QuickLaunch => MenuItem::new("Choose apps…", move |_, cx| {
            store.update(cx, |store, cx| store.set_drawer(true, cx));
        }),
        WidgetKind::Workspace | WidgetKind::Night => MenuItem::new("Configure in Settings…", move |_, cx| {
            store.update(cx, |store, cx| store.open_settings(Some("desktop"), cx));
        }),
        WidgetKind::Media => MenuItem::new("Sound settings…", |_, _| {
            let _ = win32::shell_open("ms-settings:apps-volume", None, None, None);
        }),
        WidgetKind::Projects => return None, // The card has its own Pin folder action.
    })
}

impl Render for DesktopCanvas {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let m = t.metrics.clone();
        let (editing, collapsed, (columns, rows), layout) = {
            let store = self.store.read(cx);
            (store.editing_widgets, store.widgets_collapsed, store.widget_canvas, store.desktop_widgets(cx))
        };
        let slots = layout.arrange(columns, rows);
        self.mount_live_widgets(LiveWidgets::from_slots(&slots, collapsed, editing), window, cx);
        let step = m.widget_cell + m.card_gap;
        let used_rows = if editing { rows } else { slots.iter().map(|s| s.row + s.size.span().1).max().unwrap_or(0) };
        let grid_height = f32::from(used_rows) * m.widget_cell + f32::from(used_rows.saturating_sub(1)) * m.card_gap;
        let place = |slot: &Slot| {
            let (w, h) = slot.size.pixels(m.widget_cell, m.card_gap);
            div()
                .absolute()
                .left(px(f32::from(slot.column) * step))
                .top(px(f32::from(slot.row) * step))
                .w(px(w))
                .h(px(h))
        };

        let widgets = slots.iter().map(|slot| {
            let kind = slot.kind;
            let id = ElementId::Name(format!("widget-{kind:?}").into());
            let frame = place(slot).id(id).on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.prevent_default();
                    this.open_menu(kind, event.position, window, cx);
                }),
            );
            if editing {
                let (w, h) = slot.size.pixels(m.widget_cell, m.card_gap);
                let dragged = DraggedWidget { kind, size: slot.size };
                let title: SharedString = kind.title().into();
                let button_id = |action| ElementId::Name(format!("widget-{kind:?}-{action}").into());
                let store = self.store.clone();
                let pinned = slot.pinned;
                let pin = icon_button(
                    &t,
                    button_id("pin"),
                    glyph::LOCK,
                    if pinned { "Unlock position" } else { "Lock position" },
                    move |_, cx| {
                        store.update(cx, |store, cx| {
                            store.edit_widgets(cx, None, |l, c, r| l.toggle_pinned(kind, c, r))
                        });
                    },
                )
                .when(pinned, |b| b.bg(hsla(t.color.accent).opacity(0.23)));
                let store = self.store.clone();
                let hide = icon_button(&t, button_id("hide"), glyph::CLOSE, "Hide widget", move |_, cx| {
                    store.update(cx, |store, cx| store.edit_widgets(cx, None, |l, _, _| l.hide(kind)));
                });
                let resize = kind.footprints().iter().copied().find(|&size| size != slot.size).map(|size| {
                    let store = self.store.clone();
                    let fits = layout.can_resize(kind, size, columns, rows);
                    let label = if fits { format!("Resize to {}", size.label()) } else { "No room to expand".into() };
                    icon_button(
                        &t,
                        button_id("resize"),
                        if size.span() > slot.size.span() { glyph::FULL_SCREEN } else { glyph::WINDOWED },
                        label,
                        move |_, cx| {
                            if fits {
                                store.update(cx, |store, cx| {
                                    store.edit_widgets(cx, None, |l, c, r| l.resize(kind, size, c, r))
                                });
                            }
                        },
                    )
                    .when(!fits, |b| b.opacity(0.4).cursor_default())
                });
                frame
                    .rounded(px(m.card_radius))
                    .bg(hsla(t.color.glass_base))
                    .border_1()
                    .border_color(if pinned {
                        hsla(t.color.accent).opacity(0.55)
                    } else {
                        hsla(t.color.hairline_hover)
                    })
                    .when(!pinned, |frame| frame.border_dashed())
                    .hover(|style| style.border_color(hsla(t.color.accent_bright)))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .when(!slot.pinned, |this| {
                        this.cursor_grab().on_drag(dragged, move |_, _, _, cx| {
                            cx.new(|_| DragGhost { title: title.clone(), width: w, height: h })
                        })
                    })
                    .child(
                        div()
                            .text_size(px(t.type_scale.body))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hsla(t.color.text_primary))
                            .child(kind.title()),
                    )
                    .child(div().text_size(px(t.type_scale.label)).text_color(hsla(t.color.text_secondary)).child(
                        if slot.pinned { format!("{} · pinned", slot.size.label()) } else { slot.size.label().into() },
                    ))
                    .child(div().mt(px(6.)).flex().gap(px(5.)).items_center().child(pin).children(resize).child(hide))
                    .into_any_element()
            } else {
                let view = self.views.iter().find(|(k, _)| *k == kind).map(|(_, view)| view.clone());
                frame.children(view.map(|view| view.cached(StyleRefinement::default().size_full()))).into_any_element()
            }
        });
        let widgets: Vec<_> = widgets.collect();

        // Where a dragged widget would land: an accent outline when the spot is free, a red one when it is not.
        let ghost = self.drop_cell.filter(|_| editing && cx.has_active_drag()).and_then(|(kind, column, row)| {
            let size = layout.get(kind)?.size;
            let mut trial = layout.clone();
            let fits = trial.move_widget(kind, column, row, columns, rows)
                || slots.iter().any(|s| s.kind == kind && (s.column, s.row) == (column, row));
            let color = if fits { hsla(t.color.accent_bright) } else { hsla(t.color.bad) };
            Some(
                place(&Slot { kind, size, column, row, pinned: false })
                    .rounded(px(m.card_radius))
                    .border_2()
                    .border_color(color)
                    .bg(color.opacity(0.08)),
            )
        });

        let menu = self.menu.as_ref().map(|(menu, kind)| {
            let entity = cx.entity().downgrade();
            let (label, items) = if let Some(kind) = kind {
                (format!("{} widget options", kind.title()), self.menu_items(*kind, cx))
            } else {
                let mut items: Vec<_> = layout
                    .widgets
                    .iter()
                    .filter(|w| !w.hidden && !slots.iter().any(|s| s.kind == w.kind))
                    .map(|w| MenuItem::new(format!("{} · no room", w.kind.title()), |_, _| {}).enabled(false))
                    .collect();
                items.extend(add_widget_items(&self.store, cx));
                if items.is_empty() {
                    items.push(MenuItem::new("All widgets are visible", |_, _| {}).enabled(false));
                }
                ("Add widgets".to_string(), items)
            };
            render_menu(&t, "widget-menu", label, menu, items, window, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            })
        });

        let _ = window;
        div()
            .id("widget-canvas")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<DraggedWidget>, _, cx| this.drag_moved(event, cx)))
            .on_drop(cx.listener(|this, dragged: &DraggedWidget, _, cx| this.dropped(dragged, cx)))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(grid_height))
                    .flex_none()
                    .when(editing, |this| {
                        // The empty cells, so the grid the widgets snap to is visible while editing.
                        this.children((0..rows).flat_map(|row| (0..columns).map(move |column| (column, row))).map(
                            |(column, row)| {
                                place(&Slot {
                                    kind: WidgetKind::Clock,
                                    size: Footprint::Small,
                                    column,
                                    row,
                                    pinned: false,
                                })
                                .rounded(px(m.card_radius))
                                .border_1()
                                .border_color(hsla(t.color.hairline))
                            },
                        ))
                    })
                    .children(widgets)
                    .when_some(self.drop_cell.filter(|_| editing && cx.has_active_drag()), |d, (_, x, y)| {
                        let line = || div().absolute().bg(hsla(t.color.accent_bright));
                        d.child(line().left(px(f32::from(x) * step)).w(px(1.)).h_full())
                            .child(line().top(px(f32::from(y) * step)).h(px(1.)).w_full())
                    })
                    .children(ghost),
            )
            .children(menu)
    }
}

// Clock (small or medium) ------------------------------------------------------------------------------------------

pub struct ClockWidget {
    calendar: bool,
    month: clock::Month,
    store: Entity<Store>,
    now: Minute,
    date: SharedString,
    twenty_four_hour: bool,
    _tick: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl ClockWidget {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(until_next_minute()).await;
                let refreshed = this.update(cx, |this, cx| {
                    let now = now_minute();
                    let date: SharedString = win32::localized_date().into();
                    let month = win32::local_month();
                    let format = win32::uses_24_hour_clock();
                    if now != this.now || date != this.date || month != this.month || format != this.twenty_four_hour {
                        this.month = month;
                        this.twenty_four_hour = format;
                        this.now = now;
                        this.date = date;
                        let s = this.store.read(cx);
                        if !s.widgets_collapsed
                            && s.desktop_widgets(cx).get(WidgetKind::Clock).is_some_and(|w| !w.hidden)
                        {
                            cx.notify();
                        }
                    }
                });
                if refreshed.is_err() {
                    break;
                }
            }
        });
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |_, _, event, cx| {
                if *event == StoreEvent::Widgets {
                    cx.notify();
                }
            }),
        ];
        Self {
            store,
            now: now_minute(),
            calendar: false,
            month: win32::local_month(),
            date: win32::localized_date().into(),
            twenty_four_hour: win32::uses_24_hour_clock(),
            _tick: tick,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for ClockWidget {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let medium =
            self.store.read(cx).desktop_widgets(cx).get(WidgetKind::Clock).is_some_and(|w| w.size == Footprint::Medium);
        let clock_size = if medium { t.type_scale.clock } else { t.type_scale.clock.min(29.) };
        let time = mono(&t)
            .text_size(px(clock_size))
            .line_height(px(clock_size * 1.1))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(t.color.text_primary))
            .child(clock::format_clock(self.now, self.twenty_four_hour));
        let date = div()
            .min_w_0()
            .truncate()
            .text_size(px(t.type_scale.date))
            .font_weight(FontWeight::MEDIUM)
            .text_color(hsla(t.color.text_body))
            .child(self.date.clone());
        let month = self.month;
        let label = if self.calendar { "Show clock" } else { "Show this month" };
        let face = card(&t, Hue::Accent)
            .id("clock-face")
            .role(Role::Button)
            .tab_index(0)
            .aria_label(format!("{}, {}. {label}", self.date, clock::format_clock(self.now, self.twenty_four_hour)))
            .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
            .cursor_pointer()
            .tooltip(tooltip(label))
            .on_click(cx.listener(|this, _, _, cx| {
                this.calendar = !this.calendar;
                cx.notify();
            }));
        if self.calendar {
            let days = ["M", "T", "W", "T", "F", "S", "S"];
            return face
                .p(px(9.))
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("{:04} / {:02}", month.year, month.month))
                        .child(icon(glyph::CHEVRON, 12., hsla(t.color.text_secondary))),
                )
                .child(
                    div()
                        .flex()
                        .text_size(px(10.))
                        .text_color(hsla(t.color.text_secondary))
                        .children(days.map(|d| div().flex_1().text_center().child(d))),
                )
                .children((0..month.weeks()).map(|row| {
                    div().flex().flex_1().min_h_0().children((0..7).map(|column| {
                        let day = (row * 7 + column + 1).saturating_sub(month.first);
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.))
                            .when(day == month.today, |cell| {
                                cell.rounded(px(6.))
                                    .bg(hsla(t.color.accent).opacity(0.26))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(hsla(t.color.accent_bright))
                            })
                            .when((1..=month.days).contains(&day), |cell| cell.child(day.to_string()))
                    }))
                }));
        }
        face.justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(eyebrow(&t, clock::eyebrow(self.now), t.type_scale.eyebrow))
                    .child(icon(glyph::CHEVRON, 13., hsla(t.color.text_secondary))),
            )
            .child(
                div()
                    .flex()
                    .when(medium, |this| this.flex_row().items_end().justify_between().gap(px(12.)))
                    .when(!medium, |this| this.flex_col().gap(px(2.)))
                    .child(time)
                    .child(date),
            )
            .child(
                div().h(px(3.)).w_full().rounded_full().bg(hsla(t.color.hairline)).child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(hsla(t.color.accent))
                        .w(gpui::relative(self.now as f32 / clock::DAY as f32)),
                ),
            )
    }
}

// Mode (small) -----------------------------------------------------------------------------------------------------

const MODES: [(ShellMode, &str); 3] =
    [(ShellMode::Work, "Work"), (ShellMode::Play, "Play"), (ShellMode::Games, "Games")];

pub struct WorkspaceWidget {
    store: Entity<Store>,
    label: super::PageMotion,
    /// One per mode pill. Only the selected pill is a Tab stop; the arrow keys move between them.
    focus: [FocusHandle; 3],
    _subscriptions: Vec<Subscription>,
}

impl WorkspaceWidget {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, _, event, cx| {
                if *event == StoreEvent::Mode {
                    this.label.mode(this.store.read(cx));
                    cx.notify();
                }
            }),
        ];
        Self {
            label: super::PageMotion::new(super::top_bar::index_of(store.read(cx).state.mode)),
            store,
            focus: std::array::from_fn(|_| cx.focus_handle()),
            _subscriptions: subscriptions,
        }
    }
}

impl Render for WorkspaceWidget {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let mode = self.store.read(cx).state.mode;
        let (shift, opacity) = self.label.sample(window, cx);
        let label = MODES.iter().find(|(m, _)| *m == mode).map(|(_, l)| *l).unwrap_or("Work");
        let focus_ring = hsla(t.color.accent_bright);
        let pills = MODES.iter().enumerate().map(|(index, (segment, text))| {
            let segment = *segment;
            let store = self.store.clone();
            // The active pill already has a 1px border; the others reserve a transparent one so focus only recolours it.
            let base = if segment == mode {
                active_pill(&t)
            } else {
                div().rounded(px(t.metrics.control_radius)).border_1().border_color(gpui::transparent_black())
            };
            base.id(ElementId::NamedInteger("mode-pill".into(), index as u64))
                .role(Role::Tab)
                .aria_label(format!("{text} mode"))
                .aria_selected(segment == mode)
                .track_focus(&self.focus[index])
                .tab_index(0)
                .tab_stop(segment == mode)
                .focus_visible(move |s| s.border_color(focus_ring))
                .flex_1()
                .h(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if segment == mode { hsla(t.color.text_primary) } else { hsla(t.color.text_secondary) })
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
                .on_click(move |_, _, cx| store.update(cx, |store, cx| store.select_mode(segment, cx)))
                .child(*text)
        });
        card(&t, Hue::Accent)
            .justify_between()
            .child(card_header(&t, glyph::HOME, "Mode", Hue::Accent, div()))
            .child(
                div()
                    .text_size(px(t.type_scale.headline + 3.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(hsla(t.color.text_primary))
                    .relative()
                    .left(px(shift))
                    .opacity(opacity)
                    .child(label),
            )
            .child(
                div()
                    .id("mode-pills")
                    .role(Role::TabList)
                    .aria_label("Mode")
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let mode = this.store.read(cx).state.mode;
                        let current = MODES.iter().position(|(m, _)| *m == mode).unwrap_or(0);
                        if let Some(next) = tab_key(&event.keystroke, current, MODES.len()) {
                            this.store.update(cx, |store, cx| store.select_mode(MODES[next].0, cx));
                            window.focus(&this.focus[next], cx);
                            cx.stop_propagation();
                        }
                    }))
                    .flex()
                    .gap(px(4.))
                    .children(pills),
            )
    }
}

// Quick controls (small) -------------------------------------------------------------------------------------------

pub struct PowerWidget {
    store: Entity<Store>,
    _subscriptions: Vec<Subscription>,
}

impl PowerWidget {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self { store, _subscriptions: vec![cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify())] }
    }
}

impl Render for PowerWidget {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let store = self.store.clone();
        let tile = |id: &'static str, glyph: &'static str, label: &'static str, action: Rc<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .flex_1()
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded(px(t.metrics.control_radius))
                .bg(gpui::white().opacity(0.03))
                .border_1()
                .border_color(hsla(t.color.hairline))
                .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                .cursor_pointer()
                .hover(chip_hover(&t))
                .tooltip(tooltip(label))
                .on_click(move |_, _, cx| action(cx))
                .child(icon(glyph, 15., hsla(t.color.text_body)))
        };
        let row = |a, b| div().flex_1().flex().gap(px(6.)).child(a).child(b);
        card(&t, Hue::Accent).child(card_header(&t, glyph::POWER, "Controls", Hue::Accent, div())).child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(row(
                    tile(
                        "qc-lock",
                        glyph::LOCK,
                        "Lock",
                        Rc::new(|_| {
                            let _ = win32::lock();
                        }),
                    ),
                    tile(
                        "qc-display",
                        glyph::DISPLAY,
                        "Turn off display",
                        Rc::new(move |cx: &mut App| {
                            if let Some(hwnd) = store.read(cx).hwnd {
                                win32::display_off(hwnd);
                            }
                        }),
                    ),
                ))
                .child(row(
                    tile(
                        "qc-sound",
                        glyph::VOLUME,
                        "Sound",
                        Rc::new(|_| {
                            let _ = win32::shell_open("ms-settings:sound", None, None, None);
                        }),
                    ),
                    tile(
                        "qc-network",
                        glyph::WIFI,
                        "Network",
                        Rc::new(|_| {
                            let _ = win32::shell_open("ms-availablenetworks:", None, None, None);
                        }),
                    ),
                )),
        )
    }
}

// Quick launch (medium or large) -----------------------------------------------------------------------------------

pub struct QuickLaunchWidget {
    store: Entity<Store>,
    _subscriptions: Vec<Subscription>,
}

impl QuickLaunchWidget {
    fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |_, _, event, cx| {
                if matches!(
                    event,
                    StoreEvent::Mode | StoreEvent::Apps | StoreEvent::Icons | StoreEvent::Widgets | StoreEvent::Running
                ) {
                    cx.notify();
                }
            }),
        ];
        Self { store, _subscriptions: subscriptions }
    }
}

impl Render for QuickLaunchWidget {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let large = self
            .store
            .read(cx)
            .desktop_widgets(cx)
            .get(WidgetKind::QuickLaunch)
            .is_none_or(|w| w.size == Footprint::Large);
        let play = self.store.read(cx).state.mode != ShellMode::Work;
        let count = if large && !play { 12 } else { 4 };
        let mut apps = self.store.read(cx).quick_launch_apps(count);
        if play {
            let mut seen = std::collections::HashSet::new();
            let mut running: Vec<_> = self
                .store
                .read(cx)
                .dock
                .iter()
                .filter(|a| !a.windows.is_empty())
                .filter_map(|a| a.app.clone())
                .filter(|a| seen.insert(a.id.clone()))
                .take(count)
                .collect();
            apps.retain(|a| seen.insert(a.id.clone()));
            running.extend(apps);
            running.truncate(count);
            apps = running;
        }
        let cells = apps.into_iter().enumerate().map(|(index, app)| {
            let image = self.store.update(cx, |store, _| store.icon(&app.id, &app.launch_uri()));
            let store = self.store.clone();
            let launch = app.clone();
            div()
                .id(ElementId::NamedInteger("quick-app".into(), index as u64))
                .role(Role::Button)
                .aria_label(app.name.clone())
                .aria_description("Open app")
                .tab_index(0)
                .w(gpui::relative(0.25))
                .h(px(68.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .rounded(px(t.metrics.control_radius))
                .border_1()
                .border_color(gpui::transparent_black())
                .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                .cursor_pointer()
                .hover(|s| s.bg(gpui::white().opacity(0.06)))
                .tooltip(tooltip(app.name.clone()))
                .on_click(move |_, _, cx| {
                    store.update(cx, |store, cx| {
                        if play
                            && let Some(key) = store
                                .dock
                                .iter()
                                .find(|a| {
                                    a.app.as_ref().is_some_and(|app| app.id == launch.id) && !a.windows.is_empty()
                                })
                                .map(|a| a.key.clone())
                        {
                            store.activate_dock(&key, cx)
                        } else {
                            store.launch(&launch, false, cx)
                        }
                    })
                })
                .child(
                    div()
                        .size(px(36.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(t.metrics.icon_plate_radius))
                        .bg(hsla(t.color.glass_elevated))
                        .border_1()
                        .border_color(hsla(t.color.hairline))
                        .map(|plate| match image {
                            Some(image) => plate.child(img(ImageSource::Render(image)).size(px(24.))),
                            None => plate.child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(hsla(t.color.text_body))
                                    .child(
                                        app.name
                                            .chars()
                                            .next()
                                            .map(|c| c.to_uppercase().to_string())
                                            .unwrap_or_default(),
                                    ),
                            ),
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .px(px(4.))
                        .text_center()
                        .line_height(px(13.))
                        .line_clamp(2)
                        .text_ellipsis()
                        .text_size(px(11.))
                        .text_color(hsla(t.color.text_body))
                        .child(app.name.clone()),
                )
        });
        let drawer_store = self.store.clone();
        let all = icon_button(&t, "quick-all", glyph::ALL_APPS, "All apps", move |_, cx| {
            drawer_store.update(cx, |store, cx| store.set_drawer(true, cx));
        });
        card(&t, Hue::Accent)
            .child(card_header(
                &t,
                glyph::ALL_APPS,
                if play { "Jump back in" } else { "Quick launch" },
                Hue::Accent,
                all,
            ))
            .child(div().flex().flex_wrap().content_start().children(cells))
    }
}

#[cfg(test)]
mod tests {
    use super::drop_cell;

    // A 3 × 4 grid of 140 px cells with 10 px gaps: step 150, 4 rows end at 4 * 150 - 10 = 590.
    const STEP: f32 = 150.;
    const GAP: f32 = 10.;
    const GRID: (u8, u8) = (3, 4);

    #[test]
    fn a_drop_lands_in_the_cell_under_the_pointer_from_the_grids_top_left() {
        assert_eq!(drop_cell(0., 0., STEP, GAP, GRID, (1, 1)), Some((0, 0)));
        assert_eq!(drop_cell(149., 149., STEP, GAP, GRID, (1, 1)), Some((0, 0)));
        assert_eq!(drop_cell(150., 300., STEP, GAP, GRID, (1, 1)), Some((1, 2)));
        assert_eq!(drop_cell(449., 589., STEP, GAP, GRID, (1, 1)), Some((2, 3)));
    }

    #[test]
    fn outside_the_grid_or_in_the_strip_below_it_is_no_target() {
        assert_eq!(drop_cell(-1., 10., STEP, GAP, GRID, (1, 1)), None);
        assert_eq!(drop_cell(10., -1., STEP, GAP, GRID, (1, 1)), None);
        // The grid ends immediately after the last row.
        assert_eq!(drop_cell(10., 590., STEP, GAP, GRID, (1, 1)), None);
        assert_eq!(drop_cell(10., 620., STEP, GAP, GRID, (1, 1)), None);
    }

    #[test]
    fn a_large_widget_is_kept_inside_the_grid() {
        assert_eq!(drop_cell(440., 580., STEP, GAP, GRID, (2, 2)), Some((1, 2)));
        assert_eq!(drop_cell(440., 580., STEP, GAP, GRID, (3, 1)), Some((0, 3)));
    }
}
