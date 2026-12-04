//! The shell's own typefaces, compiled in so the desktop looks the same on every PC: Inter for the interface and
//! the hero clock (with tabular figures), JetBrains Mono for telemetry and paths. Both are under the SIL Open Font
//! License 1.1; the license texts sit next to the files in `assets/fonts`.

use std::borrow::Cow;

pub const UI: &str = "Inter";
pub const MONO: &str = "JetBrains Mono";

const FILES: [&[u8]; 6] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
];

/// Registers the bundled fonts with GPUI's text system. Call once, before the first window.
pub fn register(cx: &mut gpui::App) {
    if let Err(error) = cx.text_system().add_fonts(FILES.iter().map(|bytes| Cow::Borrowed(*bytes)).collect()) {
        eprintln!("helios-gpui-shell: could not load the bundled fonts: {error}");
    }
}
