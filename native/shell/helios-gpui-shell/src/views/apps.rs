//! The desktop app grid and All apps drawer. Each icon sits directly on its glass tile.
//!
//! Switching workspace swaps the tiles at once; the grid then slides in from the side it moved toward (20 px,
//! 205 ms, `glide.rs`), continuing from where it is on a quick switch back. An empty desktop or workspace offers
//! what to do next (open an app, the Code workspace) instead of a decorative panel.

use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight, ImageSource, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, Render, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, img, point, px,
};
use helios_theme::Theme;

use super::widgets::{MenuItem, MenuState, render_menu, tooltip};
use crate::glide::{self, Glide};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, chip, chip_hover, glass_shadow, glow, glyph, hsla, icon, island, theme};
use crate::win32::AppEntry;

const TILE_GAP: f32 = 14.;
const DRAWER_WIDTH: f32 = 880.;
const DRAWER_PADDING: f32 = 20.;
const DRAWER_BORDER: f32 = 1.;
/// What the search field says while it is empty; the visible text and the accessible placeholder both use it.
const SEARCH_PLACEHOLDER: &str = "Type to search apps";

/// One tile. `selected` is keyboard focus (a crisp accent border and halo); hover brightens the glass. `place` is the tile's
/// index and the number of tiles, which a screen reader reads as "3 of 40".
/// A focus outline is an absolute sibling, so moving it never changes the
/// selected tile's measured size or the keyboard scroll indices.
#[derive(Default)]
struct TileFocus(Option<glide::RectSpring>);
impl TileFocus {
    fn outline<T: 'static>(
        &mut self,
        t: &Theme,
        index: Option<usize>,
        columns: usize,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> Option<gpui::Div> {
        let Some(index) = index else {
            self.0 = None;
            return None;
        };
        let m = &t.metrics;
        let target = [
            (index % columns) as f32 * (m.tile_width + TILE_GAP),
            (index / columns) as f32 * (m.tile_height + TILE_GAP),
            m.tile_width,
            m.tile_height,
        ];
        let now = Instant::now();
        let ring = self.0.get_or_insert_with(|| glide::RectSpring::at(target, now));
        ring.retarget(target, glide::SNAPPY_SPRING, crate::win32::animations_enabled(), now);
        let ([x, y, w, h], moving) = ring.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        Some(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .rounded(px(m.tile_radius))
                .border_2()
                .border_color(hsla(t.color.accent_bright)),
        )
    }
}

fn tile(
    t: &Theme,
    store: &Entity<Store>,
    app: &AppEntry,
    drawer: bool,
    selected: bool,
    place: (usize, usize),
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let m = &t.metrics;
    let image = store.update(cx, |store, _| store.icon(&app.id, &app.launch_uri()));
    let plate = div().size(px(m.icon_plate)).flex().items_center().justify_center().map(|plate| match image {
        Some(image) => plate.child(img(ImageSource::Render(image)).size(px(m.icon_plate - 8.))),
        None => plate.child(
            div()
                .text_size(px(20.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hsla(t.color.accent_bright))
                .child(app.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()),
        ),
    });
    let accent = hsla(t.color.accent_bright);
    div()
        .id(ElementId::NamedInteger(if drawer { "drawer-tile" } else { "tile" }.into(), place.0 as u64))
        .role(Role::ListBoxOption)
        .aria_label(app.name.clone())
        .tooltip(tooltip(app.name.clone()))
        .aria_selected(selected)
        .aria_position_in_set(place.0 + 1)
        .aria_size_of_set(place.1)
        // The grid keeps keyboard focus; the selected tile is what a screen reader announces.
        .when(selected, |tile| tile.aria_active_descendant())
        .relative()
        .w(px(m.tile_width))
        .h(px(m.tile_height))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .px(px(8.))
        .rounded(px(m.tile_radius))
        .bg(hsla(t.color.tile_rest))
        .shadow(glass_shadow(t))
        .border_1()
        .border_color(hsla(t.color.hairline))
        .cursor_pointer()
        // Hover brightens the hairline and lifts the glass a shade; the accent is kept for selection.
        .hover(move |s| s.bg(hsla(t.color.glass_elevated)).border_color(hsla(t.color.hairline_hover)))
        .active(move |s| s.bg(accent.opacity(0.18)))
        .when(selected, |this| this.shadow(glow(t)))
        .child(plate)
        .child(
            div()
                .w_full()
                .text_center()
                .map(|label| {
                    if drawer {
                        label.line_height(px(t.type_scale.tile_label * 1.3)).line_clamp(3).text_ellipsis()
                    } else {
                        label.truncate()
                    }
                })
                .text_size(px(t.type_scale.tile_label))
                .font_weight(FontWeight::MEDIUM)
                .text_color(hsla(t.color.text_primary))
                .child(app.name.clone()),
        )
}

fn app_menu(store: &Entity<Store>, app: &AppEntry, cx: &App) -> Vec<MenuItem> {
    let state = &store.read(cx).state;
    let on_desktop = state.pinned_apps.as_ref().is_some_and(|pins| pins.contains(&app.id));
    let in_dock = state.dock_apps.contains(&app.id);
    let has_target = app.target.is_some();
    // A workspace's own folder, site or launcher is not a Start menu app: pins could not find it again.
    let pinnable = !app.id.starts_with(crate::store::WORKSPACE_ENTRY);
    let (s1, s2, s3, s4, s5) = (store.clone(), store.clone(), store.clone(), store.clone(), store.clone());
    let (a1, a2, a3, a4, a5) = (app.clone(), app.clone(), app.clone(), app.clone(), app.clone());
    vec![
        MenuItem::new("Open", move |_, cx| s1.update(cx, |s, cx| s.launch(&a1, false, cx))),
        MenuItem::new("Run as administrator", move |_, cx| s2.update(cx, |s, cx| s.launch(&a2, true, cx)))
            .enabled(has_target),
        MenuItem::new("Open file location", move |_, cx| s3.update(cx, |s, cx| s.open_location(&a3, cx)))
            .enabled(has_target),
        MenuItem::new(if on_desktop { "Unpin from Apps" } else { "Pin to Apps" }, move |_, cx| {
            s4.update(cx, |s, cx| s.toggle_desktop_app(&a4.id, cx))
        })
        .enabled(pinnable),
        MenuItem::new(if in_dock { "Unpin from dock" } else { "Pin to dock" }, move |_, cx| {
            s5.update(cx, |s, cx| s.toggle_dock_app(&a5.id, cx))
        })
        .enabled(pinnable),
    ]
}

/// Arrow keys over a wrapped grid of `count` items in `columns` columns.
pub fn step(selected: usize, count: usize, columns: usize, key: &str) -> usize {
    if count == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let last = count - 1;
    match key {
        "left" => selected.saturating_sub(1),
        "right" => (selected + 1).min(last),
        "up" => selected.checked_sub(columns).unwrap_or(selected),
        "down" => {
            if selected + columns <= last {
                selected + columns
            } else {
                selected
            }
        }
        "home" => 0,
        "end" => last,
        _ => selected,
    }
    .min(last)
}

/// A desktop action: a chip with an icon and a label, a Tab stop that Enter or Space presses.
fn app_action(
    t: &Theme,
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let ring = hsla(t.color.accent_bright);
    chip(t)
        .id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .h(px(30.))
        .px(px(12.))
        .cursor_pointer()
        .hover(chip_hover(t))
        .focus_visible(move |s| s.border_color(ring))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(icon(glyph, 14., hsla(t.color.text_body)))
        .child(label)
}

pub struct AppGrid {
    alphabetical: bool,
    store: Entity<Store>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    selected: usize,
    columns: usize,
    outline: TileFocus,
    menu: Option<(MenuState, AppEntry)>,
    /// The workspace slide: a horizontal offset that settles to 0.
    slide: Glide,
    page: super::PageMotion,
    dragging: bool,
    _subscriptions: Vec<Subscription>,
}

impl AppGrid {
    pub(super) fn reveal_desktop(&mut self, cx: &mut Context<Self>) {
        self.page.enter(-20.);
        cx.notify();
    }
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe_in(&store, window, |this, _, event, window, cx| match event {
                StoreEvent::Apps | StoreEvent::Icons | StoreEvent::Widgets | StoreEvent::WidgetVisibility => {
                    cx.notify()
                }
                StoreEvent::Mode => {
                    this.page.mode(this.store.read(cx));
                    cx.notify();
                }
                StoreEvent::WorkspaceDrag => {
                    let (dx, release) = this.store.read(cx).workspace_drag;
                    let width = f32::from(window.viewport_size().width);
                    let now = Instant::now();
                    let animate = crate::win32::animations_enabled();
                    this.dragging = release.is_none();
                    this.slide = Glide::at(if animate { dx * width } else { 0. }, now);
                    if let Some(v) = release {
                        this.slide.retarget_with_velocity(0., v * width, glide::SPATIAL_SPRING, animate, now);
                    }
                    cx.notify();
                }
                StoreEvent::Workspace => {
                    // The tiles are already the new workspace's; the slide only shows which way it went.
                    let step = f32::from(this.store.read(cx).workspace_step);
                    let shift = glide::WORKSPACE_SHIFT;
                    let animate = crate::win32::animations_enabled();
                    if !this.dragging {
                        let now = Instant::now();
                        if this.slide.is_active(now) {
                            this.slide.retarget_with_velocity(
                                0.,
                                this.slide.velocity(now) + step * shift * 15.,
                                glide::SPATIAL_SPRING,
                                animate,
                                now,
                            );
                        } else {
                            this.slide.kick(step * shift, shift, 0., glide::SPATIAL_SPRING, animate, now);
                        }
                    }
                    this.selected = 0;
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
                StoreEvent::ResetView => {
                    this.selected = 0;
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                }
                _ => {}
            }),
        ];
        Self {
            page: super::PageMotion::new(super::top_bar::index_of(store.read(cx).state.mode)),
            store,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            selected: 0,
            columns: 1,
            outline: TileFocus::default(),
            menu: None,
            alphabetical: false,
            slide: Glide::at(0., Instant::now()),
            dragging: false,
            _subscriptions: subscriptions,
        }
    }

    /// What an empty desktop offers: open an app (All apps) or the Code workspace, with one line saying why it is
    /// empty. Compact, at the top left where the tiles would be.
    fn empty_state(&self, t: &Theme, in_workspace: bool) -> gpui::Div {
        let (apps, code) = (self.store.clone(), self.store.clone());
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .pt(px(4.))
            .child(div().text_size(px(t.type_scale.body)).text_color(hsla(t.color.text_secondary)).child(
                if in_workspace {
                    "Nothing in this workspace yet."
                } else {
                    "Nothing pinned here yet. Right-click an app in All apps to pin it."
                },
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(app_action(t, "empty-open-app", glyph::ALL_APPS, "Open an app", move |_, cx| {
                        apps.update(cx, |store, cx| store.set_drawer(true, cx))
                    }))
                    .child(app_action(t, "empty-code-workspace", glyph::CODE, "Open Code workspace", move |_, cx| {
                        code.update(cx, |store, cx| {
                            store.tiling_command(crate::tiler::Command::Workspace("code".into()), cx)
                        })
                    })),
            )
    }

    fn ordered_apps(&self, cx: &App) -> Vec<AppEntry> {
        let mut apps = self.store.read(cx).desktop_apps();
        if self.alphabetical {
            apps.sort_by_cached_key(|app| app.name.to_lowercase());
        }
        apps
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let apps = self.ordered_apps(cx);
        let key = event.keystroke.key.as_str();
        match key {
            "enter" | "space" => {
                if let Some(app) = apps.get(self.selected) {
                    self.store.update(cx, |store, cx| store.launch(app, false, cx));
                }
            }
            "f10" if event.keystroke.modifiers.shift => {
                if let Some(app) = apps.get(self.selected).cloned() {
                    let origin = self.scroll.bounds_for_item(self.selected).map(|b| b.center()).unwrap_or_default();
                    let menu = MenuState::open(origin, window, cx);
                    self.menu = Some((menu, app));
                    cx.stop_propagation();
                    cx.notify();
                }
            }
            _ => {
                let next = step(self.selected, apps.len(), self.columns, key);
                if next != self.selected {
                    self.selected = next;
                    self.scroll.scroll_to_item(next);
                    cx.notify();
                }
            }
        }
        let _ = window;
    }
}

impl Focusable for AppGrid {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AppGrid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let m = &t.metrics;
        let (offset, fade) = self.page.sample(window, cx);
        let collapsed = self.store.read(cx).widgets_collapsed;
        // The grid's width is the window's minus the margins, the rail and the gap (HomeView's layout).
        let stage = super::stage::layout(&self.store, window, cx);
        let (_, bounds) = stage.bounds(m);
        let width = f32::from(window.viewport_size().width)
            - bounds.left
            - bounds.right
            - 2. * f32::from(stage.margin)
            - m.margin_x
            - if collapsed { m.margin_x } else { m.margin_x.min(super::desktop::EDGE) }
            - if collapsed { 0. } else { super::desktop::canvas_width(&t, self.store.read(cx).widget_canvas.0) + 32. };
        self.columns = (((width + TILE_GAP) / (m.tile_width + TILE_GAP)).floor() as usize).max(1);
        let apps = self.ordered_apps(cx);
        self.selected = self.selected.min(apps.len().saturating_sub(1));
        let focused = self.focus.is_focused(window);
        let count = apps.len();
        let outline = self
            .outline
            .outline(&t, (focused && count > 0).then_some(self.selected), self.columns, window, cx)
            .map(|d| d.mt(px(4.)));
        let tiles = apps
            .iter()
            .enumerate()
            .map(|(index, app)| {
                let launch = app.clone();
                let context = app.clone();
                tile(&t, &self.store, app, false, focused && index == self.selected, (index, count), cx)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = index;
                        this.store.update(cx, |store, cx| store.launch(&launch, false, cx));
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            this.selected = index;
                            let menu = MenuState::open(event.position, window, cx);
                            this.menu = Some((menu, context.clone()));
                            cx.notify();
                        }),
                    )
            })
            .collect::<Vec<_>>();
        let menu = self.menu.as_ref().map(|(menu, app)| {
            let entity = cx.entity().downgrade();
            let label = format!("{} options", app.name);
            render_menu(&t, "tile-menu", label, menu, app_menu(&self.store, app, cx), window, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            })
        });
        let empty = apps.is_empty() && self.store.read(cx).apps_loaded;
        let in_workspace = self.store.read(cx).active_workspace().is_some();
        let now = Instant::now();
        if (self.dragging || self.slide.is_active(now)) && !crate::win32::animations_enabled() {
            self.slide = Glide::at(0., now);
        }
        let (shift, sliding) = self.slide.sample(now);
        if sliding {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let grid = div()
            .id("app-grid")
            .role(Role::ListBox)
            .aria_label("Apps")
            .flex_1()
            .min_h_0()
            .w_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // Tiles are the scroll container's direct children, so the keyboard can scroll one into view.
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(TILE_GAP))
            .pt(px(4.))
            .pb(px(16.))
            // The workspace slide: offset toward where it came from, a little faded, settling in place.
            .relative()
            .left(px(shift + offset))
            .opacity(if t.color.glass_elevated.alpha() < 1. {
                fade * (1. - 0.22 * (shift.abs() / glide::WORKSPACE_SHIFT).min(1.))
            } else {
                1.
            })
            .children(tiles)
            .children(outline)
            .when(empty, |this| this.child(self.empty_state(&t, in_workspace)))
            .children(menu);
        let store = self.store.clone();
        let all_apps = self.store.clone();
        let header = div()
            .flex_none()
            .h(px(super::desktop::HEADER))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(crate::theme::section_title(&t, glyph::ALL_APPS, if in_workspace { "Workspace" } else { "Apps" }))
            .child(
                div()
                    .text_size(px(t.type_scale.label))
                    .text_color(hsla(t.color.text_secondary))
                    .child(count.to_string()),
            )
            .when(width >= 260., |row| {
                row.child(
                    app_action(&t, "desktop-search", glyph::SEARCH, "Quick Access", move |_, cx| {
                        store.update(cx, |store, cx| store.set_palette(true, cx))
                    })
                    .h(px(26.))
                    .rounded(px(13.)),
                )
            })
            .when(width >= 340., |row| {
                row.child(super::widgets::icon_button(&t, "desktop-all", glyph::ALL_APPS, "All apps", move |_, cx| {
                    all_apps.update(cx, |store, cx| store.set_drawer(true, cx));
                }))
            })
            .when(width >= 500. && count > 1, |row| {
                row.child(
                    chip(&t)
                        .id("desktop-sort")
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label(if self.alphabetical {
                            "Restore original order"
                        } else {
                            "Sort apps alphabetically"
                        })
                        .tooltip(tooltip(if self.alphabetical {
                            "Restore original order"
                        } else {
                            "Sort apps alphabetically"
                        }))
                        .cursor_pointer()
                        .hover(chip_hover(&t))
                        .rounded(px(13.))
                        .h(px(26.))
                        .focus_visible(|s| s.border_color(hsla(t.color.accent_bright)))
                        .when(self.alphabetical, |b| b.bg(hsla(t.color.accent).opacity(0.2)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.alphabetical = !this.alphabetical;
                            this.selected = 0;
                            this.scroll.set_offset(point(px(0.), px(0.)));
                            cx.notify();
                        }))
                        .child(if self.alphabetical { "Original order" } else { "A–Z" }),
                )
            });
        div().size_full().flex().flex_col().gap(px(4.)).child(header).child(grid)
    }
}

/// Tile size and keyboard stride use the same available width, in logical pixels.
fn drawer_metrics(t: &mut Theme, width: f32) -> usize {
    let content = (width.min(DRAWER_WIDTH) - 2. * (DRAWER_PADDING + DRAWER_BORDER)).max(1.);
    let label = t.type_scale.tile_label;
    let m = &mut t.metrics;
    let min_width = m.tile_width.max(11. * label);
    let columns = (((content + TILE_GAP) / (min_width + TILE_GAP)).floor() as usize).max(1);
    m.tile_width = ((content + TILE_GAP) / columns as f32 - TILE_GAP).floor();
    m.tile_height = m.tile_height.max(m.icon_plate + 3.9 * label + 32.);
    columns
}

pub struct Drawer {
    motion: super::OverlayMotion,
    store: Entity<Store>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    columns: usize,
    outline: TileFocus,
    menu: Option<(MenuState, AppEntry)>,
    _subscriptions: Vec<Subscription>,
}

impl Drawer {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.subscribe(&store, |this, store, event, cx| {
                if *event == StoreEvent::Drawer {
                    this.menu = None;
                    this.scroll.set_offset(point(px(0.), px(0.)));
                    cx.notify();
                } else if matches!(event, StoreEvent::Apps | StoreEvent::Icons)
                    && let Some(drawer) = &store.read(cx).drawer
                {
                    if *event == StoreEvent::Apps {
                        this.scroll.scroll_to_item(drawer.selected);
                    }
                    cx.notify();
                }
            }),
        ];
        Self {
            motion: super::OverlayMotion::new(false),
            store,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            columns: 1,
            outline: TileFocus::default(),
            menu: None,
            _subscriptions: subscriptions,
        }
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.store.update(cx, |store, _| {
            if let Some(drawer) = store.drawer.as_mut() {
                drawer.search(query);
            }
        });
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drawer) = &self.store.read(cx).drawer else { return };
        let keystroke = &event.keystroke;
        match keystroke.key.as_str() {
            "enter" => {
                if let Some(app) = drawer.selected_app().cloned() {
                    self.store.update(cx, |store, cx| {
                        store.launch(&app, false, cx);
                        store.set_drawer(false, cx);
                    });
                }
            }
            "f10" if keystroke.modifiers.shift => {
                if let Some(app) = drawer.selected_app().cloned() {
                    let origin = self.scroll.bounds_for_item(drawer.selected).map(|b| b.center()).unwrap_or_default();
                    self.menu = Some((MenuState::open(origin, window, cx), app));
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "backspace" => {
                let mut query = drawer.query.clone();
                query.pop();
                self.set_query(query, cx);
            }
            key @ ("left" | "right" | "up" | "down" | "home" | "end") => {
                let next = step(drawer.selected, drawer.results.len(), self.columns, key);
                if next != drawer.selected {
                    self.store.update(cx, |store, _| {
                        if let Some(drawer) = &mut store.drawer {
                            drawer.selected = next;
                        }
                    });
                    self.scroll.scroll_to_item(next);
                    cx.notify();
                }
            }
            _ => {
                let modifiers = keystroke.modifiers;
                if modifiers.control || modifiers.alt || modifiers.platform {
                    return;
                }
                if let Some(typed) = keystroke.key_char.as_ref().filter(|c| c.chars().all(|c| !c.is_control()))
                    && drawer.query.chars().count() < 64
                {
                    self.set_query(drawer.query.clone() + typed, cx);
                }
            }
        }
    }
}

impl Focusable for Drawer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Drawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut t = (*theme(cx)).clone();
        self.columns = drawer_metrics(&mut t, f32::from(window.viewport_size().width));
        let open = self.store.read(cx).drawer.is_some();
        let progress = self.motion.sample(open, window, cx);
        // Keep the content width fixed while the outer frame grows. A
        // single-column reflow under the pointer would move every hit target.
        let width = f32::from(window.viewport_size().width).min(DRAWER_WIDTH);
        let inset = width * 0.02 * (1. - progress);
        let Some(drawer) = &self.store.read(cx).drawer else { return self.motion.scrim(progress) };
        let translucent = t.color.glass_elevated.alpha() < 1.;
        self.motion.dim = if translucent { 0.45 } else { 0. };
        let query = drawer.query.clone();
        let selected = drawer.selected;
        let found = drawer.results.clone();
        let focused = self.focus.is_focused(window);
        let count = found.len();
        let outline = self.outline.outline(&t, (focused && count > 0).then_some(selected), self.columns, window, cx);
        let tiles = found
            .iter()
            .enumerate()
            .map(|(index, app)| {
                let launch = app.clone();
                let context = app.clone();
                tile(&t, &self.store, app, true, focused && index == selected, (index, count), cx)
                    .when(translucent && progress < 1., |tile| {
                        let delay = glide::stagger(index, count.min(24)).as_secs_f32() / 0.12;
                        tile.opacity(((progress - delay) / (1. - delay)).clamp(0., 1.))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.store.update(cx, |store, cx| {
                            store.launch(&launch, false, cx);
                            store.set_drawer(false, cx);
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            window.prevent_default();
                            this.store.update(cx, |store, _| {
                                if let Some(drawer) = &mut store.drawer {
                                    drawer.selected = index;
                                }
                            });
                            let menu = MenuState::open(event.position, window, cx);
                            this.menu = Some((menu, context.clone()));
                            cx.notify();
                        }),
                    )
            })
            .collect::<Vec<_>>();
        let menu = self.menu.as_ref().map(|(menu, app)| {
            let entity = cx.entity().downgrade();
            let label = format!("{} options", app.name);
            render_menu(&t, "drawer-menu", label, menu, app_menu(&self.store, app, cx), window, move |window, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if let Some((menu, _)) = this.menu.take() {
                        menu.restore_focus(window, cx);
                    }
                    cx.notify();
                });
            })
        });
        let close_store = self.store.clone();
        let search: SharedString = if query.is_empty() { SEARCH_PLACEHOLDER.into() } else { query.clone().into() };
        let show_title = f32::from(window.viewport_size().width) >= t.type_scale.body * 35.;
        let header = div()
            .flex()
            .items_center()
            .flex_none()
            .gap(px(20.))
            .when(show_title, |header| {
                header.child(
                    div()
                        .flex_none()
                        .text_size(px(t.type_scale.body))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("All apps"),
                )
            })
            .child(
                island(&t)
                    .flex_1()
                    .min_w_0()
                    .h(px((t.type_scale.body * 1.5 + 16.).max(40.)))
                    .px(px(14.))
                    .gap(px(10.))
                    .border_color(if focused { hsla(t.color.accent_bright) } else { hsla(t.color.hairline) })
                    .child(icon(glyph::SEARCH, 16., hsla(t.color.accent_bright)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(t.type_scale.body))
                            .text_color(if query.is_empty() {
                                hsla(t.color.text_secondary)
                            } else {
                                hsla(t.color.text_primary)
                            })
                            .child(search),
                    )
                    .when(focused && !query.is_empty(), |field| {
                        field.child(
                            div()
                                .flex_none()
                                .ml(px(-8.))
                                .w(px(2.))
                                .h(px(t.type_scale.body * 1.25))
                                .bg(hsla(t.color.accent_bright)),
                        )
                    }),
            );
        let apps_list = div()
            .id("drawer-scroll")
            .relative()
            .role(Role::ListBox)
            .aria_label("Apps")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_wrap()
            .content_start()
            .gap(px(TILE_GAP))
            .children(tiles)
            .children(outline)
            .when(count == 0, |list| {
                list.child(
                    div()
                        .text_size(px(t.type_scale.body))
                        .text_color(hsla(t.color.text_secondary))
                        .child(if self.store.read(cx).apps_loaded { "No matching apps" } else { "Loading apps…" }),
                )
            });
        div()
            .id("drawer-backdrop")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .bg(hsla(t.color.wallpaper_top).alpha(if t.color.glass_elevated.alpha() == 1. {
                1.
            } else {
                0.45 * progress
            }))
            .on_mouse_down(MouseButton::Left, move |_, _, cx| close_store.update(cx, |s, cx| s.set_drawer(false, cx)))
            .child(
                div()
                    .id("drawer")
                    .role(Role::Dialog)
                    .aria_label("All apps")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(width - 2. * inset))
                    .when(translucent, |s| s.opacity(progress))
                    .max_w_full()
                    .h(gpui::relative(0.78 * (0.96 + 0.04 * progress)))
                    .max_h(px(660.))
                    .flex()
                    .flex_col()
                    .p(px(DRAWER_PADDING))
                    .px(px(DRAWER_PADDING - inset))
                    .rounded(px(t.metrics.card_radius + 4.))
                    .bg(crate::theme::elevated_fill(&t))
                    .border_1()
                    .border_color(hsla(t.color.hairline))
                    .shadow(crate::theme::popover_shadow(&t))
                    .child(
                        // Keyboard focus sits here, on the search: typing filters, the arrow keys move through the
                        // apps (announced as the active descendant), so a screen reader hears it as a search box.
                        div()
                            .id("drawer-search")
                            .role(Role::ComboBox)
                            .aria_label("Search apps")
                            .aria_value(SharedString::from(query.clone()))
                            .aria_placeholder(SEARCH_PLACEHOLDER)
                            // As in Quick Access: the list is always in the tree, and an empty one counts as collapsed.
                            .aria_expanded(count > 0)
                            .track_focus(&self.focus)
                            .on_key_down(cx.listener(Self::on_key))
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .child(header)
                            .child(apps_list)
                            .when_some(found.get(selected), |panel, app| {
                                // A keyboard user can read a long tile name without hovering it.
                                panel.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(t.type_scale.label))
                                        .line_height(px(t.type_scale.label * 1.3))
                                        .h(px(t.type_scale.label * 2.6))
                                        .text_color(hsla(t.color.text_secondary))
                                        .line_clamp(2)
                                        .child(app.name.clone()),
                                )
                            }),
                    )
                    .children(menu),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{AppEntry, DRAWER_BORDER, DRAWER_PADDING, DRAWER_WIDTH, TILE_GAP, Theme, drawer_metrics, step};
    use crate::store::Drawer;

    #[test]
    fn launcher_search_navigation_and_reopening_use_the_displayed_apps() {
        let apps: Vec<_> = ["Visual Studio Code", "Code Insiders", "Code", "Studio", "Code Preview"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| AppEntry { id: i.to_string(), name: name.into(), launch: None, target: None })
            .collect();
        let mut current = None;
        assert!(Drawer::set_open(&mut current, true, || apps.as_slice().into()));
        let drawer = current.as_mut().unwrap();
        assert_eq!(&*drawer.results, &apps);
        drawer.search("code".into());
        assert_eq!(drawer.selected_app(), Some(&apps[2]));
        drawer.selected = step(drawer.selected, drawer.results.len(), 2, "right");
        drawer.selected = step(drawer.selected, drawer.results.len(), 2, "down");
        assert_eq!(drawer.selected_app().unwrap().launch_uri(), apps[0].launch_uri());
        drawer.search("xyz".into());
        assert!(drawer.selected_app().is_none());
        assert!(Drawer::set_open(&mut current, false, || unreachable!()));
        assert!(current.is_none());
        assert!(Drawer::set_open(&mut current, true, || apps.as_slice().into()));
        let reopened = current.unwrap();
        assert!(reopened.query.is_empty());
        assert_eq!(reopened.selected_app(), Some(&apps[0]));
    }

    #[test]
    fn launcher_arrows_follow_wrapped_rows_at_every_text_size() {
        for width in [320_f32, 500., 760., 1100., 1920.] {
            for scale in [1., 1.5, 2.25] {
                let mut t = Theme::default();
                t.type_scale.tile_label *= scale;
                let columns = drawer_metrics(&mut t, width);
                let content = width.min(DRAWER_WIDTH) - 2. * (DRAWER_PADDING + DRAWER_BORDER);
                let stride = t.metrics.tile_width + TILE_GAP;
                assert_eq!(((content + TILE_GAP) / stride).floor() as usize, columns);
                assert!(t.metrics.tile_height >= t.metrics.icon_plate + 3.9 * t.type_scale.tile_label + 32.);
            }
        }
    }

    #[test]
    fn arrows_move_through_a_wrapped_grid() {
        // 10 items, 4 columns: rows 0-3, 4-7, 8-9.
        assert_eq!(step(0, 10, 4, "right"), 1);
        assert_eq!(step(0, 10, 4, "left"), 0);
        assert_eq!(step(1, 10, 4, "down"), 5);
        assert_eq!(step(5, 10, 4, "down"), 9);
        assert_eq!(step(7, 10, 4, "down"), 7); // No item below.
        assert_eq!(step(9, 10, 4, "up"), 5);
        assert_eq!(step(2, 10, 4, "up"), 2);
        assert_eq!(step(9, 10, 4, "right"), 9);
        assert_eq!(step(4, 10, 4, "end"), 9);
        assert_eq!(step(4, 0, 4, "right"), 0);
    }
}
