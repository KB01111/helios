//! The touch keyboard for the shell's search fields. GPUI draws its own text fields, so Windows does not raise the
//! touch keyboard by itself; Quick Access and All apps ask for it when they were opened by touch or pen, or while the
//! PC is in tablet posture, and put it away again when they close (only if they raised it).
//!
//! The keyboard is TabTip's `ITipInvocation::Toggle`, the documented-by-use interface Windows' own shells call; its
//! state is read from `IFrameworkInputPane::Location`, which is empty while the keyboard is hidden.

/// The input that is being handled came from touch or a pen. Call while handling the click (or key) that opens the
/// field: Windows answers for the message being processed.
#[cfg(windows)]
pub fn from_touch() -> bool {
    use windows::Win32::UI::Input::{GetCurrentInputMessageSource, IMDT_PEN, IMDT_TOUCH, INPUT_MESSAGE_SOURCE};
    let mut source = INPUT_MESSAGE_SOURCE::default();
    // SAFETY: a valid out-pointer.
    unsafe { GetCurrentInputMessageSource(&mut source) }.is_ok()
        && (source.deviceType == IMDT_TOUCH || source.deviceType == IMDT_PEN)
}

/// A convertible PC is folded into tablet posture (its keyboard is away).
#[cfg(windows)]
pub fn tablet_posture() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CONVERTIBLESLATEMODE};
    // SAFETY: no pointers. 0 means slate mode on convertibles; desktops report 1 (or 0 with no support at all, which
    // the system's own touch keyboard logic also treats as "has a keyboard" when no touch screen is present).
    unsafe { GetSystemMetrics(SM_CONVERTIBLESLATEMODE) == 0 && touch_screen() }
}

#[cfg(windows)]
fn touch_screen() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_DIGITIZER};
    const NID_INTEGRATED_TOUCH: i32 = 0x01;
    // SAFETY: no pointers.
    unsafe { GetSystemMetrics(SM_DIGITIZER) & NID_INTEGRATED_TOUCH != 0 }
}

#[cfg(windows)]
pub use imp::{hide, show};

#[cfg(not(windows))]
pub fn from_touch() -> bool {
    false
}
#[cfg(not(windows))]
pub fn tablet_posture() -> bool {
    false
}
#[cfg(not(windows))]
pub fn show() -> bool {
    false
}
#[cfg(not(windows))]
pub fn hide() {}

// The COM method keeps its name, as the vtable defines it.
#[cfg(windows)]
#[allow(non_snake_case)]
mod imp {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{FrameworkInputPane, IFrameworkInputPane};
    use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
    use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, interface};

    /// TabTip's invocation object (CLSID_UIHostNoLaunch: it reaches a running TabTip without starting one).
    const UI_HOST_NO_LAUNCH: GUID = GUID::from_u128(0x4ce576fa_83dc_4f88_951c_9d0782b4e376);

    #[interface("37c994e7-432b-4834-a2f7-dce1f13b834b")]
    unsafe trait ITipInvocation: IUnknown {
        fn Toggle(&self, hwnd: HWND) -> HRESULT;
    }

    /// The touch keyboard is on screen.
    pub fn visible() -> bool {
        crate::win32::with_sta(|| {
            // SAFETY: COM calls on an apartment `with_sta` set up; the rectangle is returned by value.
            unsafe {
                let Ok(pane) =
                    CoCreateInstance::<_, IFrameworkInputPane>(&FrameworkInputPane, None, CLSCTX_INPROC_SERVER)
                else {
                    return false;
                };
                pane.Location().is_ok_and(|rect| rect.right > rect.left && rect.bottom > rect.top)
            }
        })
    }

    fn toggle() -> bool {
        crate::win32::with_sta(|| {
            // SAFETY: as above; Toggle takes the desktop window, as Windows' shells pass it.
            unsafe {
                let tip = CoCreateInstance::<_, ITipInvocation>(&UI_HOST_NO_LAUNCH, None, CLSCTX_LOCAL_SERVER);
                tip.is_ok_and(|tip| tip.Toggle(GetDesktopWindow()).is_ok())
            }
        })
    }

    /// Waits up to `limit` for the keyboard to show (it slides in after the call returns).
    fn appears(limit: std::time::Duration) -> bool {
        let until = std::time::Instant::now() + limit;
        loop {
            if visible() {
                return true;
            }
            if std::time::Instant::now() >= until {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// Shows the touch keyboard (starting TabTip when it is not running). Returns whether it is now showing.
    pub fn show() -> bool {
        if visible() {
            return true;
        }
        if toggle() {
            return appears(std::time::Duration::from_millis(1500));
        }
        // TabTip is not running: starting it shows the keyboard on current Windows; if it does not, ask again.
        let common = std::env::var("CommonProgramW6432")
            .or_else(|_| std::env::var("CommonProgramFiles"))
            .unwrap_or_else(|_| r"C:\Program Files\Common Files".into());
        let tabtip = format!(r"{common}\microsoft shared\ink\TabTip.exe");
        if crate::win32::shell_open(&tabtip, None, None, None).is_err() {
            return false;
        }
        appears(std::time::Duration::from_millis(1500)) || (toggle() && appears(std::time::Duration::from_millis(1500)))
    }

    pub fn hide() {
        if visible() {
            toggle();
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    /// Read-only: asks whether the keyboard shows and where input comes from, changing nothing.
    #[test]
    fn reads_the_keyboard_state() {
        println!(
            "touch keyboard visible: {}, tablet: {}, touch: {}",
            super::imp::visible(),
            super::tablet_posture(),
            super::from_touch()
        );
    }
}

#[cfg(all(test, windows))]
mod live {
    /// Shows the touch keyboard for a moment and puts it away. Ignored: it appears on screen.
    #[test]
    #[ignore]
    fn shows_and_hides_the_keyboard() {
        assert!(super::show(), "the touch keyboard shows");
        super::hide();
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert!(!super::imp::visible(), "the touch keyboard goes away");
    }
}
