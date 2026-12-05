//! The Windows wallpaper as the desktop's Layer 0, for people who would rather keep their own picture than the Blue
//! Space sky.
//!
//! Windows keeps a transcoded copy of the current wallpaper (`%APPDATA%\Microsoft\Windows\Themes\TranscodedWallpaper`,
//! updated by Personalization and by slideshows). The shell decodes it once on a worker thread, scaled to cover the
//! display and no larger, and watches that folder so a new wallpaper appears without a restart. Painting is then
//! one cached image quad: nothing animates, so it costs nothing per frame.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::RenderImage;
use serde::{Deserialize, Serialize};

/// What the desktop draws under everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WallpaperSource {
    /// The Blue Space sky, drawn from the theme.
    #[default]
    BlueSpace,
    /// The picture Windows uses for the desktop.
    Windows,
}

/// The largest picture worth keeping: 4K covers every common display, and more only costs memory.
pub const MAX_EDGE: u32 = 3840;

/// The size to scale `source` to so it covers `target` (no letterboxing) without upscaling and with no edge above
/// [`MAX_EDGE`]. Aspect ratio is kept.
pub fn cover_size(source: (u32, u32), target: (u32, u32)) -> (u32, u32) {
    let (sw, sh) = (source.0.max(1) as f32, source.1.max(1) as f32);
    let (tw, th) = (target.0.max(1) as f32, target.1.max(1) as f32);
    let mut scale = (tw / sw).max(th / sh).min(1.);
    scale = scale.min(MAX_EDGE as f32 / sw.max(sh));
    (((sw * scale).round() as u32).max(1), ((sh * scale).round() as u32).max(1))
}

/// Mean luminance (0–1) of RGBA pixels, sampled. The scrim over a bright picture is heavier, so the text on it
/// stays readable either way.
pub fn mean_luminance(rgba: &[u8]) -> f32 {
    let (mut sum, mut count) = (0f32, 0u32);
    for pixel in rgba.as_chunks::<4>().0.iter().step_by(7) {
        sum += 0.2126 * f32::from(pixel[0]) + 0.7152 * f32::from(pixel[1]) + 0.0722 * f32::from(pixel[2]);
        count += 1;
    }
    if count == 0 { 0. } else { sum / count as f32 / 255. }
}

/// How dark the scrim over the picture is at its lightest (the middle of the screen): 0.18 over a dark picture,
/// up to 0.5 over a white one.
pub fn scrim_strength(luminance: f32) -> f32 {
    (0.18 + 0.4 * (luminance.clamp(0., 1.) - 0.2).max(0.)).min(0.5)
}

/// A decoded wallpaper, ready to paint.
#[derive(Debug, Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub scrim: f32,
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
    }
}

/// Decodes `path` for a display of `target` physical pixels.
pub fn decode(path: &Path, target: (u32, u32)) -> Option<Picture> {
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let decoded = image::load_from_memory(&bytes).ok()?;
    let (width, height) = cover_size((decoded.width(), decoded.height()), target);
    let mut rgba = if (width, height) == (decoded.width(), decoded.height()) {
        decoded.to_rgba8()
    } else {
        decoded.resize_exact(width, height, image::imageops::FilterType::Triangle).to_rgba8()
    };
    let scrim = scrim_strength(mean_luminance(rgba.as_raw()));
    // GPUI paints BGRA.
    for pixel in rgba.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Picture { image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(rgba)])), scrim })
}

/// The folder Windows keeps its transcoded wallpaper in, and that file's name.
pub fn themes_folder() -> Option<PathBuf> {
    let roaming = std::env::var_os("APPDATA").map(PathBuf::from)?;
    Some(roaming.join("Microsoft").join("Windows").join("Themes"))
}

pub const TRANSCODED: &str = "TranscodedWallpaper";

/// The picture to show: the transcoded copy when Windows has one, otherwise the wallpaper's own file.
pub fn windows_wallpaper() -> Option<PathBuf> {
    if let Some(transcoded) = themes_folder().map(|folder| folder.join(TRANSCODED))
        && transcoded.is_file()
    {
        return Some(transcoded);
    }
    crate::win32::desktop_wallpaper_path().filter(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_keeps_aspect_and_never_upscales() {
        // A 4K picture on a 1080p display shrinks to just cover it.
        assert_eq!(cover_size((3840, 2160), (1920, 1080)), (1920, 1080));
        // A portrait picture on a landscape display covers the width.
        assert_eq!(cover_size((1000, 2000), (800, 600)), (800, 1600));
        // Small pictures are not blown up (GPUI scales them when painting).
        assert_eq!(cover_size((640, 480), (1920, 1080)), (640, 480));
        // Huge panoramas are held to MAX_EDGE.
        let (w, h) = cover_size((16000, 4000), (16000, 4000));
        assert_eq!(w, MAX_EDGE);
        assert_eq!(h, 960);
        assert_eq!(cover_size((0, 0), (0, 0)), (1, 1));
    }

    #[test]
    fn scrim_is_heavier_over_bright_pictures() {
        let black = mean_luminance(&[0, 0, 0, 255].repeat(50));
        let white = mean_luminance(&[255, 255, 255, 255].repeat(50));
        assert!(black < 0.01 && white > 0.99);
        assert!((scrim_strength(black) - 0.18).abs() < 1e-6);
        assert!((scrim_strength(white) - 0.5).abs() < 1e-6);
        assert!(scrim_strength(0.5) > scrim_strength(0.2));
        assert_eq!(mean_luminance(&[]), 0.);
    }

    #[test]
    fn source_is_saved_in_camel_case() {
        assert_eq!(serde_json::to_string(&WallpaperSource::Windows).unwrap(), "\"windows\"");
        assert_eq!(serde_json::from_str::<WallpaperSource>("\"blueSpace\"").unwrap(), WallpaperSource::BlueSpace);
    }
}
