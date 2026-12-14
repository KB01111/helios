//! Procedural light ribbons for the Aurora live wallpaper (see `live.rs`).
//! Generated once off the UI thread; the black areas stay exactly black.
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

#[cfg(test)]
mod tests {
    use super::*;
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
