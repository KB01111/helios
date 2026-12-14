//! Procedural light ribbons. Generate both textures once off the UI thread.
//! Each frame only changes their placement. The black areas stay exactly black.
use std::f32::consts::TAU;

pub(super) fn raster(width: u32, height: u32, front: bool) -> Vec<u8> {
    let mut pixels = vec![0; width as usize * height as usize * 4];
    // Integrate narrower highlights over at least one source pixel.
    let aa = 1. / height as f32;
    for x in 0..width {
        let u = x as f32 / width as f32;
        let phase = TAU * u;
        let ridge = if front {
            0.63 - 0.14 * (phase + 0.62).cos() + 0.026 * (phase * 2. + 0.45).sin()
        } else {
            0.49 + 0.20 * (phase - 0.45).cos() - 0.048 * (phase * 2. - 0.3).sin()
        };
        let spread = 0.045 + 0.17 * (phase * 0.83 + if front { 0.6 } else { 1.9 }).sin().powi(2);
        let hue = (0.5 + 0.5 * (phase * 0.83 + if front { 1.3 } else { -1.7 }).cos()).powi(2);
        let tint = [40. + 130. * hue, 216. - 159. * hue, 255.];
        let energy = 0.36 + 0.64 * (phase * 0.79 + if front { 0.34 } else { 1.53 }).sin().powi(2);
        for y in 0..height {
            let v = y as f32 / height as f32;
            let d = ridge - v;
            let z = d / spread;
            let glow = (1. - d.abs() / 0.32).max(0.).powi(5);
            let edge = (1. - d.abs() / (0.001 + aa)).max(0.);
            let silk = if (0.0..1.0).contains(&z) {
                let fringe = (z.sqrt() * 62. + 2. * phase).sin().powi(8);
                (1. - z).powi(2) * (0.38 + 0.24 * fringe)
            } else {
                0.
            };
            let light = energy * (silk + 0.24 * glow + 0.34 * edge);
            let i = (y as usize * width as usize + x as usize) * 4;
            let alpha = if front { (1. - d.abs() / 0.31).max(0.).powi(2) } else { 1. };
            // Interleaved gradient noise reduces visible steps in very dark gradients.
            let noise = (52.982_918 * (0.067_110_56 * x as f32 + 0.005_837_15 * y as f32).fract()).fract();
            for c in 0..3 {
                pixels[i + 2 - c] = (tint[c] * light + edge * energy * 62. + noise) as u8;
            }
            pixels[i + 3] = (alpha * 255.) as u8;
        }
    }
    pixels
}

use super::Wallpaper;
use crate::glide::Glide;
use gpui::{
    AppContext, Context, Div, ImageSource, ParentElement, Pixels, Point, RenderImage, Styled, Task, Window, div, img,
    px,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SETTLE: Duration = Duration::from_millis(320);

#[derive(Default)]
pub(super) struct Aurora {
    layers: Option<[Arc<RenderImage>; 2]>,
    loading: Option<Task<()>>,
    motion: Option<[Glide; 2]>,
    target: [f32; 2],
    scheduled: bool,
}

fn resolution((w, h): (u32, u32)) -> (u32, u32) {
    // Limit both texture edges and total area on portrait and ultrawide displays.
    let scale = (3840. / w.max(h) as f32).min((8_294_400. / (w as f32 * h as f32)).sqrt()).min(1.);
    (((w as f32 * scale).round() as u32).max(1), ((h as f32 * scale).round() as u32).max(1))
}

impl Aurora {
    fn schedule(&mut self, window: &mut Window, cx: &mut Context<Wallpaper>) {
        if !self.scheduled {
            self.scheduled = true;
            cx.on_next_frame(window, |wall, _, cx| {
                wall.aurora.scheduled = false;
                cx.notify();
            });
        }
    }

    pub(super) fn follow(&mut self, point: Point<Pixels>, window: &mut Window, cx: &mut Context<Wallpaper>) {
        if self.layers.is_none() {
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
        if let Some(layers) = self.layers.take() {
            for layer in layers {
                let _ = window.drop_image(layer);
            }
        }
        *self = Self::default();
    }

    pub(super) fn render(&mut self, window: &mut Window, cx: &mut Context<Wallpaper>) -> Div {
        let surface = div().relative().size_full().overflow_hidden().bg(gpui::black());
        if self.layers.is_none() && self.loading.is_none() {
            let job = cx.background_spawn(async {
                let (w, h) = resolution(crate::win32::primary_screen_pixels());
                [false, true].map(|front| {
                    let image = image::RgbaImage::from_raw(w, h, raster(w, h, front)).expect("four bytes per pixel");
                    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(image)]))
                })
            });
            self.loading = Some(cx.spawn(async move |this, cx| {
                let layers = job.await;
                let _ = this.update(cx, |wall, cx| {
                    wall.aurora.layers = Some(layers);
                    cx.notify();
                });
            }));
        }
        let now = Instant::now();
        let [(x, mx), (y, my)] = self.motion.map(|axes| axes.map(|axis| axis.sample(now))).unwrap_or([(0., false); 2]);
        if (mx || my) && window.is_window_active() {
            self.schedule(window, cx);
        }
        let Some(layers) = &self.layers else { return surface };
        let size = window.viewport_size();
        let scale = window.scale_factor();
        let snap = |value: f32| px((value * scale).round() / scale);
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        surface.children(layers.iter().zip([-0.012, 0.023]).map(|(layer, depth)| {
            img(ImageSource::Render(layer.clone()))
                .absolute()
                .left(snap(w * (x * depth - 0.025)))
                .top(snap(h * (y * depth - 0.025)))
                .w(snap(w * 1.05))
                .h(snap(h * 1.05))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_on_large_and_portrait_screens() {
        assert_eq!(resolution((3840, 2160)), (3840, 2160));
        assert_eq!(resolution((4320, 7680)), (2160, 3840));
        assert_eq!(resolution((7680, 2160)), (3840, 1080));
    }
    #[test]
    fn preserves_black_and_transparent_regions() {
        let back = raster(320, 180, false);
        let front = raster(320, 180, true);
        let (back, _) = back.as_chunks::<4>();
        let (front, _) = front.as_chunks::<4>();
        assert!(back.iter().all(|p| p[3] == 255));
        assert!(back.iter().filter(|p| p[..3] == [0, 0, 0]).count() > 320 * 45);
        assert!(front.iter().any(|p| p[3] == 0));
        assert!(front.iter().any(|p| p[0] > 120 && p[3] > 240));
    }
}
