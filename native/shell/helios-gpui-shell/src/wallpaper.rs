//! The Windows wallpaper as the desktop's Layer 0, for people who would rather keep their own picture than the Blue
//! Space sky.
//!
//! Windows keeps a transcoded copy of the current wallpaper (`%APPDATA%\Microsoft\Windows\Themes\TranscodedWallpaper`,
//! updated by Personalization and by slideshows). The shell decodes it once on a worker thread, scaled to cover the
//! display and no larger, and watches that folder so a new wallpaper appears without a restart. Painting is then
//! one cached image quad: nothing animates, so it costs nothing per frame.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::channel::mpsc::UnboundedSender;
use gpui::RenderImage;
use image::{ImageReader, Limits};
use serde::{Deserialize, Serialize};

/// What the desktop draws under everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WallpaperSource {
    /// The Helios sky, drawn from the theme (its name predates the Ink theme; it is saved as `blueSpace`).
    #[default]
    BlueSpace,
    /// OLED-friendly procedural ribbons with pointer parallax.
    Aurora,
    /// OLED-friendly deep space: a true-black starfield with parallax and the odd shooting star.
    Space,
    /// The picture Windows uses for the desktop.
    Windows,
}

/// The largest picture worth keeping: 4K covers every common display, and more only costs memory.
pub const MAX_EDGE: u32 = 3840;
/// Maximum source dimensions and decoded RGBA buffer accepted before rejecting a wallpaper image.
pub const MAX_DECODE_EDGE: u32 = 8192;
pub const MAX_DECODE_ALLOC: u64 = 160 * 1024 * 1024;

/// The size to scale `source` to so it covers `target` (no letterboxing) without upscaling and with no edge above
/// [`MAX_EDGE`]. Aspect ratio is kept.
pub fn cover_size(source: (u32, u32), target: (u32, u32)) -> (u32, u32) {
    let (sw, sh) = (source.0.max(1) as f32, source.1.max(1) as f32);
    let (tw, th) = (target.0.max(1) as f32, target.1.max(1) as f32);
    let mut scale = (tw / sw).max(th / sh).min(1.);
    scale = scale.min(MAX_EDGE as f32 / sw.max(sh));
    (((sw * scale).round() as u32).max(1), ((sh * scale).round() as u32).max(1))
}

/// Mean luminance (0–1) of RGBA pixels across the decoded wallpaper. The scrim over a bright picture is heavier,
/// so the text on it stays readable either way.
pub fn mean_luminance(rgba: &[u8]) -> f32 {
    let pixels = rgba.as_chunks::<4>().0;
    if pixels.is_empty() {
        return 0.;
    }
    let sum: f64 = pixels
        .iter()
        .map(|pixel| 0.2126 * f64::from(pixel[0]) + 0.7152 * f64::from(pixel[1]) + 0.0722 * f64::from(pixel[2]))
        .sum();
    (sum / pixels.len() as f64 / 255.) as f32
}

/// How dark the scrim over the picture is at its lightest (the middle of the screen): 0.18 over a dark picture,
/// up to 0.73 over a white one.
pub fn scrim_strength(luminance: f32) -> f32 {
    // At peak brightness the wallpaper veil and 34% widget fill cover 82% together.
    0.18 + 0.6875 * (luminance.clamp(0., 1.) - 0.2).max(0.)
}

/// A decoded wallpaper, ready to paint.
#[derive(Debug, Clone)]
pub struct Picture {
    pub image: Arc<RenderImage>,
    pub blurred: Arc<RenderImage>,
    pub scrim: f32,
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.image, &other.image)
    }
}

/// Result of trying to load the Windows wallpaper.
#[derive(Debug, Clone, PartialEq)]
pub enum LoadOutcome {
    Loaded(Picture),
    /// Windows has no wallpaper file configured on disk (for example a solid color).
    NoneConfigured,
    /// At least one candidate file existed, but every candidate failed to read or decode.
    Failed,
}

/// Decodes raw wallpaper bytes for a display of `target` physical pixels, enforcing dimension and allocation bounds
/// before full decoding.
/// Called on the wallpaper worker only. Both inputs are in GPUI's BGRA order.
pub fn backdrop<I: image::GenericImageView<Pixel = image::Rgba<u8>>>(
    base: &I,
    foreground: Option<&I>,
) -> Arc<RenderImage> {
    let shrink = |layer: &I| {
        image::imageops::resize(
            layer,
            (base.width() / 5).max(1),
            (base.height() / 5).max(1),
            image::imageops::FilterType::Triangle,
        )
    };
    let mut small = shrink(base);
    if let Some(front) = foreground {
        image::imageops::overlay(&mut small, &shrink(front), 0, 0);
    }
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(image::imageops::blur(&small, 5.))]))
}

pub fn decode_bytes(bytes: &[u8], target: (u32, u32)) -> Option<Picture> {
    if bytes.is_empty() {
        return None;
    }
    let (src_w, src_h) = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    let decoded_bytes = u64::from(src_w).checked_mul(u64::from(src_h))?.checked_mul(4)?;
    if src_w == 0
        || src_h == 0
        || src_w > MAX_DECODE_EDGE
        || src_h > MAX_DECODE_EDGE
        || decoded_bytes > MAX_DECODE_ALLOC
    {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_EDGE);
    limits.max_image_height = Some(MAX_DECODE_EDGE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);

    let decoded = reader.decode().ok()?;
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
    // Decode runs on the wallpaper worker. Bake once, share across overlays.
    let blurred = backdrop(&rgba, None);
    Some(Picture { blurred, image: Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(rgba)])), scrim })
}

/// Decodes `path` for a display of `target` physical pixels.
pub fn decode(path: &Path, target: (u32, u32)) -> Option<Picture> {
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    if std::fs::metadata(path).ok()?.len() > MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    decode_bytes(&bytes, target)
}

/// The folder Windows keeps its transcoded wallpaper in, and that file's name.
pub fn themes_folder() -> Option<PathBuf> {
    let roaming = std::env::var_os("APPDATA").map(PathBuf::from)?;
    Some(roaming.join("Microsoft").join("Windows").join("Themes"))
}

pub const TRANSCODED: &str = "TranscodedWallpaper";

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Existing candidate wallpaper files, in preference order: `TranscodedWallpaper` first, then `SPI_GETDESKWALLPAPER`.
pub fn wallpaper_candidates() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(transcoded) = themes_folder().map(|folder| folder.join(TRANSCODED))
        && transcoded.is_file()
    {
        paths.push(transcoded);
    }
    if let Some(fallback) = crate::win32::desktop_wallpaper_path().filter(|path| path.is_file())
        && !paths.iter().any(|existing| same_path(existing, &fallback))
    {
        paths.push(fallback);
    }
    paths
}

/// Tries decoding each candidate path in order, falling back if an earlier candidate cannot be read or decoded.
pub fn load_first(paths: &[PathBuf], target: (u32, u32)) -> LoadOutcome {
    if paths.is_empty() {
        return LoadOutcome::NoneConfigured;
    }
    for path in paths {
        if let Some(picture) = decode(path, target) {
            return LoadOutcome::Loaded(picture);
        }
    }
    LoadOutcome::Failed
}

/// Loads the Windows wallpaper, falling back to `SPI_GETDESKWALLPAPER` if `TranscodedWallpaper` fails to decode.
pub fn load_windows_wallpaper(target: (u32, u32)) -> LoadOutcome {
    load_first(&wallpaper_candidates(), target)
}

/// All paths to watch for wallpaper updates: `TranscodedWallpaper` plus the active `SPI_GETDESKWALLPAPER` fallback.
pub fn watch_targets() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(transcoded) = themes_folder().map(|folder| folder.join(TRANSCODED)) {
        paths.push(transcoded);
    }
    if let Some(fallback) = crate::win32::desktop_wallpaper_path()
        && !paths.iter().any(|existing| same_path(existing, &fallback))
    {
        paths.push(fallback);
    }
    paths
}

/// Whether a filesystem event path refers to one of the watched wallpaper files.
pub fn matches_watched_path(event_path: &Path, watched: &[PathBuf]) -> bool {
    watched.iter().any(|target| {
        if same_path(event_path, target) {
            return true;
        }
        // Editors and Windows sometimes report normalized or differently-cased parent paths; match parent + name.
        match (event_path.file_name(), target.file_name(), event_path.parent(), target.parent()) {
            (Some(en), Some(tn), Some(ep), Some(tp)) => {
                en.to_string_lossy().eq_ignore_ascii_case(&tn.to_string_lossy()) && same_path(ep, tp)
            }
            _ => false,
        }
    })
}

/// Watches every unique existing parent directory of `paths` and pokes `changed` when any watched file changes.
pub fn watch_paths(paths: &[PathBuf], changed: UnboundedSender<()>) -> notify::Result<notify::RecommendedWatcher> {
    use notify::{RecursiveMode, Watcher};
    let watched = paths.to_vec();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && event.paths.iter().any(|path| matches_watched_path(path, &watched))
        {
            let _ = changed.unbounded_send(());
        }
    })?;
    let mut parents: Vec<PathBuf> = Vec::new();
    for path in paths {
        if let Some(parent) = path.parent()
            && parent.is_dir()
            && !parents.iter().any(|existing| same_path(existing, parent))
        {
            watcher.watch(parent, RecursiveMode::NonRecursive)?;
            parents.push(parent.to_path_buf());
        }
    }
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_blurs_one_downscaled_composite_without_modifying_the_source() {
        let base = image::RgbaImage::from_pixel(100, 50, image::Rgba([0, 0, 0, 255]));
        let foreground = image::RgbaImage::from_fn(100, 50, |x, _| {
            if x < 50 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0; 4]) }
        });
        let result = backdrop(&base, Some(&foreground));
        assert_eq!(result.frame_count(), 1);
        let bytes = result.as_bytes(0).unwrap();
        assert_eq!(bytes.len(), 20 * 10 * 4);
        assert!((1..255).contains(&bytes[10 * 4]));
        assert_eq!(base.get_pixel(0, 0).0, [0, 0, 0, 255]);
    }

    fn tiny_png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([40, 80, 160, 255]));
        let mut bytes = Vec::new();
        image.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    fn png_header_with_dimensions(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = tiny_png(1, 1);
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        bytes
    }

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
        assert!((scrim_strength(white) - 0.73).abs() < 1e-6);
        assert!(scrim_strength(0.5) > scrim_strength(0.2));
        assert_eq!(mean_luminance(&[]), 0.);
    }

    #[test]
    fn source_is_saved_in_camel_case() {
        assert_eq!(serde_json::from_str::<WallpaperSource>("\"aurora\"").unwrap(), WallpaperSource::Aurora);
        assert_eq!(serde_json::from_str::<WallpaperSource>("\"space\"").unwrap(), WallpaperSource::Space);
        assert_eq!(serde_json::to_string(&WallpaperSource::Windows).unwrap(), "\"windows\"");
        assert_eq!(serde_json::from_str::<WallpaperSource>("\"blueSpace\"").unwrap(), WallpaperSource::BlueSpace);
    }

    #[test]
    fn decode_enforces_dimension_bounds_before_allocating() {
        let valid = tiny_png(32, 16);
        assert!(decode_bytes(&valid, (1920, 1080)).is_some());
        let bomb = png_header_with_dimensions(MAX_DECODE_EDGE + 1, MAX_DECODE_EDGE + 1);
        assert!(decode_bytes(&bomb, (1920, 1080)).is_none());
        // Even within MAX_DECODE_EDGE on each axis, 8192x8192 RGBA = 256 MiB > MAX_DECODE_ALLOC.
        let huge_alloc = png_header_with_dimensions(MAX_DECODE_EDGE, MAX_DECODE_EDGE);
        assert!(decode_bytes(&huge_alloc, (1920, 1080)).is_none());
    }

    #[test]
    fn load_first_falls_back_when_transcoded_decode_fails() {
        let dir = std::env::temp_dir().join(format!("helios-wallpaper-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let corrupt = dir.join("TranscodedWallpaper");
        let fallback = dir.join("fallback.png");
        std::fs::write(&corrupt, b"not a valid image").unwrap();
        std::fs::write(&fallback, tiny_png(16, 16)).unwrap();

        assert_eq!(load_first(&[], (1920, 1080)), LoadOutcome::NoneConfigured);
        assert_eq!(load_first(std::slice::from_ref(&corrupt), (1920, 1080)), LoadOutcome::Failed);
        assert!(matches!(load_first(&[corrupt, fallback], (1920, 1080)), LoadOutcome::Loaded(_)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_watched_paths_including_fallback_case_insensitively() {
        let watched = vec![
            PathBuf::from(r"C:\Users\Me\AppData\Roaming\Microsoft\Windows\Themes\TranscodedWallpaper"),
            PathBuf::from(r"C:\Pictures\Wallpapers\hero.jpg"),
        ];
        assert!(matches_watched_path(Path::new(r"c:\pictures\wallpapers\HERO.JPG"), &watched));
        assert!(matches_watched_path(
            Path::new(r"C:\Users\Me\AppData\Roaming\Microsoft\Windows\Themes\transcodedwallpaper"),
            &watched
        ));
        assert!(!matches_watched_path(Path::new(r"C:\Pictures\Wallpapers\other.jpg"), &watched));
    }
}
