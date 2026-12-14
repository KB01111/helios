//! Deep space for OLED panels: true black, a faint galactic band with dust lanes, thousands of
//! far stars sized to the display's pixel density, and a few bright near stars with halos and
//! diffraction spikes. Light accumulates in linear space and is encoded to sRGB once, so star
//! cores stay round and halos fade smoothly at any resolution.
use std::f32::consts::TAU;

/// Shooting stars fall about 30° below the horizon, travelling left.
pub(super) const METEOR_ANGLE: f32 = 0.52;

/// SplitMix64: tiny, fast and deterministic, so every boot draws the same sky.
pub(super) struct Rng(pub(super) u64);

impl Rng {
    pub(super) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub(super) fn unit(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn lattice(x: i32, y: i32, seed: u32) -> f32 {
    let mut h =
        (x as u32).wrapping_mul(0x8DA6_B343) ^ (y as u32).wrapping_mul(0xD816_3841) ^ seed.wrapping_mul(0xCB1A_B31F);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1_E995);
    h ^= h >> 15;
    (h & 0xFFFF) as f32 / 65535.
}

fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (xf, yf) = (x.floor(), y.floor());
    let (fx, fy) = (x - xf, y - yf);
    let (sx, sy) = (fx * fx * (3. - 2. * fx), fy * fy * (3. - 2. * fy));
    let (xi, yi) = (xf as i32, yf as i32);
    let a = lattice(xi, yi, seed);
    let b = lattice(xi + 1, yi, seed);
    let c = lattice(xi, yi + 1, seed);
    let d = lattice(xi + 1, yi + 1, seed);
    a + (b - a) * sx + (c - a) * sy + (a - b - c + d) * sx * sy
}

fn fbm(x: f32, y: f32, seed: u32) -> f32 {
    let (mut sum, mut amp, mut freq) = (0., 0.5, 1.);
    for octave in 0..5 {
        sum += amp * noise(x * freq, y * freq, seed + octave);
        amp *= 0.5;
        freq *= 2.03;
    }
    sum / 0.968_75
}

/// The galactic band: a soft diagonal rising to the upper right.
fn band(u: f32, v: f32) -> f32 {
    let center = 0.74 - 0.48 * u + 0.05 * (u * TAU * 0.7).sin();
    let d = (v - center) / 0.115;
    (-d * d).exp()
}

/// Dim clouds: the band's milky core broken by dust lanes, plus rare violet and teal pockets.
fn nebula(u: f32, v: f32, aspect: f32) -> [f32; 3] {
    let (x, y) = (u * aspect, v);
    let cloud = (fbm(x * 2.6, y * 2.6, 11) * 1.6 - 0.42).clamp(0., 1.);
    let lanes = 1. - 0.85 * ((fbm(x * 6.5 + 4.1, y * 6.5, 29) - 0.47) * 4.).clamp(0., 1.);
    let core = band(u, v).powf(1.4) * cloud * lanes;
    let violet = (fbm(x * 1.7 + 9., y * 1.7, 47) * 2.4 - 1.4).clamp(0., 1.).powi(2);
    let teal = (fbm(x * 1.9 - 3., y * 1.9 + 5., 83) * 2.4 - 1.45).clamp(0., 1.).powi(2);
    let mut light = [0.; 3];
    for (c, out) in light.iter_mut().enumerate() {
        *out = 0.03 * core * [0.60, 0.66, 1.0][c]
            + 0.014 * violet * [0.55, 0.16, 0.92][c]
            + 0.009 * teal * [0.05, 0.52, 0.64][c];
        // A floor, not a fade: below it the sky is exactly black and OLED pixels stay off.
        *out = (*out - 0.0016).max(0.);
    }
    light
}

/// Star colours by temperature: mostly blue-white and white, some warm, a few orange.
fn tint(rng: &mut Rng) -> [f32; 3] {
    let roll = rng.unit();
    if roll < 0.32 {
        [0.70, 0.80, 1.0]
    } else if roll < 0.72 {
        [1.0, 0.97, 0.95]
    } else if roll < 0.91 {
        [1.0, 0.86, 0.68]
    } else {
        [1.0, 0.70, 0.46]
    }
}

/// Highlight roll-off. Overexposed light keeps its hue on the shoulder and burns to white at the
/// core, the way a bright star saturates a sensor, so the panel's full brightness goes to star
/// cores while halos keep their colour. Light under 1.0 passes through unchanged.
fn expose(light: [f32; 3]) -> [f32; 3] {
    let peak = light[0].max(light[1]).max(light[2]);
    if peak <= 1. {
        return light;
    }
    let white = ((peak - 1.) / 1.5).min(1.);
    light.map(|c| c / peak + (1. - c / peak) * white)
}

/// Linear light, accumulated per pixel.
struct Field {
    w: usize,
    h: usize,
    light: Vec<[f32; 3]>,
}

impl Field {
    fn new(w: usize, h: usize) -> Self {
        Self { w, h, light: vec![[0.; 3]; w * h] }
    }

    fn add(&mut self, x: i64, y: i64, color: [f32; 3], k: f32) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let pixel = &mut self.light[y as usize * self.w + x as usize];
        for c in 0..3 {
            pixel[c] += color[c] * k;
        }
    }

    /// A Gaussian point sampled at pixel centres; `sigma` never drops below the pixel grid.
    fn star(&mut self, cx: f32, cy: f32, sigma: f32, color: [f32; 3], peak: f32) {
        let sigma = sigma.max(0.5);
        let r = (sigma * 3.5).ceil() as i64;
        let (x0, y0) = (cx.floor() as i64, cy.floor() as i64);
        let inv = 1. / (2. * sigma * sigma);
        for y in y0 - r..=y0 + r {
            for x in x0 - r..=x0 + r {
                let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
                let k = peak * (-(dx * dx + dy * dy) * inv).exp();
                if k > 1e-5 {
                    self.add(x, y, color, k);
                }
            }
        }
    }

    /// Four axis-aligned arms, so the spikes land on the pixel grid and stay crisp.
    fn spikes(&mut self, cx: f32, cy: f32, len: f32, width: f32, color: [f32; 3], peak: f32) {
        for (ax, ay) in [(1., 0.), (-1., 0.), (0., 1.), (0., -1.)] {
            for step in 1..=len.ceil() as i64 {
                let along = step as f32;
                let k = peak * (-3.2 * along / len).exp() * (1. - along / len).max(0.);
                let (px, py) = (cx + ax * along, cy + ay * along);
                for off in -2i64..=2 {
                    let (x, y, across) = if ay == 0. {
                        let y = py.floor() as i64 + off;
                        (px.floor() as i64, y, y as f32 + 0.5 - cy)
                    } else {
                        let x = px.floor() as i64 + off;
                        (x, py.floor() as i64, x as f32 + 0.5 - cx)
                    };
                    self.add(x, y, color, k * (-(across * across) / (2. * width * width)).exp());
                }
            }
        }
    }

    /// BGRA bytes. The backdrop is opaque and dithered, but anything under one code value stays
    /// exactly zero so OLED pixels stay off. An overlay uses straight alpha, so over black it
    /// composites to the same sRGB value.
    fn encode(&self, overlay: bool) -> Vec<u8> {
        const STEPS: usize = 16_384;
        let lut: Vec<f32> = (0..=STEPS)
            .map(|i| {
                let l = i as f32 / STEPS as f32;
                if l <= 0.003_130_8 { 12.92 * l } else { 1.055 * l.powf(1. / 2.4) - 0.055 }
            })
            .collect();
        let srgb = |l: f32| lut[(l.clamp(0., 1.) * STEPS as f32) as usize];
        let mut out = vec![0u8; self.w * self.h * 4];
        for (i, (light, pixel)) in self.light.iter().zip(out.chunks_mut(4)).enumerate() {
            let (x, y) = ((i % self.w) as f32, (i / self.w) as f32);
            let noise = (52.982_918 * (0.067_110_56 * x + 0.005_837_15 * y).fract()).fract();
            let s = expose(*light).map(srgb);
            if overlay {
                let a = s[0].max(s[1]).max(s[2]).min(1.);
                if a * 255. < 1. {
                    continue;
                }
                for c in 0..3 {
                    pixel[2 - c] = (s[c] / a * 255.).round().min(255.) as u8;
                }
                pixel[3] = (a * 255. + noise).min(255.) as u8;
            } else {
                for c in 0..3 {
                    let v = s[c] * 255.;
                    pixel[2 - c] = if v < 1. { 0 } else { (v + noise).min(255.) as u8 };
                }
                pixel[3] = 255;
            }
        }
        out
    }
}

/// The backdrop (nebula and far stars, opaque) and the near stars (transparent overlay).
/// `density` is the display scale factor: star counts follow the logical area so the sky looks
/// the same on every display, while star sizes follow physical pixels so high-DPI panels get
/// finer, sharper points.
pub(super) fn layers(width: u32, height: u32, density: f32) -> [Vec<u8>; 2] {
    let (w, h) = (width as usize, height as usize);
    let (wf, hf) = (width as f32, height as f32);
    let density = density.max(0.5);
    let grow = density.sqrt();
    let logical_mp = wf * hf / (density * density) / 1.0e6;
    let aspect = wf / hf;

    let mut back = Field::new(w, h);
    // Clouds change slowly, so evaluate them on a coarse grid and interpolate.
    const CELL: usize = 4;
    let (gw, gh) = (w / CELL + 2, h / CELL + 2);
    let grid: Vec<[f32; 3]> =
        (0..gw * gh).map(|i| nebula((i % gw * CELL) as f32 / wf, (i / gw * CELL) as f32 / hf, aspect)).collect();
    for y in 0..h {
        let (gy, fy) = (y / CELL, (y % CELL) as f32 / CELL as f32);
        for x in 0..w {
            let (gx, fx) = (x / CELL, (x % CELL) as f32 / CELL as f32);
            let at = |dx: usize, dy: usize| grid[(gy + dy) * gw + gx + dx];
            let (a, b, c, d) = (at(0, 0), at(1, 0), at(0, 1), at(1, 1));
            let pixel = &mut back.light[y * w + x];
            for k in 0..3 {
                let top = a[k] + (b[k] - a[k]) * fx;
                let bottom = c[k] + (d[k] - c[k]) * fx;
                pixel[k] = top + (bottom - top) * fy;
            }
        }
    }

    let mut rng = Rng(0x5EED_0FDE_E95A_CE11);
    // Far stars crowd into the band, as the Milky Way does.
    for _ in 0..(logical_mp * 5200.) as usize {
        let (u, v) = (rng.unit(), rng.unit());
        let keep = 0.2 + 0.8 * band(u, v);
        let (roll, b, color) = (rng.unit(), rng.unit().powi(5), tint(&mut rng));
        if roll < keep {
            back.star(u * wf, v * hf, (0.5 + 0.5 * b) * grow, color, 0.05 + 1.25 * b);
        }
    }

    let mut front = Field::new(w, h);
    let spike_budget = (logical_mp * 3.).ceil() as usize;
    let mut spiked = 0;
    for _ in 0..(logical_mp * 60.) as usize {
        let (x, y) = (rng.unit() * wf, rng.unit() * hf);
        let b = 0.3 + 0.7 * rng.unit().powi(2);
        let color = tint(&mut rng);
        let core = (0.6 + 0.55 * b) * grow;
        front.star(x, y, core, color, 1.2 + 2.2 * b);
        front.star(x, y, core * 2.2, color, 0.16 * b);
        front.star(x, y, core * 5.5, color, 0.06 * b);
        if b > 0.86 && spiked < spike_budget {
            front.spikes(x, y, (10. + 30. * b) * grow, 0.55 * grow, color, 0.6 * b);
            spiked += 1;
        }
    }
    [back.encode(false), front.encode(true)]
}

/// A shooting-star sprite: the head sits `pad` pixels in from the lower-left corner, and the
/// tail runs up and to the right along [`METEOR_ANGLE`].
pub(super) struct Streak {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) pad: f32,
    pub(super) pixels: Vec<u8>,
}

pub(super) fn meteor(density: f32) -> Streak {
    let density = density.max(0.5);
    let grow = density.sqrt();
    let (len, pad) = (240. * density, 8. * density);
    let (dx, dy) = (METEOR_ANGLE.cos(), METEOR_ANGLE.sin());
    let (w, h) = ((len * dx + 2. * pad).ceil() as usize, (len * dy + 2. * pad).ceil() as usize);
    let head = (pad, h as f32 - pad);
    let mut field = Field::new(w, h);
    let glow = 2. * (2. * grow).powi(2);
    for y in 0..h {
        for x in 0..w {
            let (px, py) = (x as f32 + 0.5 - head.0, y as f32 + 0.5 - head.1);
            let t = (px * dx - py * dy) / len;
            let across = px * dy + py * dx;
            let mut k = 0.9 * (-(px * px + py * py) / glow).exp();
            if (0.0..=1.0).contains(&t) {
                let sigma = (0.75 - 0.35 * t) * grow;
                k += (1. - t).powf(2.4) * (-(across * across) / (2. * sigma * sigma)).exp();
            }
            let t = t.clamp(0., 1.);
            let color = [0.9 - 0.45 * t, 0.95 - 0.25 * t, 1.];
            field.light[y * w + x] = color.map(|c| c * k);
        }
    }
    Streak { w: w as u32, h: h as u32, pad, pixels: field.encode(true) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backdrop_is_opaque_and_mostly_true_black() {
        let [back, front] = layers(480, 270, 1.);
        let (back, _) = back.as_chunks::<4>();
        let (front, _) = front.as_chunks::<4>();
        assert!(back.iter().all(|p| p[3] == 255));
        let black = back.iter().filter(|p| p[..3] == [0, 0, 0]).count();
        assert!(black * 2 > back.len(), "only {black} of {} pixels are black", back.len());
        assert!(back.iter().any(|p| p[0].max(p[1]).max(p[2]) > 150), "no bright far star");
        let clear = front.iter().filter(|p| p[3] == 0).count();
        assert!(clear * 100 > front.len() * 95);
        assert!(front.iter().any(|p| p[3] == 255 && p[..3] == [255, 255, 255]), "no star core reaches full white");
    }

    #[test]
    fn exposure_whitens_only_overexposed_light() {
        assert_eq!(expose([0.2, 0.4, 0.9]), [0.2, 0.4, 0.9]);
        assert_eq!(expose([0.; 3]), [0.; 3]);
        let hot = expose([3., 2., 1.]);
        assert!(hot.iter().all(|c| (*c - 1.).abs() < 1e-6));
        let warm = expose([1.5, 1., 0.5]);
        assert!(warm[0] == 1. && warm[2] > 0.5 / 1.5 && warm[2] < 1.);
    }

    #[test]
    fn the_sky_is_deterministic() {
        assert!(layers(160, 90, 1.5) == layers(160, 90, 1.5));
    }

    #[test]
    fn meteor_head_outshines_its_tail() {
        let streak = meteor(1.);
        let alpha = |x: f32, y: f32| streak.pixels[((y as u32 * streak.w + x as u32) * 4 + 3) as usize];
        let head = alpha(streak.pad, streak.h as f32 - streak.pad - 1.);
        let len = 240.;
        let mid = (
            streak.pad + 0.7 * len * METEOR_ANGLE.cos(),
            streak.h as f32 - streak.pad - 0.7 * len * METEOR_ANGLE.sin(),
        );
        assert!(head > 200);
        assert!(alpha(mid.0, mid.1) < head);
        assert_eq!(alpha(streak.w as f32 - 2., streak.h as f32 - 2.), 0);
    }

    /// `cargo test -p helios-gpui-shell space::tests::preview -- --ignored` writes the sky as a PNG.
    #[test]
    #[ignore]
    fn preview() {
        let (w, h) = (2016, 1134);
        let [back, front] = layers(w, h, 1.);
        let mut out = back.clone();
        for (o, f) in out.chunks_mut(4).zip(front.chunks(4)) {
            let a = f[3] as f32 / 255.;
            for c in 0..3 {
                o[c] = (f[c] as f32 * a + o[c] as f32 * (1. - a)).round() as u8;
            }
        }
        for p in out.chunks_mut(4) {
            p.swap(0, 2);
        }
        let path = std::env::temp_dir().join("helios-space-preview.png");
        image::RgbaImage::from_raw(w, h, out).unwrap().save(&path).unwrap();
        println!("{}", path.display());
    }
}
