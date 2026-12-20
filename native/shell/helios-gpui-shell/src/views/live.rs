//! Live wallpapers. Every layer is generated once, off the UI thread, at the display's physical
//! resolution plus the parallax overscan, so each texel lands on exactly one pixel. Frames only
//! move the layers. Black areas stay exactly black, so OLED pixels stay off.
use super::{Wallpaper, aurora, space};
use crate::glide::Glide;
use crate::wallpaper::WallpaperSource;
use gpui::{
    AppContext, Context, Div, ImageSource, ObjectFit, ParentElement, Pixels, Point, RenderImage, Styled, StyledImage,
    Task, Window, div, img, px,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(320);
/// Room for the parallax shift on every side.
const OVERSCAN: f32 = 1.05;
/// 4K plus overscan fits; larger displays stretch a 4K-class texture rather than spend memory.
const MAX_EDGE: f32 = 4096.;
const MAX_AREA: f32 = 4096. * 2304.;
const METEOR: Duration = Duration::from_millis(1100);
/// The near-star layer's depth; shooting stars ride it.
const NEAR: f32 = 0.021;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scene {
    Aurora,
    Space,
}

impl Scene {
    pub(super) fn of(source: WallpaperSource) -> Option<Self> {
        match source {
            WallpaperSource::Aurora => Some(Self::Aurora),
            WallpaperSource::Space => Some(Self::Space),
            WallpaperSource::BlueSpace | WallpaperSource::Windows => None,
        }
    }

    /// How far each layer follows the pointer, as a fraction of the screen. Nearer layers move more.
    fn depths(self) -> [f32; 2] {
        match self {
            Self::Aurora => [-0.012, 0.023],
            Self::Space => [0.006, NEAR],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    scene: Scene,
    size: (u32, u32),
    density: f32,
}

struct Sprite {
    image: Arc<RenderImage>,
    size: (u32, u32),
    pad: f32,
}

struct Baked {
    key: Key,
    layers: [Arc<RenderImage>; 2],
    blurred: Arc<RenderImage>,
    meteor: Option<Sprite>,
}

impl Baked {
    fn images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.layers.into_iter().chain([self.blurred]).chain(self.meteor.map(|sprite| sprite.image))
    }
}

fn image(w: u32, h: u32, pixels: Vec<u8>) -> Arc<RenderImage> {
    let image = image::RgbaImage::from_raw(w, h, pixels).expect("four bytes per pixel");
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(image)]))
}

fn bake(key: Key) -> Baked {
    let (w, h) = key.size;
    let (layers, meteor) = match key.scene {
        Scene::Aurora => ([aurora::raster(w, h, false), aurora::raster(w, h, true)], None),
        Scene::Space => {
            let streak = space::meteor(key.density);
            let sprite =
                Sprite { image: image(streak.w, streak.h, streak.pixels), size: (streak.w, streak.h), pad: streak.pad };
            (space::layers(w, h, key.density), Some(sprite))
        }
    };
    let layers = layers.map(|pixels| image::RgbaImage::from_raw(w, h, pixels).expect("BGRA layer"));
    let blurred = crate::wallpaper::backdrop(&layers[0], Some(&layers[1]));
    Baked {
        key,
        blurred,
        layers: layers.map(|layer| Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(layer)]))),
        meteor,
    }
}

/// The texture size for a display of `w` × `h` physical pixels, bounded on large, portrait and
/// ultrawide displays by both edge and area.
fn texture_size(w: f32, h: f32) -> (u32, u32) {
    let (w, h) = (w * OVERSCAN, h * OVERSCAN);
    let scale = (MAX_EDGE / w.max(h)).min((MAX_AREA / (w * h)).sqrt()).min(1.);
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

struct Meteor {
    started: Instant,
    head: (f32, f32),
}

#[derive(Default)]
pub(super) struct Live {
    baked: Option<Baked>,
    /// Replaced textures, released on the next frame where the window is at hand.
    stale: Vec<Arc<RenderImage>>,
    loading: Option<(Key, Task<()>)>,
    motion: Option<[Glide; 2]>,
    target: [f32; 2],
    scheduled: bool,
    meteor: Option<Meteor>,
    sky_clock: Option<Task<()>>,
}

impl Live {
    pub(super) fn drift(&mut self, step: i8) -> bool {
        if self.baked.is_none() || !crate::win32::animations_enabled() {
            return false;
        }
        let now = Instant::now();
        let x = &mut self.motion.get_or_insert([Glide::at(0., now); 2])[0];
        x.retarget_with_velocity(
            self.target[0],
            x.velocity(now) + f32::from(step) * 22.,
            crate::glide::SPATIAL_SPRING,
            true,
            now,
        );
        true
    }

    fn schedule(&mut self, window: &mut Window, cx: &mut Context<Wallpaper>) {
        if !self.scheduled {
            self.scheduled = true;
            cx.on_next_frame(window, |wall, _, cx| {
                wall.live.scheduled = false;
                cx.notify();
            });
        }
    }

    pub(super) fn follow(&mut self, point: Point<Pixels>, window: &mut Window, cx: &mut Context<Wallpaper>) {
        if self.baked.is_none() {
            return;
        }
        let size = window.viewport_size();
        let axis =
            |value: Pixels, length: Pixels| (2. * f32::from(value) / f32::from(length).max(1.) - 1.).clamp(-1., 1.);
        let target = [axis(point.x, size.width), axis(point.y, size.height)];
        if (target[0] - self.target[0]).abs().max((target[1] - self.target[1]).abs()) < 0.012 {
            return;
        }
        // Query Windows on the first input in a burst, never for every pointer sample.
        if !self.scheduled && !crate::win32::animations_enabled() {
            return;
        }
        self.target = target;
        let now = Instant::now();
        let axes = self.motion.get_or_insert([Glide::at(0., now); 2]);
        for (axis, value) in axes.iter_mut().zip(target) {
            axis.retarget(value, SETTLE, true, now);
        }
        self.schedule(window, cx);
    }

    pub(super) fn release(&mut self, window: &mut Window) {
        let mut images = std::mem::take(&mut self.stale);
        if let Some(baked) = self.baked.take() {
            images.extend(baked.images());
        }
        for image in images {
            let _ = window.drop_image(image);
        }
        *self = Self::default();
    }

    fn launch(&mut self, seed: u64) {
        if self.meteor.is_some() || !crate::win32::animations_enabled() {
            return;
        }
        let mut rng = space::Rng(seed);
        let head = (0.35 + 0.6 * rng.unit(), 0.04 + 0.34 * rng.unit());
        self.meteor = Some(Meteor { started: Instant::now(), head });
    }

    // A shooting star every 16–50 seconds. Each one costs about a second of frames.
    fn start_sky_clock(&mut self, cx: &mut Context<Wallpaper>) {
        if std::env::var_os("HELIOS_AMBIENT_METEORS").is_none() {
            return;
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |since| since.as_nanos() as u64);
        self.sky_clock = Some(cx.spawn(async move |this, cx| {
            let mut rng = space::Rng(seed);
            loop {
                let wait = Duration::from_millis(16_000 + rng.next() % 34_000);
                cx.background_executor().timer(wait).await;
                let seed = rng.next();
                let launched = this.update(cx, |wall, cx| {
                    wall.live.launch(seed);
                    if wall.live.meteor.is_some() {
                        cx.notify();
                    }
                });
                if launched.is_err() {
                    break;
                }
            }
        }));
    }

    pub(super) fn render(
        &mut self,
        scene: Scene,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Wallpaper>,
    ) -> Div {
        let surface = div().relative().size_full().overflow_hidden().bg(gpui::black());
        for image in self.stale.drain(..) {
            let _ = window.drop_image(image);
        }
        if self.baked.as_ref().is_some_and(|baked| baked.key.scene != scene)
            || self.loading.as_ref().is_some_and(|(key, _)| key.scene != scene)
        {
            self.release(window);
        }
        let size = window.viewport_size();
        let scale = window.scale_factor();
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        let key = Key { scene, size: texture_size(w * scale, h * scale), density: scale };
        // Regenerate after a display or DPI change; the old layers stay up until the new ones land.
        if self.baked.as_ref().is_none_or(|baked| baked.key != key)
            && self.loading.as_ref().is_none_or(|(loading, _)| *loading != key)
        {
            let job = cx.background_spawn(async move { bake(key) });
            let task = cx.spawn(async move |this, cx| {
                let baked = job.await;
                let _ = this.update(cx, |wall, cx| {
                    if let Some(old) = wall.live.baked.replace(baked) {
                        wall.live.stale.extend(old.images());
                    }
                    cx.notify();
                });
            });
            self.loading = Some((key, task));
        }
        if scene == Scene::Space && self.sky_clock.is_none() {
            self.start_sky_clock(cx);
        }

        if overlay && let Some(baked) = &self.baked {
            self.meteor = None;
            let margin = (OVERSCAN - 1.) / 2.;
            return surface.child(
                img(ImageSource::Render(baked.blurred.clone()))
                    .absolute()
                    .left(px(-w * margin))
                    .top(px(-h * margin))
                    .w(px(w * OVERSCAN))
                    .h(px(h * OVERSCAN))
                    .object_fit(ObjectFit::Cover),
            );
        }
        let now = Instant::now();
        if (self.motion.is_some() || self.meteor.is_some()) && !crate::win32::animations_enabled() {
            self.motion = None;
            self.meteor = None;
            self.target = [0.; 2];
        }
        let [(x, mx), (y, my)] = self.motion.map(|axes| axes.map(|axis| axis.sample(now))).unwrap_or([(0., false); 2]);
        let meteor_t = self
            .meteor
            .as_ref()
            .map(|meteor| now.saturating_duration_since(meteor.started).as_secs_f32() / METEOR.as_secs_f32());
        if meteor_t.is_some_and(|t| t >= 1.) || (meteor_t.is_some() && !window.is_window_active()) {
            self.meteor = None;
        }
        if (mx || my || self.meteor.is_some()) && window.is_window_active() {
            self.schedule(window, cx);
        }
        let Some(baked) = &self.baked else { return surface };

        let snap = |value: f32| px((value * scale).round() / scale);
        // Exact texel size when the texture matches the display; otherwise cover the overscan.
        let fit = |texels: u32, length: f32| {
            let exact = texels as f32 / scale;
            if (exact - length * OVERSCAN).abs() <= 2. / scale { exact } else { length * OVERSCAN }
        };
        let (ew, eh) = (fit(baked.key.size.0, w), fit(baked.key.size.1, h));
        let layers = baked.layers.iter().zip(scene.depths()).map(|(layer, depth)| {
            img(ImageSource::Render(layer.clone()))
                .absolute()
                .left(snap(w * x.clamp(-1., 1.) * depth - (ew - w) / 2.))
                .top(snap(h * y * depth - (eh - h) / 2.))
                .w(px(ew))
                .h(px(eh))
                .object_fit(ObjectFit::Cover)
        });
        let meteor = self.meteor.as_ref().zip(baked.meteor.as_ref()).zip(meteor_t).map(|((meteor, sprite), t)| {
            let travel = 1. - (1. - t).powf(1.6);
            let distance = 0.32 * w * travel;
            let head_x = meteor.head.0 * w - space::METEOR_ANGLE.cos() * distance + w * x * NEAR;
            let head_y = meteor.head.1 * h + space::METEOR_ANGLE.sin() * distance + h * y * NEAR;
            let fade = (t / 0.12).min(1.) * ((1. - t) / 0.45).min(1.);
            let (sw, sh) = (sprite.size.0 as f32 / scale, sprite.size.1 as f32 / scale);
            img(ImageSource::Render(sprite.image.clone()))
                .absolute()
                .left(snap(head_x - sprite.pad / scale))
                .top(snap(head_y - sh + sprite.pad / scale))
                .w(px(sw))
                .h(px(sh))
                .opacity(fade)
        });
        surface.children(layers).children(meteor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn textures_match_the_display_and_stay_bounded() {
        assert_eq!(texture_size(1920., 1080.), (2016, 1134));
        assert_eq!(texture_size(3840., 2160.), (4032, 2268));
        assert_eq!(texture_size(2160., 3840.), (2268, 4032));
        let (w, h) = texture_size(7680., 4320.);
        assert!(w <= MAX_EDGE as u32 && (w * h) as f32 <= MAX_AREA * 1.001);
        let (w, h) = texture_size(7680., 2160.);
        assert_eq!(w, MAX_EDGE as u32);
        assert!(h < 1200);
    }

    #[test]
    fn only_procedural_sources_are_live() {
        assert_eq!(Scene::of(WallpaperSource::Space), Some(Scene::Space));
        assert_eq!(Scene::of(WallpaperSource::Aurora), Some(Scene::Aurora));
        assert_eq!(Scene::of(WallpaperSource::Windows), None);
        assert_eq!(Scene::of(WallpaperSource::BlueSpace), None);
    }
}
