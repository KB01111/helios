//! GPUI draws the preview card. A tiny owned HWND gives DWM a regular redirection surface for the live image,
//! independently of the shell's DirectComposition swap chain.

use gpui::{Bounds, Pixels, Window};
use windows::Win32::Foundation::{HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_VISIBLE, DwmQueryThumbnailSourceSize,
    DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetWindowDisplayAffinity, HWND_TOP, IsIconic, SW_HIDE, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WDA_NONE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_POPUP,
};
use windows::core::w;

use crate::win32::{TaskWindow, hwnd_of};

pub struct LiveThumbnail {
    owner: HWND,
    host: HWND,
    thumbnail: Option<isize>,
    source_size: SIZE,
    positioned: Option<RECT>,
}

impl LiveThumbnail {
    pub fn open(window: &Window, task: &TaskWindow) -> Option<Self> {
        let owner = hwnd_of(window)?;
        let source = task.live_handle()?;
        // SAFETY: called on the shell window's GUI thread. Both HWNDs are top-level, and Drop owns the
        // lifetime of the private thumbnail relationship and the host, including on failure below.
        unsafe {
            let mut affinity = WDA_NONE.0;
            if IsIconic(source).as_bool()
                || (GetWindowDisplayAffinity(source, &mut affinity).is_ok() && affinity != WDA_NONE.0)
            {
                return None;
            }
            let host = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(owner),
                None,
                None,
                None,
            )
            .ok()?;
            let mut preview = Self { owner, host, thumbnail: None, source_size: SIZE::default(), positioned: None };
            let thumbnail = DwmRegisterThumbnail(host, source).ok()?;
            preview.thumbnail = Some(thumbnail);
            preview.source_size = DwmQueryThumbnailSourceSize(thumbnail).ok()?;
            (preview.source_size.cx > 0 && preview.source_size.cy > 0).then_some(preview)
        }
    }

    pub fn present(&mut self, slot: Bounds<Pixels>, scale: f32) -> bool {
        let device = |logical: Pixels| (f32::from(logical) * scale).round() as i32;
        let mut origin = POINT { x: device(slot.left()), y: device(slot.top()) };
        let width = device(slot.right()) - origin.x;
        let height = device(slot.bottom()) - origin.y;
        if width <= 0 || height <= 0 {
            return false;
        }
        // SAFETY: the owner and host live on this thread. Placement uses screen pixels, while the DWM
        // destination rectangle uses the popup's own client pixels.
        unsafe {
            if !ClientToScreen(self.owner, &mut origin).as_bool() {
                return false;
            }
            let (image_width, image_height) = fit(self.source_size, width, height);
            let left = origin.x + (width - image_width) / 2;
            let top = origin.y + (height - image_height) / 2;
            let bounds = RECT { left, top, right: left + image_width, bottom: top + image_height };
            if self.positioned == Some(bounds) {
                return true;
            }
            let Some(thumbnail) = self.thumbnail else { return false };
            if DwmUpdateThumbnailProperties(
                thumbnail,
                &DWM_THUMBNAIL_PROPERTIES {
                    dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY,
                    rcDestination: RECT { left: 0, top: 0, right: image_width, bottom: image_height },
                    fVisible: true.into(),
                    opacity: 255,
                    ..Default::default()
                },
            )
            .is_err()
                || SetWindowPos(
                    self.host,
                    Some(HWND_TOP),
                    left,
                    top,
                    image_width,
                    image_height,
                    SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                )
                .is_err()
            {
                return false;
            }
            self.positioned = Some(bounds);
            true
        }
    }
}

impl Drop for LiveThumbnail {
    fn drop(&mut self) {
        // SAFETY: all handles are owned here and released from the thread that created them.
        unsafe {
            let _ = ShowWindow(self.host, SW_HIDE);
            if let Some(thumbnail) = self.thumbnail {
                let _ = DwmUnregisterThumbnail(thumbnail);
            }
            let _ = DestroyWindow(self.host);
        }
    }
}

fn fit(source: SIZE, width: i32, height: i32) -> (i32, i32) {
    let ratio = (f64::from(width) / f64::from(source.cx)).min(f64::from(height) / f64::from(source.cy));
    ((f64::from(source.cx) * ratio).round().max(1.) as i32, (f64::from(source.cy) * ratio).round().max(1.) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_landscape_and_portrait_windows_without_stretching() {
        assert_eq!(fit(SIZE { cx: 1920, cy: 1080 }, 288, 164), (288, 162));
        assert_eq!(fit(SIZE { cx: 480, cy: 960 }, 288, 164), (82, 164));
    }
}
