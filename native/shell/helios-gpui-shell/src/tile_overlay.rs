//! The tiling overlay: Helios's own layer above the tiles, never the apps' windows.
//!
//! - **Focus frame.** After a tiling shortcut (focus, swap, grow, shrink, fullscreen, retile) a thin accent frame
//!   glides to the focused tile in [`MOVE`], holds briefly and fades out. Nothing stays lit at rest.
//! - **Drop target.** While a tiled window is dragged, a marker shows where it will land: the tile under its center
//!   (they swap) or, anywhere else, its own tile (it snaps back). The marker glides between targets.
//! - **One move per window.** The real windows are placed once, by the tiler, when the layout is decided; only the
//!   overlay animates, so no app window is moved frame by frame.
//! - **Frames only while moving.** [`Overlay::tick`] returns when it next needs to run (one frame while gliding or
//!   fading, the end of the hold otherwise, nothing when hidden); the tiler thread's wait uses it as its timeout, so
//!   there is no timer at rest.
//! - **Settings.** Animation effects off: the frame and marker appear in place and disappear without fading. A
//!   contrast theme draws them in the system Highlight color with no translucent fill; Transparency effects off drops
//!   the fill too. A full-screen game pauses tiling and hides the overlay at once.
//!
//! Focus uses thin edge strips. Drop zones use rounded window regions on click-through
//! layered tool windows that never take focus or appear in Alt+Tab.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use helios_tiling::Rect;

use crate::glide::{Glide, GlideRect};

/// The frame's and the marker's glide between tiles.
pub const MOVE: Duration = Duration::from_millis(150);
const FADE_IN: Duration = Duration::from_millis(90);
/// How visible a frame or marker is on the frame it appears, so it answers at once.
const FIRST_ALPHA: f32 = 0.4;
const FADE_OUT: Duration = Duration::from_millis(180);
/// How long the focus frame stays after it lands.
const HOLD: Duration = Duration::from_millis(650);
/// One frame while something moves.
const FRAME: Duration = Duration::from_millis(16);

/// What the tiler asks the overlay to show.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cue {
    /// Flash the focus frame on this tile (physical pixels; `scale` is its display's DPI scale).
    Focus { rect: Rect, scale: f64 },
    /// A completed drop hands the target marker over to the focus frame at the landing tile.
    Drop { rect: Rect, scale: f64 },
    /// A drag is over `rect`: another tile (`swap`) or the dragged window's own tile.
    Target { rect: Rect, scale: f64, swap: bool },
    /// The drag ended.
    EndDrag,
    /// Hide everything now (tiling paused for a full-screen game, or stopped).
    Clear,
}

/// The accent the shell's theme uses, as `0xRRGGBB`; set on the UI thread whenever the theme resolves.
static ACCENT: AtomicU32 = AtomicU32::new(0x3B82F6);

pub fn set_accent(rgb: u32) {
    ACCENT.store(rgb & 0xFF_FFFF, Ordering::Relaxed);
}

/// One glyph of the overlay (the focus frame or the drop target): where it is, how visible, and until when.
#[derive(Clone, Copy, Debug)]
struct Marker {
    rect: GlideRect,
    alpha: Glide,
    /// When a held frame starts fading out.
    fade_at: Option<Instant>,
    scale: f64,
    swap: bool,
}

/// What one marker looks like on a frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub rect: [f32; 4],
    pub alpha: f32,
    pub scale: f64,
    pub swap: bool,
}

impl Marker {
    fn new(now: Instant) -> Self {
        Self { rect: GlideRect::at([0.; 4], now), alpha: Glide::at(0., now), fade_at: None, scale: 1., swap: false }
    }

    fn visible(&self, now: Instant) -> bool {
        self.alpha.sample(now).0 > 0.
    }

    /// Glides to `rect` when already showing; appears there when hidden (it never flies in from a stale place).
    fn show(&mut self, rect: Rect, scale: f64, hold: Option<Duration>, animate: bool, now: Instant) {
        let target = [rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32];
        if self.visible(now) {
            self.rect.retarget(target, MOVE, animate, now);
        } else {
            self.rect = GlideRect::at(target, now);
            // On screen from the first frame: the fade only finishes what is already visible.
            if animate {
                self.alpha = Glide::at(FIRST_ALPHA, now);
            }
        }
        self.scale = scale;
        self.alpha.retarget(1., FADE_IN, animate, now);
        self.fade_at = hold.map(|hold| now + if animate { MOVE } else { Duration::ZERO } + hold);
    }

    fn hide(&mut self, animate: bool, now: Instant) {
        self.fade_at = None;
        self.alpha.retarget(0., FADE_OUT, animate, now);
    }

    /// Advances the hold; returns what to draw (or `None`) and when to run again.
    fn tick(&mut self, animate: bool, now: Instant) -> (Option<Shown>, Option<Duration>) {
        if self.fade_at.is_some_and(|at| at <= now) {
            self.hide(animate, now);
        }
        let (rect, gliding) = self.rect.sample(now);
        let (alpha, fading) = self.alpha.sample(now);
        let next =
            if gliding || fading { Some(FRAME) } else { self.fade_at.map(|at| at.saturating_duration_since(now)) };
        let shown = (alpha > 0.).then_some(Shown { rect, alpha, scale: self.scale, swap: self.swap });
        (shown, next)
    }
}

/// The overlay's state, without any windows: what the tiler thread draws each time it ticks.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    focus: Marker,
    target: Marker,
}

impl Plan {
    pub fn new(now: Instant) -> Self {
        Self { focus: Marker::new(now), target: Marker::new(now) }
    }

    pub fn apply(&mut self, cue: Cue, animate: bool, now: Instant) {
        match cue {
            Cue::Focus { rect, scale } | Cue::Drop { rect, scale } => {
                if matches!(cue, Cue::Drop { .. }) && self.target.visible(now) {
                    self.focus.rect = self.target.rect;
                    self.focus.alpha = Glide::at(self.target.alpha.sample(now).0, now);
                    self.target = Marker::new(now);
                }
                self.focus.show(rect, scale, Some(HOLD), animate, now);
            }
            Cue::Target { rect, scale, swap } => {
                self.focus.hide(false, now);
                self.target.swap = swap;
                self.target.show(rect, scale, None, animate, now);
            }
            Cue::EndDrag => self.target.hide(animate, now),
            Cue::Clear => {
                self.focus = Marker::new(now);
                self.target = Marker::new(now);
            }
        }
    }

    /// The focus frame and the drop target as they look at `now`, and when to tick again (`None`: nothing to do
    /// until the next cue).
    pub fn tick(&mut self, animate: bool, now: Instant) -> (Option<Shown>, Option<Shown>, Option<Duration>) {
        let (focus, focus_next) = self.focus.tick(animate, now);
        let (target, target_next) = self.target.tick(animate, now);
        let next = [focus_next, target_next].into_iter().flatten().min();
        (focus, target, next)
    }
}

/// The overlay's look: accent (or the contrast theme's Highlight) and whether the drop target gets a fill.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    pub edge: u32,
    pub fill: Option<u32>,
}

pub fn paint(contrast: Option<crate::access::Contrast>, transparency: bool) -> Paint {
    match contrast {
        Some(contrast) => Paint { edge: contrast.highlight, fill: None },
        None => {
            let accent = ACCENT.load(Ordering::Relaxed);
            Paint { edge: accent, fill: transparency.then_some(accent) }
        }
    }
}

/// The edge thickness in physical pixels: 2 logical pixels for the focus frame, 3 for the drop target.
pub fn thickness(scale: f64, swap_target: bool) -> i32 {
    ((if swap_target { 3. } else { 2. }) * scale.max(1.)).round() as i32
}

/// The four edge strips of `rect` (x, y, width, height) at `thickness`, each as (x, y, width, height).
pub fn edges(rect: [f32; 4], thickness: i32) -> [[i32; 4]; 4] {
    let [x, y, w, h] = rect.map(|v| v.round() as i32);
    let t = thickness.max(1).min(w / 2).min(h / 2).max(1);
    [[x, y, w, t], [x, y + h - t, w, t], [x, y + t, t, (h - 2 * t).max(0)], [x + w - t, y + t, t, (h - 2 * t).max(0)]]
}

pub use win::Overlay;

mod win {
    use std::ffi::c_void;
    use std::time::Instant;

    use windows::Win32::Foundation::{
        COLORREF, ERROR_SUCCESS, GetLastError, HWND, LPARAM, LRESULT, RECT, SetLastError, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect, GetWindowLongPtrW, HWND_TOPMOST,
        LWA_ALPHA, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_SHOWWINDOW,
        SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_NCHITTEST, WM_PAINT,
        WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };
    use windows::core::w;

    use super::{Cue, FRAME, Paint, Plan, Shown, edges, paint, thickness};

    const CLASS: windows::core::PCWSTR = w!("HeliosTileOverlay");
    /// The drop target's translucent fill.
    const FILL_ALPHA: f32 = 0.14;
    /// Extra frames for transient native failures once the plan would otherwise be idle.
    const DRAW_RETRIES: u8 = 3;

    fn bgr(rgb: u32) -> COLORREF {
        COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
    }

    unsafe extern "system" fn overlay_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: messages for windows this thread created with this class; the color lives in GWLP_USERDATA.
        unsafe {
            match message {
                // HTTRANSPARENT: clicks fall through to the window underneath.
                WM_NCHITTEST => LRESULT(-1),
                WM_ERASEBKGND => LRESULT(1),
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut paint);
                    let mut client = RECT::default();
                    let _ = GetClientRect(hwnd, &mut client);
                    let brush = CreateSolidBrush(COLORREF(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as u32));
                    FillRect(dc, &client, brush);
                    let _ = DeleteObject(brush.into());
                    let _ = EndPaint(hwnd, &paint);
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, message, wparam, lparam),
            }
        }
    }

    /// One click-through strip: an edge of a frame, or the target's fill.
    struct Strip {
        hwnd: Option<HWND>,
        placed: Option<[i32; 4]>,
        alpha: Option<u8>,
        rgb: Option<u32>,
        shape: Option<[i32; 4]>,
        may_be_visible: bool,
    }

    impl Strip {
        const fn new() -> Self {
            Self { shape: None, hwnd: None, placed: None, alpha: None, rgb: None, may_be_visible: false }
        }

        fn ensure(&mut self) -> Option<HWND> {
            if self.hwnd.is_none() {
                // SAFETY: a popup owned by this thread, destroyed in `Drop`; no parent, never activated.
                self.hwnd = unsafe {
                    CreateWindowExW(
                        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                        CLASS,
                        w!(""),
                        WS_POPUP,
                        0,
                        0,
                        1,
                        1,
                        None,
                        None,
                        None,
                        None,
                    )
                    .ok()
                    .inspect(|&hwnd| {
                        let corners = DWMWCP_DONOTROUND;
                        let _ = DwmSetWindowAttribute(
                            hwnd,
                            DWMWA_WINDOW_CORNER_PREFERENCE,
                            &corners as *const _ as *const c_void,
                            4,
                        );
                    })
                };
            }
            self.hwnd
        }

        /// Clip the target to a rounded fill or hollow ring. Only resize the native
        /// region when dimensions, DPI or stroke change, never while idle.
        fn rounded(&mut self, shown: Shown, alpha: f32, rgb: u32, stroke: i32) -> bool {
            use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRoundRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn};
            let rect = shown.rect.map(|v| v.round() as i32);
            let [_, _, w, h] = rect;
            if w <= 2 * stroke || h <= 2 * stroke || alpha <= 0. {
                self.hide();
                return true;
            }
            let Some(hwnd) = self.ensure() else { return false };
            let diameter = ((24. * shown.scale).round() as i32).min(w).min(h);
            let shape = [w, h, diameter, stroke];
            if self.shape != Some(shape) {
                // SAFETY: regions are ours until SetWindowRgn succeeds. The temporary
                // cutout is always released on the creating thread.
                unsafe {
                    let outer = CreateRoundRectRgn(0, 0, w + 1, h + 1, diameter, diameter);
                    if outer.is_invalid() {
                        return false;
                    }
                    if stroke > 0 {
                        let d = (diameter - 2 * stroke).max(1);
                        let inner = CreateRoundRectRgn(stroke, stroke, w + 1 - stroke, h + 1 - stroke, d, d);
                        if inner.is_invalid() {
                            let _ = DeleteObject(outer.into());
                            return false;
                        }
                        let result = CombineRgn(Some(outer), Some(outer), Some(inner), RGN_DIFF);
                        let _ = DeleteObject(inner.into());
                        if result.0 == 0 {
                            let _ = DeleteObject(outer.into());
                            return false;
                        }
                    }
                    if SetWindowRgn(hwnd, Some(outer), true) == 0 {
                        let _ = DeleteObject(outer.into());
                        return false;
                    }
                }
                self.shape = Some(shape);
            }
            self.show(rect, alpha, rgb)
        }

        /// Returns whether the requested native state has been applied.
        fn show(&mut self, rect: [i32; 4], alpha: f32, rgb: u32) -> bool {
            let alpha = (alpha.clamp(0., 1.) * 255.).round() as u8;
            if rect[2] <= 0 || rect[3] <= 0 || alpha == 0 {
                self.hide();
                return true;
            }
            let Some(hwnd) = self.ensure() else { return false };
            // SAFETY: our own window on this thread.
            unsafe {
                if self.rgb != Some(rgb) {
                    SetLastError(ERROR_SUCCESS);
                    let previous = SetWindowLongPtrW(hwnd, GWLP_USERDATA, bgr(rgb).0 as isize);
                    self.rgb = ((previous != 0 || GetLastError() == ERROR_SUCCESS)
                        && InvalidateRect(Some(hwnd), None, true).as_bool())
                    .then_some(rgb);
                }
                if self.alpha != Some(alpha) && SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA).is_ok()
                {
                    self.alpha = Some(alpha);
                }
                // Never show a new strip before its color and opacity are initialized.
                if self.placed != Some(rect) && self.alpha.is_some() && self.rgb.is_some() {
                    self.may_be_visible = true;
                    if SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rect[0],
                        rect[1],
                        rect[2],
                        rect[3],
                        SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                    )
                    .is_ok()
                    {
                        self.placed = Some(rect);
                    } else {
                        // A failed update leaves the rectangle uncertain, but the strip may still be visible.
                        self.placed = None;
                    }
                }
            }
            self.placed == Some(rect) && self.alpha == Some(alpha) && self.rgb == Some(rgb)
        }

        fn hide(&mut self) {
            if self.may_be_visible
                && let Some(hwnd) = self.hwnd
            {
                // SAFETY: our own window on this thread.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            self.may_be_visible = false;
            self.placed = None;
        }
    }

    impl Drop for Strip {
        fn drop(&mut self) {
            if let Some(hwnd) = self.hwnd.take() {
                // SAFETY: destroyed on the thread that created it.
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }

    /// The overlay's windows and plan; lives on the tiler thread.
    pub struct Overlay {
        plan: Plan,
        paint: Paint,
        animate: bool,
        focus: [Strip; 4],
        zones: Vec<Strip>,
        target: Strip,
        fill: Strip,
        retries: u8,
    }

    impl Overlay {
        /// The focus frame's edge windows and where each is shown, for the on-screen check.
        #[cfg(test)]
        pub fn focus_strips(&self) -> Vec<(HWND, Option<[i32; 4]>)> {
            self.focus.iter().filter_map(|strip| strip.hwnd.map(|hwnd| (hwnd, strip.placed))).collect()
        }

        pub fn new() -> Self {
            let class = WNDCLASSW { lpfnWndProc: Some(overlay_proc), lpszClassName: CLASS, ..Default::default() };
            // SAFETY: registering a class whose procedure is defined above; a second registration just fails.
            unsafe {
                RegisterClassW(&class);
            }
            Self {
                plan: Plan::new(Instant::now()),
                paint: paint(None, true),
                animate: true,
                focus: [const { Strip::new() }; 4],
                zones: Vec::new(),
                target: Strip::new(),
                fill: Strip::new(),
                retries: 0,
            }
        }

        /// Takes a cue from the tiler. The Windows settings are read here, once per gesture, not per frame.
        pub fn cue(&mut self, cue: Cue) {
            if !matches!(cue, Cue::Clear | Cue::EndDrag) {
                self.animate = crate::win32::animations_enabled();
                let access = crate::access::system();
                self.paint = paint(access.contrast, access.transparency);
            }
            self.retries = DRAW_RETRIES;
            self.plan.apply(cue, self.animate, Instant::now());
        }

        pub fn zones(&mut self, zones: &[(super::Rect, f64)]) {
            self.zones.resize_with(zones.len(), Strip::new);
            for (strip, &(r, scale)) in self.zones.iter_mut().zip(zones) {
                let shown = Shown {
                    rect: [r.x as f32, r.y as f32, r.width as f32, r.height as f32],
                    scale,
                    alpha: 1.,
                    swap: false,
                };
                // Keep outlines opaque when transparency is disabled or high contrast is active.
                let alpha = if self.paint.fill.is_some() { 0.48 } else { 1.0 };
                if !strip.rounded(shown, alpha, self.paint.edge, thickness(scale, false)) {
                    strip.hide();
                }
            }
        }

        /// Draws the current frame; returns when to tick again (`None`: idle until the next cue).
        pub fn tick(&mut self) -> Option<std::time::Duration> {
            let (focus, target, next) = self.plan.tick(self.animate, Instant::now());
            let focus_ok = Self::draw(&mut self.focus, focus, self.paint.edge);
            let target_ok = if let Some(shown) = target {
                self.target.rounded(
                    shown,
                    shown.alpha * if shown.swap { 0.9 } else { 0.55 },
                    self.paint.edge,
                    thickness(shown.scale, shown.swap),
                )
            } else {
                self.target.hide();
                true
            };
            let fill_ok = match (target, self.paint.fill) {
                (Some(shown), Some(rgb)) => self.fill.rounded(shown, shown.alpha * FILL_ALPHA, rgb, 0),
                _ => {
                    self.fill.hide();
                    true
                }
            };
            if (!focus_ok || !target_ok || !fill_ok) && self.retries > 0 && next.is_none_or(|wait| wait > FRAME) {
                self.retries -= 1;
                return Some(FRAME);
            }
            next
        }

        fn draw(strips: &mut [Strip; 4], shown: Option<Shown>, rgb: u32) -> bool {
            if let Some(shown) = shown {
                let alpha = shown.alpha * 0.9;
                let mut complete = true;
                for (strip, rect) in strips.iter_mut().zip(edges(shown.rect, thickness(shown.scale, shown.swap))) {
                    complete &= strip.show(rect, alpha, rgb);
                }
                complete
            } else {
                strips.iter_mut().for_each(Strip::hide);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    #[test]
    fn the_focus_frame_appears_in_place_glides_between_tiles_and_fades_after_a_hold() {
        let now = Instant::now();
        let mut plan = Plan::new(now);
        assert_eq!(plan.tick(true, now), (None, None, None), "hidden: nothing to draw, no frames");
        plan.apply(Cue::Focus { rect: rect(0, 0, 100, 100), scale: 1. }, true, now);
        let (focus, _, next) = plan.tick(true, now);
        assert_eq!(focus.expect("shown").rect, [0., 0., 100., 100.], "it does not fly in from a stale place");
        assert_eq!(next, Some(FRAME), "fading in");

        let landed = now + FADE_IN;
        plan.apply(Cue::Focus { rect: rect(200, 0, 100, 100), scale: 1. }, true, landed);
        let (focus, _, _) = plan.tick(true, landed + MOVE / 2);
        let x = focus.expect("shown").rect[0];
        assert!(x > 0. && x < 200., "glides to the next tile ({x})");

        // Held, then idle until the fade starts: no frames while it rests.
        let resting = landed + MOVE + Duration::from_millis(10);
        let (focus, _, next) = plan.tick(true, resting);
        assert_eq!(focus.expect("shown").alpha, 1.);
        assert!(next.is_some_and(|wait| wait > FRAME), "waits for the end of the hold, not every frame");
        let fading = landed + MOVE + HOLD + FADE_OUT / 2;
        plan.tick(true, landed + MOVE + HOLD);
        let (focus, _, _) = plan.tick(true, fading);
        assert!(focus.expect("still fading").alpha < 1.);
        let gone = landed + MOVE + HOLD + FADE_OUT + Duration::from_millis(1);
        assert_eq!(plan.tick(true, gone), (None, None, None), "gone: no more frames");
    }

    #[test]
    fn with_animation_effects_off_it_shows_and_hides_without_moving() {
        let now = Instant::now();
        let mut plan = Plan::new(now);
        plan.apply(Cue::Focus { rect: rect(0, 0, 100, 100), scale: 1. }, false, now);
        let (focus, _, next) = plan.tick(false, now);
        assert_eq!(focus.expect("shown").alpha, 1.);
        assert_eq!(next, Some(HOLD), "no frames, only the end of the hold");
        plan.apply(Cue::Focus { rect: rect(300, 0, 100, 100), scale: 1. }, false, now);
        assert_eq!(plan.tick(false, now).0.expect("shown").rect[0], 300., "jumps to the new tile");
        let (focus, _, next) = plan.tick(false, now + HOLD);
        assert_eq!((focus, next), (None, None), "and disappears at once");
    }

    #[test]
    fn the_drop_target_follows_the_drag_and_hands_over_to_the_focus_frame() {
        let now = Instant::now();
        let mut plan = Plan::new(now);
        plan.apply(Cue::Target { rect: rect(0, 0, 100, 100), scale: 1.5, swap: false }, true, now);
        let (_, target, _) = plan.tick(true, now);
        assert!(!target.expect("own tile").swap);
        let over = now + Duration::from_millis(40);
        plan.apply(Cue::Target { rect: rect(500, 0, 100, 100), scale: 1.5, swap: true }, true, over);
        let (_, target, _) = plan.tick(true, over + MOVE / 2);
        let target = target.expect("over another tile");
        assert!(target.swap && target.rect[0] > 0. && target.rect[0] < 500.);

        let shortcut = over + MOVE / 2;
        plan.apply(Cue::Focus { rect: rect(700, 0, 100, 100), scale: 1.5 }, true, shortcut);
        let (focus, still_dragging, _) = plan.tick(true, shortcut);
        assert!(focus.is_some());
        assert_eq!(still_dragging, Some(target), "a shortcut does not consume the drag marker");

        // The frame takes over from the marker, even when the final drop is at a new position.
        let dropped = over + MOVE;
        plan.apply(Cue::EndDrag, true, dropped);
        plan.apply(Cue::Drop { rect: rect(600, 0, 100, 100), scale: 1.5 }, true, dropped);
        let (focus, target, _) = plan.tick(true, dropped);
        assert_eq!(target, None);
        assert_eq!(focus.expect("frame").rect[0], 500.);
    }

    #[test]
    fn a_full_screen_game_clears_everything_at_once() {
        let now = Instant::now();
        let mut plan = Plan::new(now);
        plan.apply(Cue::Focus { rect: rect(0, 0, 100, 100), scale: 1. }, true, now);
        plan.apply(Cue::Target { rect: rect(0, 0, 100, 100), scale: 1., swap: true }, true, now);
        plan.apply(Cue::Clear, true, now);
        assert_eq!(plan.tick(true, now), (None, None, None));
    }

    #[test]
    fn a_contrast_theme_uses_highlight_and_no_fill() {
        let contrast = crate::access::Contrast {
            window: 0,
            text: 0xFFFFFF,
            highlight: 0x1AEBFF,
            highlight_text: 0,
            hotlight: 0xFFFF00,
            gray_text: 0x3FF23F,
        };
        assert_eq!(paint(Some(contrast), true), Paint { edge: 0x1AEBFF, fill: None });
        set_accent(0x3B82F6);
        assert_eq!(paint(None, true), Paint { edge: 0x3B82F6, fill: Some(0x3B82F6) });
        assert_eq!(paint(None, false).fill, None, "Transparency effects off: edges only");
    }

    /// Draws a real focus frame for under a second (no input, never activated) and checks the windows: placed on
    /// the tile's edges, topmost and click-through, then hidden with no further wakeups. `cargo test -- --ignored`.
    #[test]
    #[ignore = "draws on the screen"]
    fn the_overlay_windows_frame_the_tile_then_hide_and_go_idle() {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowRect, IsWindowVisible, MSG, PM_REMOVE,
            PeekMessageW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
        };
        let pump = || unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        };
        let mut overlay = Overlay::new();
        overlay.cue(Cue::Focus { rect: rect(200, 150, 600, 400), scale: 1. });
        let mut next = overlay.tick();
        assert!(next.is_some());
        let started = Instant::now();
        // Run the overlay like the tiler thread does until it has landed.
        while started.elapsed() < MOVE + FADE_IN {
            pump();
            std::thread::sleep(next.unwrap_or(FRAME).min(FRAME));
            next = overlay.tick();
        }
        let strips = overlay.focus_strips();
        assert_eq!(strips.len(), 4, "four edge windows");
        for (hwnd, placed) in &strips {
            let mut r = RECT::default();
            unsafe {
                assert!(IsWindowVisible(*hwnd).as_bool());
                GetWindowRect(*hwnd, &mut r).expect("rect");
                let ex = GetWindowLongPtrW(*hwnd, GWL_EXSTYLE) as u32;
                assert!(ex & WS_EX_TOPMOST.0 != 0 && ex & WS_EX_TRANSPARENT.0 != 0, "topmost, click-through");
            }
            let [x, y, w, h] = placed.expect("placed");
            assert_eq!((r.left, r.top, r.right - r.left, r.bottom - r.top), (x, y, w, h));
        }
        let top = strips[0].1.expect("top edge");
        assert_eq!(top, [200, 150, 600, 2], "the top edge lies on the tile's top edge");
        assert!(next.is_some_and(|wait| wait > FRAME), "resting: it waits for the end of the hold, no frames");
        // After the hold and the fade it is hidden and asks for nothing more.
        let end = Instant::now() + HOLD + FADE_OUT + Duration::from_millis(100);
        while Instant::now() < end {
            pump();
            std::thread::sleep(next.unwrap_or(FRAME).min(Duration::from_millis(50)));
            next = overlay.tick();
        }
        assert_eq!(next, None, "idle: no more wakeups");
        for (hwnd, placed) in overlay.focus_strips() {
            assert!(placed.is_none());
            assert!(unsafe { !IsWindowVisible(hwnd).as_bool() }, "hidden");
        }
    }

    #[test]
    fn edges_frame_the_rectangle_without_overlapping() {
        let [top, bottom, left, right] = edges([10., 20., 100., 50.], 3);
        assert_eq!(top, [10, 20, 100, 3]);
        assert_eq!(bottom, [10, 67, 100, 3]);
        assert_eq!(left, [10, 23, 3, 44]);
        assert_eq!(right, [107, 23, 3, 44]);
        assert_eq!(thickness(1.5, false), 3);
        assert_eq!(thickness(1.0, true), 3);
        // A tiny rectangle never gets edges thicker than half of it.
        assert!(edges([0., 0., 4., 4.], 10).iter().all(|e| e[2] >= 0 && e[3] >= 0));
    }
}
