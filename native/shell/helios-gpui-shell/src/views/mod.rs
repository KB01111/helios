//! The desktop, as strictly separate entities. `HomeView` only lays them out: it holds no ticking state, so a
//! clock tick, a telemetry sample or a projects change repaints only its own entity, never the wallpaper,
//! the grid or the other cards. Fixed-size entities are embedded with `.cached()` so GPUI reuses their
//! subtree until they are notified.

mod ai;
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
use crate::{CloseOverlay, OpenDrawer, OpenQuickAccess, ToggleAi, ToggleTelemetry, ToggleWindowed};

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
        ShellMessage::Operator { action } => store.operator(session, action, cx),
        ShellMessage::WorkspaceEditResult { request_id, id, error } => {
            store.workspace_result(session, request_id, id, error, cx)
        }
        ShellMessage::OperatorResult { .. } | ShellMessage::WorkspaceEdit { .. } => {}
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
    let island = crate::pixelperch::preview_look(cx);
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
                cx.subscribe(&store, |this, store, event, cx| {
                    if *event == StoreEvent::Workspace && this.live.drift(store.read(cx).workspace_step) {
                        cx.notify();
                    }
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

/// Only the cached region that owns the incoming content requests frames.
/// Keep text at native resolution and inset its surface instead of raster scaling.
struct PageMotion {
    index: usize,
    offset: crate::glide::Glide,
    fade: crate::glide::Glide,
}
impl PageMotion {
    fn new(index: usize) -> Self {
        let now = std::time::Instant::now();
        Self { index, offset: crate::glide::Glide::at(0., now), fade: crate::glide::Glide::at(1., now) }
    }
    fn mode(&mut self, store: &Store) {
        let next = top_bar::index_of(store.state.mode);
        if self.index != next {
            self.enter(if next > self.index { 20. } else { -20. });
            self.index = next;
        }
    }
    fn enter(&mut self, distance: f32) {
        use crate::glide::{Glide, SNAPPY_SPRING};
        let now = std::time::Instant::now();
        let animate = crate::win32::animations_enabled();
        if self.offset.is_active(now) && animate {
            // Redirect an in-flight transition without restarting its fade.
            let v = self.offset.velocity(now);
            self.offset.retarget_with_velocity(0., v + distance * 12., SNAPPY_SPRING, true, now);
        } else {
            self.offset.kick(distance, 20., 0., SNAPPY_SPRING, animate, now);
            self.fade = Glide::at(0.55, now);
            self.fade.retarget(1., SNAPPY_SPRING, animate, now);
        }
    }
    fn sample<T: 'static>(&mut self, window: &mut Window, cx: &mut Context<T>) -> (f32, f32) {
        let now = std::time::Instant::now();
        if (self.fade.is_active(now) || self.offset.is_active(now)) && !crate::win32::animations_enabled() {
            *self = Self::new(self.index);
        }
        let (shift, moving) = self.offset.sample(now);
        let (opacity, fading) = self.fade.sample(now);
        if moving || fading {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        (shift, if theme(cx).color.glass_elevated.alpha() < 1. { opacity } else { 1. })
    }
}

/// Keep only a non-interactive scrim alive after logical dismissal.
/// The overlay owns each frame, never HomeView or the wallpaper.
struct OverlayMotion {
    fade: crate::glide::EaseChannel,
    dim: f32,
}
impl OverlayMotion {
    fn new(open: bool) -> Self {
        Self { fade: crate::glide::Glide::at(f32::from(open), std::time::Instant::now()), dim: 0. }
    }
    fn sample<T: 'static>(&mut self, open: bool, window: &mut Window, cx: &mut Context<T>) -> f32 {
        let now = std::time::Instant::now();
        if !open && self.dim == 0. {
            self.fade = crate::glide::Glide::at(0., now);
            return 0.;
        }
        let duration = std::time::Duration::from_millis(if open { 120 } else { 90 });
        self.fade.retarget(f32::from(open), duration, crate::win32::animations_enabled(), now);
        let (p, moving) = self.fade.sample(now);
        if moving {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        p
    }
    fn scrim(&self, progress: f32) -> gpui::AnyElement {
        div()
            .when(progress > 0. && self.dim > 0., |s| s.size_full().bg(gpui::black().opacity(progress * self.dim)))
            .into_any_element()
    }
}

fn open_windows(store: &Entity<Store>, target: &str, cx: &mut gpui::App) -> bool {
    if let Err(error) = crate::win32::shell_open(target, None, None, None) {
        store.update(cx, |store, cx| {
            store.notice = Some(format!("Windows could not open this item: {error}"));
            cx.emit(StoreEvent::Hub);
        });
        return false;
    }
    true
}

pub struct HomeView {
    store: Entity<Store>,
    focus: FocusHandle,
    wallpaper: Entity<Wallpaper>,
    stage_open: bool,
    before_stage: Option<FocusHandle>,
    before_files: Option<FocusHandle>,
    editor: Entity<stage::Editor>,
    places: Entity<places::Strip>,
    top_bar: Entity<top_bar::TopBar>,
    grid: Entity<apps::AppGrid>,
    files: Option<Entity<files::Files>>,
    plugin_cards: Entity<plugin_surface::PluginSurface>,
    widgets: Entity<desktop::DesktopCanvas>,
    dock: Entity<dock::Dock>,
    drawer: Entity<apps::Drawer>,
    before_search: Option<FocusHandle>,
    palette: Entity<palette::Palette>,
    ai: Entity<crate::ai::AiState>,
    ai_drawer: Entity<ai::AiDrawer>,
    ai_open: bool,
    before_ai: Option<FocusHandle>,
    osd: Entity<osd::VolumeOsd>,
    /// Right-click context menu on the desktop background (available across the whole desktop, even with widgets hidden).
    desktop_menu: Option<places::DesktopMenu>,
    /// A touch that started at a screen edge, and where (see `edge.rs`).
    swipe: Option<(crate::edge::Edge, (f32, f32))>,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    fn fallback_focus(&self, cx: &App) -> FocusHandle {
        let store = self.store.read(cx);
        if store.smooth && !store.editing_widgets {
            self.focus.clone()
        } else {
            self.dock.read(cx).launcher_focus.clone()
        }
    }

    fn reveal_desktop(&self, cx: &mut Context<Self>) {
        self.places.update(cx, places::Strip::enter);
        self.grid.update(cx, apps::AppGrid::reveal_desktop);
    }
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let plate = theme(cx).metrics.icon_plate;
        store.update(cx, |store, cx| store.fit_icons(window.scale_factor(), plate, window, cx));
        let grid = cx.new(|cx| apps::AppGrid::new(store.clone(), window, cx));
        let dock = cx.new(|cx| dock::Dock::new(store.clone(), window, cx));
        let ai = crate::ai::entity(cx);
        let ai_drawer = cx.new(|cx| ai::AiDrawer::new(ai.clone(), cx));
        let initial = if store.read(cx).show_grid() {
            grid.read(cx).focus_handle(cx)
        } else if store.read(cx).smooth && !store.read(cx).editing_widgets {
            focus.clone()
        } else {
            dock.read(cx).launcher_focus.clone()
        };
        window.focus(&initial, cx);
        let subscriptions = vec![
            cx.observe_global::<ThemeGlobal>(|_, cx| cx.notify()),
            cx.observe_global::<crate::pixelperch::PerchGlobal>(|_, cx| cx.notify()),
            cx.observe_in(&ai, window, |this, ai, window, cx| {
                let open = ai.read(cx).open;
                if open != this.ai_open {
                    this.ai_open = open;
                    this.desktop_menu = None;
                    let ai_focus = this.ai_drawer.read(cx).focus_handle(cx);
                    if open {
                        if this.before_ai.is_none() {
                            this.before_ai = window.focused(cx).or_else(|| Some(this.fallback_focus(cx)));
                        }
                        window.focus(&ai_focus, cx);
                    } else {
                        let previous = this.before_ai.take();
                        if ai_focus.contains_focused(window, cx) || window.focused(cx).is_none() {
                            let target = crate::focus::return_target(
                                previous,
                                |h| h.is_rendered(window),
                                || this.fallback_focus(cx),
                            );
                            window.focus(&target, cx);
                        }
                    }
                    cx.notify();
                }
            }),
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
                            this.before_search = window.focused(cx).or_else(|| Some(this.fallback_focus(cx)));
                        }
                        window.focus(if store.palette_open { &palette } else { &drawer }, cx);
                    } else {
                        let previous = this.before_search.take();
                        if palette.contains_focused(window, cx)
                            || drawer.contains_focused(window, cx)
                            || window.focused(cx).is_none()
                        {
                            let target = crate::focus::return_target(
                                previous,
                                |h| h.is_rendered(window),
                                || this.fallback_focus(cx),
                            );
                            window.focus(&target, cx);
                        }
                    }
                    cx.notify();
                }
                StoreEvent::Mode
                | StoreEvent::ShortcutVisibility
                | StoreEvent::Workspace
                | StoreEvent::WorkspaceAvailability => {
                    if *event == StoreEvent::Mode {
                        this.places.update(cx, places::Strip::switch_mode);
                    }
                    if this.files.is_some() {
                        this.close_files(window, cx);
                    }
                    let grid = this.grid.read(cx).focus_handle(cx);
                    if this.store.read(cx).show_grid() {
                        if *event == StoreEvent::ShortcutVisibility {
                            window.focus(&grid, cx);
                        }
                    } else if grid.contains_focused(window, cx) {
                        let launcher = this.fallback_focus(cx);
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
                            this.before_stage = window.focused(cx);
                            this.editor.update(cx, stage::Editor::enter);
                            window.focus(&this.focus, cx);
                        } else if !this.store.read(cx).palette_open && this.store.read(cx).drawer.is_none() {
                            this.reveal_desktop(cx);
                            let target = crate::focus::return_target(
                                this.before_stage.take(),
                                |h| h.is_rendered(window),
                                || this.fallback_focus(cx),
                            );
                            window.focus(&target, cx);
                        }
                    }
                    cx.notify()
                }
                StoreEvent::Switcher => {
                    if this.store.read(cx).smooth && this.dock.read(cx).launcher_focus.contains_focused(window, cx) {
                        window.focus(&this.focus, cx);
                    }
                    cx.notify();
                }
                StoreEvent::WidgetVisibility | StoreEvent::Takeover => cx.notify(),
                StoreEvent::Windowed => {
                    // The island sits in the bar only while the desktop fills the screen.
                    let presented = !this.store.read(cx).state.windowed;
                    crate::winkey::set_presented(
                        presented && (!this.store.read(cx).smooth || !this.store.read(cx).state.win_key.is_desktop()),
                    );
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
        let home = cx.entity().downgrade();
        let widgets = cx.new(|cx| desktop::DesktopCanvas::new(store.clone(), window, cx));
        let index = top_bar::index_of(store.read(cx).state.mode);
        Self {
            places: cx.new(|_| places::Strip::new(home, store.clone(), index)),
            editor: cx.new(|_| stage::Editor::new(store.clone(), widgets.clone())),
            swipe: None,
            wallpaper: cx.new(|cx| Wallpaper::new(store.clone(), cx)),
            osd: cx.new(|cx| osd::VolumeOsd::new(store.clone(), window, cx)),
            stage_open: false,
            before_stage: None,
            before_files: None,
            top_bar: cx.new(|cx| top_bar::TopBar::new(store.clone(), window.window_handle(), window, cx)),
            widgets,
            dock,
            before_search: None,
            drawer: cx.new(|cx| apps::Drawer::new(store.clone(), cx)),
            palette: cx.new(|cx| palette::Palette::new(store.clone(), cx)),
            ai,
            ai_drawer,
            ai_open: false,
            before_ai: None,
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
        let smooth = self.store.read(cx).smooth && !editing;
        let (_, mut bounds) = layout.bounds(&m);
        if smooth {
            bounds = crate::stage::Insets {
                bottom: crate::smooth::bottom_clearance(self.store.read(cx), window),
                ..Default::default()
            };
        }
        let pad = f32::from(layout.margin);
        let inner_width = f32::from(viewport.width) - bounds.left - bounds.right - 2. * pad;
        let native_dock = crate::pixelperch::native_dock_active(cx);
        let body_top = bounds.top + m.margin_top + 2. * pad + if native_dock { m.dock_height + 8. } else { 0. };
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
        let ai_open = self.ai_open;
        let ui = crate::theme::ui_text(&t);

        let full_screen = !self.store.read(cx).state.windowed;
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        let reactive = live::Scene::of(self.store.read(cx).state.wallpaper).is_some()
            && !palette_open
            && !drawer_open
            && !ai_open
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
                    && editing
                    && !drawer_open
                    && !palette_open
                    && !ai_open
                    && key.modifiers.control
                    && !key.modifiers.alt
                    && !key.modifiers.platform
                    && key.key.eq_ignore_ascii_case("s")
                {
                    this.store.update(cx, |s, cx| s.save_stage(cx));
                    cx.stop_propagation();
                    return;
                }
                if menu_closed
                    && !drawer_open
                    && !palette_open
                    && !ai_open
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
                if menu_closed && !drawer_open && !palette_open && !ai_open && key.key == "f10" && key.modifiers.shift {
                    this.open_desktop_menu(places::Page::Desktop, point(px(width / 2.), px(height / 2.)), window, cx);
                    cx.stop_propagation();
                    return;
                }
                if !drawer_open
                    && !palette_open
                    && !ai_open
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
            .on_action(cx.listener(|this, _: &ToggleAi, _, cx| {
                this.store.update(cx, |store, cx| {
                    if store.palette_open {
                        store.set_palette(false, cx);
                    }
                    if store.drawer.is_some() {
                        store.set_drawer(false, cx);
                    }
                });
                this.ai.update(cx, |ai, cx| ai.toggle_open(cx));
            }))
            .on_action(cx.listener(move |this, _: &CloseOverlay, window, cx| {
                if this.ai.read(cx).open {
                    this.ai.update(cx, |ai, cx| ai.handle_escape(cx));
                    return;
                }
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
                    .pt(px(m.margin_top + if native_dock { m.dock_height + 8. } else { 0. }))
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
                                    .when(editing, |column| column.child(self.editor.clone()))
                                    .when_some(self.files.clone().filter(|_| !editing), |column, files| {
                                        column.child(files)
                                    })
                                    .when(!editing && self.files.is_none(), |column| {
                                        column
                                            .when_some(places, |column, labels| {
                                                if self.places.read(cx).labels != labels {
                                                    self.places.update(cx, |strip, cx| {
                                                        strip.labels = labels;
                                                        cx.notify();
                                                    });
                                                }
                                                column.child(self.places.clone())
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
            .when(!smooth, |root| {
                root.children({
                    let [bar, dock] = stage::surfaces(layout, &t, &self.top_bar, &self.dock);
                    [
                        bar,
                        if native_dock {
                            div()
                                .absolute()
                                .left(px(bounds.left + m.margin_x))
                                .right(px(bounds.right + m.margin_x))
                                .top(px(bounds.top + 8.))
                                .h(px(m.dock_height))
                                .child(AnyView::from(self.dock.clone()).cached(full()))
                        } else {
                            dock
                        },
                    ]
                })
            })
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
            .child(div().absolute().inset_0().child(self.drawer.clone()))
            .child(div().absolute().inset_0().child(self.palette.clone()))
            .when(ai_open, |root| root.child(div().absolute().inset_0().child(self.ai_drawer.clone())))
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
