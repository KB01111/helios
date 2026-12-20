//! GPUI draws the preview card. A tiny owned HWND gives DWM a regular redirection surface for the live image,
//! independently of the shell's DirectComposition swap chain.

pub(super) const SETTLE: std::time::Duration = std::time::Duration::from_millis(90);

use gpui::{Bounds, Pixels, Size, Window, px, size};
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE,
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetClientRect, GetWindowDisplayAffinity, HWND_TOP, IsIconic, LWA_ALPHA, SW_HIDE,
    SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WDA_NONE,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::win32::{TaskWindow, hwnd_of};

pub struct LiveThumbnail {
    owner: HWND,
    host: HWND,
    thumbnail: Option<isize>,
    source_size: SIZE,
    client_only: bool,
    positioned: Option<(RECT, u8)>,
}

impl LiveThumbnail {
    pub fn open(window: &Window, task: &TaskWindow) -> Option<Self> {
        let owner = hwnd_of(window)?;
        let source = task.live_handle()?;
        // SAFETY: called on the shell window's GUI thread. Both HWNDs are top-level, and Drop owns the
        // lifetime of the private thumbnail relationship and the host, including on failure below.
        unsafe {
            let mut affinity = WDA_NONE.0;
            if GetWindowDisplayAffinity(source, &mut affinity).is_ok() && affinity != WDA_NONE.0 {
                return None;
            }
            let host = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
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
            // Own the host before any fallible query so Drop handles all failure paths.
            let mut preview = Self {
                owner,
                host,
                thumbnail: DwmRegisterThumbnail(host, source).ok(),
                source_size: SIZE::default(),
                client_only: false,
                positioned: None,
            };
            let thumbnail = preview.thumbnail?;
            // Minimized windows can have an empty or icon-sized client rect. Use
            // the compositor's full frame without restoring or activating them.
            let mut client = RECT::default();
            let client_size = (!IsIconic(source).as_bool() && GetClientRect(source, &mut client).is_ok())
                .then_some(SIZE { cx: client.right, cy: client.bottom })
                .filter(valid_size);
            preview.client_only = client_size.is_some();
            preview.source_size =
                client_size.or_else(|| DwmQueryThumbnailSourceSize(thumbnail).ok().filter(valid_size))?;
            Some(preview)
        }
    }

    pub fn fitted_size(&self, maximum: Size<Pixels>) -> Size<Pixels> {
        let (width, height) = fit(self.source_size, f32::from(maximum.width) as i32, f32::from(maximum.height) as i32);
        size(px(width as f32), px(height as f32))
    }

    pub fn hide(&mut self) {
        if self.positioned.take().is_some() {
            // SAFETY: the host is owned by this thumbnail and lives on the current thread.
            unsafe {
                let _ = ShowWindow(self.host, SW_HIDE);
            }
        }
    }

    pub fn present(&mut self, slot: Bounds<Pixels>, scale: f32, visibility: f32) -> bool {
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
            let alpha = (visibility * 255.).round() as u8;
            if self.positioned == Some((bounds, alpha)) {
                return true;
            }
            let Some(thumbnail) = self.thumbnail else { return false };
            let previous = self.positioned;
            if previous
                .is_none_or(|(rect, _)| rect.right - rect.left != image_width || rect.bottom - rect.top != image_height)
                && DwmUpdateThumbnailProperties(
                    thumbnail,
                    &DWM_THUMBNAIL_PROPERTIES {
                        dwFlags: DWM_TNP_RECTDESTINATION
                            | DWM_TNP_VISIBLE
                            | DWM_TNP_OPACITY
                            | DWM_TNP_SOURCECLIENTAREAONLY,
                        rcDestination: RECT { left: 0, top: 0, right: image_width, bottom: image_height },
                        fVisible: true.into(),
                        fSourceClientAreaOnly: self.client_only.into(),
                        opacity: 255,
                        ..Default::default()
                    },
                )
                .is_err()
            {
                return false;
            }
            if previous.is_none_or(|(_, old_alpha)| old_alpha != alpha)
                && SetLayeredWindowAttributes(self.host, COLORREF(0), alpha, LWA_ALPHA).is_err()
            {
                return false;
            }
            if previous.is_none_or(|(rect, _)| rect != bounds)
                && SetWindowPos(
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
            self.positioned = Some((bounds, alpha));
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

fn valid_size(size: &SIZE) -> bool {
    size.cx > 0 && size.cy > 0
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
