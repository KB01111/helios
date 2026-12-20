//! Apps' pictures by their AppUserModelID, for notifications (#24): read on
//! a thread of their own and kept while PixelPerch runs. Until one is ready,
//! or when an app has none, callers draw their usual glyph.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};

use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::render::device::RenderDevice;
use crate::render::image::upload_pbgra;
use crate::taskbar::icons::icon_pixels;
use crate::taskbar::pins::valid_app_id;

/// Pictures are read at this size (px) and drawn smaller.
const PX: i32 = 64;

const RETRY_AFTER: Duration = Duration::from_secs(30);

enum Icon {
    Ready(ID2D1Bitmap1),
    Requested(Instant),
}

thread_local! {
    static ICONS: RefCell<HashMap<String, Icon>> = RefCell::new(HashMap::new());
    static ASK: RefCell<Option<Sender<String>>> = const { RefCell::new(None) };
}

/// Where Windows keeps the picture of the app `aumid`; a `shell:` entry or
/// a program's full path (the AI tab's apps) is that place already.
pub fn icon_source(aumid: &str) -> Option<String> {
    let b = aumid.as_bytes();
    let path = b.len() > 3 && b[0].is_ascii_alphabetic() && &aumid[1..3] == ":\\";
    if aumid.starts_with("shell:") || path {
        return Some(aumid.to_string());
    }
    valid_app_id(aumid).then(|| format!("shell:AppsFolder\\{aumid}"))
}

/// Starts the reading thread, once; its answers come as `AppEvent::AppIcon`.
pub fn start(tx: EventSender) {
    if ASK.with_borrow(Option::is_some) {
        return;
    }
    let (ask, asked) = channel::<String>();
    let spawned = std::thread::Builder::new().name("app-icons".into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        while let Ok(aumid) = asked.recv() {
            let Some(source) = icon_source(&aumid) else { continue };
            if let Ok((w, h, pixels)) = icon_pixels(&source, PX) {
                tx.send(AppEvent::AppIcon { aumid, size: (w, h), pixels });
            }
        }
    });
    match spawned {
        Ok(_) => ASK.with_borrow_mut(|a| *a = Some(ask)),
        Err(e) => log::debug(&format!("app icon thread failed: {e}")),
    }
}

/// Retry missing pictures on demand, without scheduling a redraw or timer.
pub fn get(aumid: &str) -> Option<ID2D1Bitmap1> {
    ICONS.with_borrow_mut(|icons| {
        match icons.get(aumid) {
            Some(Icon::Ready(bitmap)) => return Some(bitmap.clone()),
            Some(Icon::Requested(at)) if at.elapsed() < RETRY_AFTER => return None,
            _ => {}
        }
        if ASK.with_borrow(|a| a.as_ref().is_some_and(|tx| tx.send(aumid.to_string()).is_ok())) {
            icons.insert(aumid.to_string(), Icon::Requested(Instant::now()));
        }
        None
    })
}

/// A picture read on the thread, made ready to draw.
pub fn add(dev: &RenderDevice, aumid: String, size: (u32, u32), pixels: &[u8]) {
    match upload_pbgra(dev, size.0, size.1, pixels) {
        Ok(bmp) => ICONS.with_borrow_mut(|icons| icons.insert(aumid, Icon::Ready(bmp))),
        Err(e) => {
            log::debug(&format!("app icon failed: {e}"));
            None
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_icons_retry_only_on_demand_after_the_cooldown() {
        let id = "Example.App";
        assert!(get(id).is_none());
        let (tx, rx) = channel();
        ASK.with_borrow_mut(|a| *a = Some(tx));
        assert!(get(id).is_none());
        assert!(get(id).is_none());
        assert_eq!(rx.try_recv().unwrap(), id);
        assert!(rx.try_recv().is_err());
        ICONS.with_borrow_mut(|icons| icons.insert(id.into(), Icon::Requested(Instant::now() - RETRY_AFTER)));
        assert!(get(id).is_none());
        assert_eq!(rx.try_recv().unwrap(), id);
        ASK.with_borrow_mut(|a| *a = None);
        ICONS.with_borrow_mut(|icons| icons.remove(id));
    }

    #[test]
    fn an_app_is_found_in_windows_apps_folder_and_odd_ids_are_not_asked_for() {
        assert_eq!(icon_source("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App").as_deref(), Some("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert_eq!(icon_source(""), None);
        assert_eq!(icon_source(" padded "), None);
        // The AI tab's own apps name their place in full.
        assert_eq!(icon_source(r"C:\Apps\Jan.exe").as_deref(), Some(r"C:\Apps\Jan.exe"));
        assert_eq!(icon_source(r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude").as_deref(), Some(r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude"));
    }
}
