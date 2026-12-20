//! The desktop, as strictly separate entities. `HomeView` only lays them out: it holds no ticking state, so a
//! clock tick, a telemetry sample or a projects change repaints only its own entity, never the wallpaper,
//! the grid or the other cards. Fixed-size entities are embedded with `.cached()` so GPUI reuses their
//! subtree until they are notified.

mod apps;
mod aurora;
mod bar_popup;
mod cards;
mod code_setup;
mod control_center;
mod desktop;
pub(crate) mod dock;
mod edge_dock;
pub(crate) mod stage;
pub use edge_dock::watch_edge;
mod dock_preview;
mod files;
mod live;
mod media;
mod notifications;
mod osd;
mod palette;
mod places;
mod plugin_surface;
mod space;
pub(crate) mod switcher;
mod telemetry;
pub(crate) mod top_bar;
mod tray;
pub(crate) mod widgets;

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyView, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Render, SharedString, StyleRefinement, Styled, Subscription, Window,
    canvas, div, linear_color_stop, linear_gradient, point, px, size,
};
use helios_ipc::shell::ShellMessage;
use helios_theme::Theme;

use crate::clock::{self, Minute};
use crate::store::{Store, StoreEvent};
use crate::theme::{ThemeGlobal, hsla, theme};
use crate::{CloseOverlay, OpenDrawer, OpenQuickAccess, ToggleTelemetry, ToggleWindowed};

/// Local time as minutes since midnight. `HELIOS_SHELL_TIME=HH:MM` pins it, for screenshots and checks.
pub fn now_minute() -> Minute {
    if let Some(fixed) = std::env::var("HELIOS_SHELL_TIME").ok().and_then(|t| clock::parse_hhmm(&t)) {
        return fixed;
    }
    let (hour, minute) = crate::win32::local_time();
    clock::minute_of_day(hour, minute)
}

/// Time until the next minute starts (plus a little, so the tick lands inside the new minute).
pub fn until_next_minute() -> std::time::Duration {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let into_minute = now.as_millis() % 60_000;
    std::time::Duration::from_millis((60_000 - into_minute) as u64 + 50)
}

pub fn apply_hub_message(store: &mut Store, session: u64, message: ShellMessage, cx: &mut Context<Store>) {
    match message {
        ShellMessage::Mode { mode } => store.set_mode(mode, cx),
        ShellMessage::ThemeChanged => cx.defer(reload_theme),
        ShellMessage::PinFolder { path, .. } => store.edit_legacy_project(&path, true, cx),
        ShellMessage::UnpinFolder { path, .. } => store.edit_legacy_project(&path, false, cx),
        ShellMessage::ProjectEditResult { request_id, error, retryable } => {
            store.project_edit_result(session, request_id, error, retryable, cx);
        }
        ShellMessage::Show { windowed } => store.request_present(windowed, cx),
        ShellMessage::Launch { target } => {
            let _ = crate::win32::shell_open(&target, None, None, None);
        }
        ShellMessage::DisplayOff => {
            if let Some(hwnd) = store.hwnd {
                crate::win32::display_off(hwnd);
            }
        }
        ShellMessage::Lock => {
            let _ = crate::win32::lock();
        }
        // Shell → hub only, or handled by the pipe itself.
        ShellMessage::Hello { .. }
        | ShellMessage::HubClosing
        | ShellMessage::OpenSettings { .. }
        | ShellMessage::RunningApps { .. }
        | ShellMessage::Tiling { .. } => {}
    }
}

/// Re-reads theme.json. A bad edit keeps the current theme and shows why; the next good edit clears it.
pub fn reload_theme(cx: &mut App) {
    let path = cx.global::<ThemeGlobal>().path.clone();
    let global = cx.global_mut::<ThemeGlobal>();
    match Theme::load(&path) {
        Ok(theme) => {
            global.base = Arc::new(crate::theme::resolve_fonts(theme, &global.installed_fonts));
            global.error = None;
        }
        // Keep the last good theme.json, and still follow the Windows settings that may have changed.
        Err(error) => global.error = Some(SharedString::from(error.to_string())),
    }
    recompose_theme(cx);
}

/// Composes the drawn themes again from the loaded theme.json, without reading it: for a change in Windows'
/// accessibility settings or in the island, which leave the file as it is.
pub fn recompose_theme(cx: &mut App) {
    let island = crate::pixelperch::active(cx);
    let system = crate::access::system();
    let global = cx.global::<ThemeGlobal>();
    let (mut theme, mut bar) = crate::theme::compose(&global.base, &global.installed_fonts, &system, island.as_deref());
    let dock = crate::theme::DockAppearance::resolve(
        global.dock_preferences,
        crate::pixelperch::dock_look(cx),
        theme.metrics.dock_bottom_margin,
    );
    theme.metrics.dock_bottom_margin = dock.gap;
    if let Some(bar) = &mut bar {
        bar.metrics.dock_bottom_margin = dock.gap;
    }
    crate::tile_overlay::set_accent(theme.color.accent_bright.to_rgba_u32() >> 8);
    let theme_changed = *global.theme != theme;
    // Without the island the bar draws with the shell's own theme: one Arc, not a copy.
    let bar_changed =
        bar.as_ref().map_or(!Arc::ptr_eq(&global.bar, &global.theme) || theme_changed, |bar| *global.bar != *bar);
    if !theme_changed && !bar_changed && global.dock == dock {
        return;
    }
    let global = cx.global_mut::<ThemeGlobal>();
    global.dock = dock;
    if theme_changed {
        global.theme = Arc::new(theme);
    }
    if bar_changed {
        global.bar = bar.map_or_else(|| global.theme.clone(), Arc::new);
    }
}

/// Wallpaper owns its own cached layers and animation frames, independently of HomeView.
pub struct Wallpaper {
    live: live::Live,
    horizon: Option<crate::wallpaper::Picture>,
    horizon_task: Option<gpui::Task<()>>,
    store: Entity<Store>,
    _subscriptions: Vec<Subscription>,
}

impl Wallpaper {
    // Notify this cached entity once the artwork is ready, even if the desktop is idle.
    fn load_horizon(&mut self, cx: &mut Context<Self>) {
        if self.horizon_task.is_some() {
            return;
        }
        let renderer = cx.svg_renderer();
        let image = cx.background_spawn(async move {
            let (w, h) = crate::win32::primary_screen_pixels();
            let scale = (w as f32 / 1920.).max(h as f32 / 1152.).clamp(1., 2.);
            let image = renderer.render_single_frame(include_bytes!("../../assets/horizon.svg"), scale).ok()?;
            let size = image.size(0);
            let pixels = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                size.width.into(),
                size.height.into(),
                image.as_bytes(0)?,
            )?;
            let blurred = crate::wallpaper::backdrop(&pixels, None);
            Some(crate::wallpaper::Picture { image, blurred, scrim: 0. })
        });
        self.horizon_task = Some(cx.spawn(async move |this, cx| {
            if let Some(image) = image.await {
                let _ = this.update(cx, |this, cx| {
                    this.horizon = Some(image);
                    cx.notify();
                });
            }
        }));
    }

    pub(crate) fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        Self {
            live: live::Live::default(),
            horizon: None,
            horizon_task: None,
            _subscriptions: vec![
                cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
                cx.subscribe(&store, |_, _, event, cx| {
                    if matches!(event, StoreEvent::Wallpaper | StoreEvent::Drawer | StoreEvent::Palette) {
                        cx.notify();
                    }
                }),
            ],
            store,
        }
    }

    /// The Windows wallpaper under a scrim of the theme's sky: an even veil whose strength follows the picture's
    /// brightness, deepened behind the menu bar and the dock so their text reads on any picture.
    fn picture(t: &Theme, picture: &crate::wallpaper::Picture, overlay: bool) -> gpui::Div {
        use gpui::StyledImage as _;
        let veil = hsla(t.color.wallpaper_top);
        div()
            .size_full()
            .relative()
            .bg(veil)
            .child(
                gpui::img(gpui::ImageSource::Render(if overlay {
                    picture.blurred.clone()
                } else {
                    picture.image.clone()
                }))
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(gpui::ObjectFit::Cover),
            )
            .child(div().absolute().inset_0().bg(veil.opacity(picture.scrim)))
            .child(div().absolute().top_0().left_0().right_0().h(gpui::relative(0.28)).bg(linear_gradient(
                180.,
                linear_color_stop(veil.opacity(0.45), 0.),
                linear_color_stop(veil.opacity(0.), 1.),
            )))
            .child(div().absolute().bottom_0().left_0().right_0().h(gpui::relative(0.3)).bg(linear_gradient(
                0.,
                linear_color_stop(veil.opacity(0.5), 0.),
                linear_color_stop(veil.opacity(0.), 1.),
            )))
    }
}

/// How many stars the wallpaper scatters. Few and dim: the sky is depth, not decoration.
pub const STAR_COUNT: u32 = 72;

/// Deterministic star field: positions in 0–1 and a brightness, from a small integer hash.
fn stars() -> impl Iterator<Item = (f32, f32, f32)> {
    (0u32..STAR_COUNT).map(|i| {
        let hash = |seed: u32| {
            let mut x = i.wrapping_mul(0x9E37_79B9) ^ seed;
            x ^= x >> 15;
            x = x.wrapping_mul(0x2C1B_3C6D);
            x ^= x >> 12;
            (x & 0xFFFF) as f32 / 65535.0
        };
        let y = hash(0xA5A5) * hash(0x1234).max(0.35); // Denser near the top of the sky.
        (hash(0x5EED), y, 0.2 + 0.5 * hash(0xBEEF))
    })
}

impl Render for Wallpaper {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let overlay = self.store.read(cx).drawer.is_some() || self.store.read(cx).palette_open;
        let scene = live::Scene::of(self.store.read(cx).state.wallpaper);
        if let Some(scene) = scene.filter(|_| t.color.catchlight.alpha() > 0.) {
            return self.live.render(scene, overlay, window, cx).into_any_element();
        }
        self.live.release(window);
        if let Some(picture) = self.store.read(cx).wallpaper.as_ref() {
            return Self::picture(&t, picture, overlay).into_any_element();
        }
        use gpui::StyledImage as _;
        let star = hsla(t.color.star);
        let nebula = hsla(t.color.nebula);
        let horizon =
            t.preset_name() == Some(helios_theme::PIXELPERCH) && t.color == helios_theme::Colors::pixelperch();
        if horizon {
            self.load_horizon(cx);
        }
        div()
            .size_full()
            .bg(linear_gradient(
                180.,
                linear_color_stop(hsla(t.color.wallpaper_top), 0.),
                linear_color_stop(hsla(t.color.wallpaper_bottom), 1.),
            ))
            // The original glass horizon belongs only to the PixelPerch preset. System contrast,
            // custom palettes and the user's own wallpaper keep their existing backgrounds.
            .children(self.horizon.as_ref().filter(|_| horizon).map(|image| {
                gpui::img(gpui::ImageSource::Render(if overlay { image.blurred.clone() } else { image.image.clone() }))
                    .absolute()
                    .inset_0()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        // The nebula: one luminance falloff from the upper horizon, gone by mid-screen.
                        let upper = gpui::Bounds::new(bounds.origin, size(bounds.size.width, bounds.size.height * 0.5));
                        window.paint_quad(gpui::fill(upper, gpui::transparent_black()).background(linear_gradient(
                            180.,
                            linear_color_stop(nebula, 0.),
                            linear_color_stop(nebula.opacity(0.), 1.),
                        )));
                        for (x, y, brightness) in
                            stars().take(if !overlay && star.a > 0. { STAR_COUNT as usize } else { 0 })
                        {
                            let side = if brightness > 0.66 { 1.6 } else { 1.0 };
                            let origin = point(
                                bounds.origin.x + bounds.size.width * x,
                                bounds.origin.y + bounds.size.height * y * 0.7,
                            );
                            let dot = gpui::Bounds::new(origin, size(px(side), px(side)));
                            window.paint_quad(gpui::fill(dot, star.opacity(brightness * 0.6)).corner_radii(px(side)));
                        }
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }
}

pub struct HomeView {
    store: Entity<Store>,
    focus: FocusHandle,
    wallpaper: Entity<Wallpaper>,
    stage_open: bool,
    top_bar: Entity<top_bar::TopBar>,
    grid: Entity<apps::AppGrid>,
    files: Option<Entity<files::Files>>,
    plugin_cards: Entity<plugin_surface::PluginSurface>,
    widgets: Entity<desktop::DesktopCanvas>,
    dock: Entity<dock::Dock>,
    drawer: Entity<apps::Drawer>,
    before_search: Option<FocusHandle>,
    palette: Entity<palette::Palette>,
    osd: Entity<osd::VolumeOsd>,
    /// Right-click context menu on the desktop background (available across the whole desktop, even with widgets hidden).
    desktop_menu: Option<places::DesktopMenu>,
    /// A touch that started at a screen edge, and where (see `edge.rs`).
    swipe: Option<(crate::edge::Edge, (f32, f32))>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let plate = theme(cx).metrics.icon_plate;
        store.update(cx, |store, cx| store.fit_icons(window.scale_factor(), plate, window, cx));
        let grid = cx.new(|cx| apps::AppGrid::new(store.clone(), window, cx));
        let dock = cx.new(|cx| dock::Dock::new(store.clone(), window, cx));
        let initial = if store.read(cx).show_grid() {
            grid.read(cx).focus_handle(cx)
        } else {
            dock.read(cx).launcher_focus.clone()
        };
        window.focus(&initial, cx);
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            // Only layout-level changes repaint the root: the drawer opening or closing.
            cx.subscribe_in(&store, window, |this, _, event, window, cx| match event {
                StoreEvent::Drawer | StoreEvent::Palette => {
                    this.desktop_menu = None;
                    if let Some(files) = &this.files {
                        files.update(cx, |files, cx| files.dismiss_menu(window, cx));
                    }
                    let store = this.store.read(cx);
                    let palette = this.palette.read(cx).focus_handle(cx);
                    let drawer = this.drawer.read(cx).focus_handle(cx);
                    // Quick Access can hand off to All apps. Remember the original control across both events.
                    if store.palette_open || store.drawer.is_some() {
                        if this.before_search.is_none() {
                            this.before_search =
                                window.focused(cx).or_else(|| Some(this.dock.read(cx).launcher_focus.clone()));
                        }
                        window.focus(if store.palette_open { &palette } else { &drawer }, cx);
                    } else {
                        let previous = this.before_search.take();
                        if palette.contains_focused(window, cx)
                            || drawer.contains_focused(window, cx)
                            || window.focused(cx).is_none()
                        {
                            let target = previous
                                .filter(|h| h.is_rendered(window))
                                .unwrap_or_else(|| this.dock.read(cx).launcher_focus.clone());
                            window.focus(&target, cx);
                        }
                    }
                    cx.notify();
                }
                StoreEvent::Mode
                | StoreEvent::ShortcutVisibility
                | StoreEvent::Workspace
                | StoreEvent::WorkspaceAvailability => {
                    if this.files.is_some() {
                        this.close_files(window, cx);
                    }
                    let grid = this.grid.read(cx).focus_handle(cx);
                    if this.store.read(cx).show_grid() {
                        if *event == StoreEvent::ShortcutVisibility {
                            window.focus(&grid, cx);
                        }
                    } else if grid.contains_focused(window, cx) {
                        let launcher = this.dock.read(cx).launcher_focus.clone();
                        window.focus(&launcher, cx);
                    }
                    cx.notify();
                }
                StoreEvent::Present => {
                    if let Some(windowed) = this.store.update(cx, |store, _| store.take_pending_present()) {
                        if let Some(windowed) = windowed {
                            this.store.update(cx, |store, cx| store.set_windowed(windowed, window, cx));
                        }
                        if let Some(hwnd) = this.store.read(cx).hwnd {
                            crate::win32::present_window(hwnd);
                        }
                        window.activate_window();
                    }
                }
                StoreEvent::ReturnToWindows => {
                    this.store.update(cx, |store, cx| store.set_windowed(true, window, cx));
                    window.minimize_window();
                }
                StoreEvent::ResetView => {
                    this.close_files(window, cx);
                    if let Some(menu) = this.desktop_menu.take() {
                        menu.state.restore_focus(window, cx);
                    }
                    cx.notify();
                }
                StoreEvent::Widgets => {
                    let editing = this.store.read(cx).editing_widgets;
                    if editing != this.stage_open {
                        this.stage_open = editing;
                        if editing {
                            window.focus(&this.focus, cx);
                        } else if !this.store.read(cx).palette_open && this.store.read(cx).drawer.is_none() {
                            let launcher = this.dock.read(cx).launcher_focus.clone();
                            window.focus(&launcher, cx);
                        }
                    }
                    cx.notify()
                }
                StoreEvent::WidgetVisibility => cx.notify(),
                StoreEvent::Windowed => {
                    // The island sits in the bar only while the desktop fills the screen.
                    let presented = !this.store.read(cx).state.windowed;
                    crate::winkey::set_presented(presented);
                    crate::pixelperch::set_presented(presented, cx);
                    cx.notify();
                }
                _ => {}
            }),
            // The reserved app-bar space follows the bar and dock sizes: a theme edit or a display-scale change moves it.
            cx.observe_global_in::<ThemeGlobal>(window, |this, window, cx| {
                let scale = window.scale_factor();
                let plate = theme(cx).metrics.icon_plate;
                this.store.update(cx, |store, cx| {
                    store.fit_icons(scale, plate, window, cx);
                    store.apply_takeover(scale, cx);
                });
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                let scale = window.scale_factor();
                let plate = theme(cx).metrics.icon_plate;
                this.store.update(cx, |store, cx| {
                    store.fit_icons(scale, plate, window, cx);
                    store.apply_takeover(scale, cx);
                });
            }),
            // Quick Access is a transient surface: switching away closes it and forgets where it was summoned from.
            // A check started with `HELIOS_SHELL_QUERY` or `HELIOS_SHELL_OPEN=code-workspace` keeps it open, since a
            // background launch loses the foreground.
            cx.observe_window_activation(window, |this, window, cx| {
                let check = std::env::var_os("HELIOS_SHELL_QUERY").is_some()
                    || std::env::var("HELIOS_SHELL_OPEN").is_ok_and(|v| v == "code-workspace");
                if !window.is_window_active() && !check {
                    this.store.update(cx, |store, cx| {
                        store.clear_summoner();
                        store.set_palette(false, cx);
                    });
                }
            }),
        ];
        Self {
            swipe: None,
            wallpaper: cx.new(|cx| Wallpaper::new(store.clone(), cx)),
            osd: cx.new(|cx| osd::VolumeOsd::new(store.clone(), window, cx)),
            stage_open: false,
            top_bar: cx.new(|cx| top_bar::TopBar::new(store.clone(), window.window_handle(), window, cx)),
            widgets: cx.new(|cx| desktop::DesktopCanvas::new(store.clone(), window, cx)),
            dock,
            before_search: None,
            drawer: cx.new(|cx| apps::Drawer::new(store.clone(), cx)),
            palette: cx.new(|cx| palette::Palette::new(store.clone(), cx)),
            desktop_menu: None,
            plugin_cards: cx.new(|cx| plugin_surface::PluginSurface::workspace(store.clone(), cx)),
            grid,
            files: None,
            store,
            focus,
            _subscriptions: subscriptions,
        }
    }
}

fn full() -> StyleRefinement {
    StyleRefinement::default().size_full()
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let m = t.metrics.clone();
        let viewport = window.viewport_size();
        // The widget canvas takes whole cells of the right-hand column and of the height left between the top bar
        // and the dock; the store keeps its size so layout edits are checked against what is on screen.
        let id = stage::display_key(window, cx);
        if self.store.read(cx).stage_display != id {
            self.store.update(cx, |s, cx| {
                s.stage_display = id;
                s.apply_takeover(window.scale_factor(), cx);
                s.stage_target = None;
                cx.emit(StoreEvent::Widgets);
            });
        }
        let layout = stage::layout(&self.store, window, cx);
        let editing = self.store.read(cx).editing_widgets;
        let (_, bounds) = layout.bounds(&m);
        let pad = f32::from(layout.margin);
        let inner_width = f32::from(viewport.width) - bounds.left - bounds.right - 2. * pad;
        let body_top = bounds.top + m.margin_top + 2. * pad;
        let widget_lift = (m.margin_top - desktop::EDGE).max(0.);
        let body_height = f32::from(viewport.height) - body_top + widget_lift - bounds.bottom;
        let cells = desktop::canvas_cells(&t, desktop::canvas_budget(&t, inner_width), body_height);
        if self.store.read(cx).widget_canvas != cells {
            self.store.update(cx, |store, cx| {
                store.widget_canvas = cells;
                cx.emit(StoreEvent::Widgets)
            });
        }
        let canvas_width = desktop::canvas_width(&t, cells.0);
        let collapsed = self.store.read(cx).widgets_collapsed;
        let show_grid = self.store.read(cx).show_grid();
        let available = inner_width
            - m.margin_x
            - if collapsed { m.margin_x } else { m.margin_x.min(desktop::EDGE) + canvas_width + 32. };
        let places = places::layout(available, body_height - widget_lift, self.store.read(cx).state.hide_places);
        let menu_closed = self.desktop_menu.is_none();
        let drawer_open = self.store.read(cx).drawer.is_some();
        let palette_open = self.store.read(cx).palette_open;
        let ui = crate::theme::ui_text(&t);

        let full_screen = !self.store.read(cx).state.windowed;
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let reactive = live::Scene::of(self.store.read(cx).state.wallpaper).is_some()
            && !palette_open
            && !drawer_open
            && menu_closed;
        let wallpaper = self.wallpaper.clone();
        ui.id("home")
            .when(reactive, |ui| {
                ui.on_mouse_move(move |event, window, cx| {
                    if event.pressed_button.is_none() && window.is_window_active() {
                        wallpaper.update(cx, |wall, cx| wall.live.follow(event.position, window, cx));
                    }
                })
            })
            .key_context("HeliosShell")
            .track_focus(&self.focus)
            // Edge swipes, seen before the views under the finger take the touch.
            .capture_any_mouse_down(cx.listener(move |this, event: &gpui::MouseDownEvent, _, _| {
                let (x, y) = (f32::from(event.position.x), f32::from(event.position.y));
                this.swipe = (full_screen && crate::touch::from_touch())
                    .then(|| crate::edge::start(x, y, width, height).map(|edge| (edge, (x, y))))
                    .flatten();
            }))
            .capture_any_mouse_up(cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                let Some((edge, from)) = this.swipe.take() else { return };
                let to = (f32::from(event.position.x), f32::from(event.position.y));
                if crate::edge::completes(edge, from, to) {
                    this.store.update(cx, |store, cx| match edge {
                        crate::edge::Edge::Left => store.set_palette(true, cx),
                        crate::edge::Edge::Right => store.open_control_center(cx),
                        crate::edge::Edge::Top => store.open_notifications(cx),
                    });
                }
            }))
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if menu_closed
                    && !drawer_open
                    && !palette_open
                    && key.key.eq_ignore_ascii_case("e")
                    && key.modifiers.control
                    && key.modifiers.shift
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                {
                    this.store.update(cx, |s, cx| s.set_editing_widgets(!s.editing_widgets, cx));
                    cx.stop_propagation();
                    return;
                }
                if menu_closed && !drawer_open && !palette_open && key.key == "f10" && key.modifiers.shift {
                    this.open_desktop_menu(places::Page::Desktop, point(px(width / 2.), px(height / 2.)), window, cx);
                    cx.stop_propagation();
                    return;
                }
                if !drawer_open
                    && !palette_open
                    && key.key == "tab"
                    && !key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                {
                    if key.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleTelemetry, _, cx| {
                this.store.update(cx, |store, cx| store.toggle_telemetry(cx));
            }))
            .on_action(cx.listener(|this, _: &ToggleWindowed, window, cx| {
                this.store.update(cx, |store, cx| store.toggle_windowed(window, cx));
            }))
            .on_action(cx.listener(|this, _: &OpenDrawer, _, cx| {
                this.store.update(cx, |store, cx| store.set_drawer(store.drawer.is_none(), cx));
            }))
            .on_action(cx.listener(|this, _: &OpenQuickAccess, _, cx| {
                this.store.update(cx, |store, cx| {
                    let open = !store.palette_open;
                    store.set_palette(open, cx);
                });
            }))
            .on_action(cx.listener(move |this, _: &CloseOverlay, window, cx| {
                if this.files.is_some() && !drawer_open && !palette_open && !this.store.read(cx).editing_widgets {
                    this.close_files(window, cx);
                    return;
                }
                this.store.update(cx, |store, cx| {
                    // Escape with nothing left open hands the foreground back to the app Quick Access came from.
                    if store.drawer.is_some() {
                        store.set_drawer(false, cx);
                        store.return_to_summoner();
                    } else if store.editing_widgets {
                        store.set_editing_widgets(false, cx);
                    } else {
                        store.return_to_summoner();
                    }
                });
                this.dock.update(cx, |dock, cx| dock.dismiss(cx));
            }))
            // Pointer use means the user stayed: Escape no longer jumps back to the summoning app.
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.store.update(cx, |store, _| store.clear_summoner());
            }))
            .size_full()
            .relative()
            .bg(hsla(t.color.wallpaper_top))
            .child(div().absolute().inset_0().child(AnyView::from(self.wallpaper.clone()).cached(full())))
            .child(
                div()
                    .absolute()
                    .top(px(bounds.top + pad))
                    .bottom(px(bounds.bottom + pad))
                    .left(px(bounds.left + pad))
                    .right(px(bounds.right + pad))
                    .flex()
                    .flex_col()
                    .pl(px(m.margin_x))
                    .pr(px(if collapsed { m.margin_x } else { m.margin_x.min(desktop::EDGE) }))
                    .pt(px(m.margin_top))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            this.open_desktop_menu(places::Page::Desktop, event.position, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_row()
                            .gap(px(32.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .when(editing, |column| column.child(self.editor(&t, cx)))
                                    .when_some(self.files.clone().filter(|_| !editing), |column, files| {
                                        column.child(files)
                                    })
                                    .when(!editing && self.files.is_none(), |column| {
                                        column
                                            .when_some(places, |column, labels| {
                                                column.child(self.places(&t, labels, cx))
                                            })
                                            // The active workspace's plugin cards, above its apps.
                                            .child(self.plugin_cards.clone())
                                            .when(show_grid, |column| {
                                                column.child(
                                                    div()
                                                        .flex_1()
                                                        .min_h_0()
                                                        .child(AnyView::from(self.grid.clone()).cached(full())),
                                                )
                                            })
                                    }),
                            )
                            .when(!collapsed, |row| {
                                row.child(
                                    div()
                                        .mt(px(-widget_lift))
                                        .w(px(canvas_width))
                                        .flex_none()
                                        .min_h_0()
                                        .child(AnyView::from(self.widgets.clone()).cached(full())),
                                )
                            }),
                    ),
            )
            .children(stage::surfaces(layout, &t, &self.top_bar, &self.dock))
            .child(
                // The volume OSD floats just above the dock.
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(m.dock_bottom_margin + m.dock_height + 18.))
                    .flex()
                    .justify_center()
                    .child(self.osd.clone()),
            )
            .when(drawer_open, |this| this.child(div().absolute().inset_0().child(self.drawer.clone())))
            .when(palette_open, |this| this.child(div().absolute().inset_0().child(self.palette.clone())))
            .children(self.desktop_menu.as_ref().map(|menu| {
                let (title, items) = self.place_menu(menu, cx);
                let entity = cx.entity().downgrade();
                widgets::render_menu(&t, "desktop-menu", title, &menu.state, items, window, move |window, cx| {
                    let _ = entity.update(cx, |this, cx| {
                        if let Some(menu) = this.desktop_menu.take() {
                            menu.state.restore_focus(window, cx);
                        }
                        cx.notify();
                    });
                })
            }))
    }
}

use gpui::prelude::FluentBuilder as _;

/// A click position, for anchoring menus.
pub type Anchor = Point<Pixels>;

/// Shared click handler type for menu items.
pub type Action = Rc<dyn Fn(&mut Window, &mut App)>;
