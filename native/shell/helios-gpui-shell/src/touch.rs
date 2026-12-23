//! The touch keyboard for the shell's search fields. GPUI draws its own text fields, so Windows does not raise the
//! touch keyboard by itself; Quick Access and All apps ask for it when they were opened by touch or pen, or while the
//! PC is in tablet posture, and put it away again when they close (only if they raised it).
//!
//! The keyboard is TabTip's `ITipInvocation::Toggle`, the documented-by-use interface Windows' own shells call; its
//! state is read from `IFrameworkInputPane::Location`, which is empty while the keyboard is hidden.

use std::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Show {
    Raised,
    #[cfg(any(windows, test))]
    AlreadyVisible,
    Failed,
}

/// Both search surfaces send their desired state to the same worker. Ownership stays on that worker.
#[derive(Default)]
pub struct Keyboard(Option<mpsc::Sender<bool>>);

impl Keyboard {
    pub fn set_desired(&mut self, visible: bool) {
        if self.0.is_none() && !visible {
            return;
        }
        let sender = self.0.get_or_insert_with(|| {
            let (sender, requests) = mpsc::channel();
            std::thread::spawn(move || follow(requests, show, hide));
            sender
        });
        let _ = sender.send(visible);
    }
}

fn follow(requests: mpsc::Receiver<bool>, mut show: impl FnMut() -> Show, mut hide: impl FnMut()) {
    let mut owned = false;
    while let Ok(visible) = requests.recv() {
        // Coalesce requests received during the previous operation before touching TabTip again.
        let visible = requests.try_iter().last().unwrap_or(visible);
        if visible && !owned {
            owned = show() == Show::Raised;
        } else if !visible && owned {
            hide();
            owned = false;
        }
    }
    if owned {
        hide();
    }
}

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
use imp::{hide, show};

#[cfg(not(windows))]
pub fn from_touch() -> bool {
    false
}
#[cfg(not(windows))]
pub fn tablet_posture() -> bool {
    false
}
#[cfg(not(windows))]
fn show() -> Show {
    Show::Failed
}
#[cfg(not(windows))]
fn hide() {}

// The COM method keeps its name, as the vtable defines it.
#[cfg(windows)]
#[allow(non_snake_case)]
mod imp {
    use super::Show;
    use std::time::{Duration, Instant};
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
    pub fn visible() -> Option<bool> {
        crate::win32::with_sta(|| {
            // SAFETY: COM calls on an apartment `with_sta` set up; the rectangle is returned by value.
            unsafe {
                let pane =
                    CoCreateInstance::<_, IFrameworkInputPane>(&FrameworkInputPane, None, CLSCTX_INPROC_SERVER).ok()?;
                pane.Location().ok().map(|rect| rect.right > rect.left && rect.bottom > rect.top)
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

    /// Waits for TabTip to finish sliding in or out after a toggle.
    fn wait_for(expected: bool) -> bool {
        let until = Instant::now() + Duration::from_millis(1500);
        loop {
            if visible() == Some(expected) {
                return true;
            }
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Shows the touch keyboard, distinguishing an existing keyboard from one we opened.
    pub(super) fn show() -> Show {
        match visible() {
            Some(true) => return Show::AlreadyVisible,
            Some(false) => {}
            None => return Show::Failed,
        }
        let result = |raised| if raised { Show::Raised } else { Show::Failed };
        if toggle() {
            return result(wait_for(true));
        }
        // TabTip is not running: starting it shows the keyboard on current Windows; if it does not, ask again.
        let common = std::env::var("CommonProgramW6432")
            .or_else(|_| std::env::var("CommonProgramFiles"))
            .unwrap_or_else(|_| r"C:\Program Files\Common Files".into());
        let tabtip = format!(r"{common}\microsoft shared\ink\TabTip.exe");
        if crate::win32::shell_open(&tabtip, None, None, None).is_err() {
            return Show::Failed;
        }
        result(wait_for(true) || (visible() == Some(false) && toggle() && wait_for(true)))
    }

    pub fn hide() {
        if visible() == Some(true) && toggle() {
            wait_for(false);
        }
    }
}

#[cfg(windows)]
mod swipe;

/// Windows Precision Touchpad advanced gestures can emit a custom keystroke.
/// Leave system gesture ownership and the user's existing mappings intact.
pub fn start_overview(store: &gpui::Entity<crate::store::Store>, cx: &mut gpui::App) {
    use futures::StreamExt;
    let (tx, mut rx) = futures::channel::mpsc::unbounded();
    let Ok(key) = crate::hotkey::parse(crate::hotkey::OVERVIEW) else { return };
    #[cfg(windows)]
    if store.read(cx).state.overview_swipe {
        let (drag, mut changes) = futures::channel::mpsc::unbounded();
        swipe::start(tx.clone(), drag);
        let target = store.downgrade();
        cx.spawn(async move |cx| {
            while let Some((dx, release)) = changes.next().await {
                if target
                    .update(cx, |s, cx| {
                        if s.workspaces.is_empty()
                            || s.palette_open
                            || s.drawer.is_some()
                            || s.editing_widgets
                            || s.state.mode != helios_ipc::shell::ShellMode::Work
                        {
                            if s.workspace_drag.1.is_none() && s.workspace_drag.0 != 0. {
                                s.workspace_drag = (0., Some(0.));
                                cx.emit(crate::store::StoreEvent::WorkspaceDrag);
                            }
                            return;
                        }
                        if release.is_some() && dx.abs() >= 0.16 {
                            let current = s.workspace_index(s.state.workspace.as_deref());
                            let next =
                                if dx < 0. { (current + 1).min(s.workspaces.len()) } else { current.saturating_sub(1) };
                            let id = next.checked_sub(1).map(|i| s.workspaces[i].id.clone());
                            s.set_workspace(id, cx);
                        }
                        s.workspace_drag = (dx, release);
                        cx.emit(crate::store::StoreEvent::WorkspaceDrag);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    let thread = crate::win32::start_hotkey(key, tx);
    if thread.is_err() {
        eprintln!("Overview shortcut Ctrl+Alt+O unavailable");
    }
    let weak = store.downgrade();
    cx.spawn(async move |cx| {
        let _thread = thread;
        while let Some(hwnd) = rx.next().await {
            if weak.update(cx, |s, cx| s.summon_overview(hwnd, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn close_during_show_hides_only_a_keyboard_the_worker_raised() {
        for result in [Show::Raised, Show::AlreadyVisible, Show::Failed] {
            let (send, receive) = mpsc::channel();
            let (started, start) = mpsc::channel();
            let (resume, resumed) = mpsc::channel();
            let (hidden, hide) = mpsc::channel();
            let worker = std::thread::spawn(move || {
                let mut hides = 0;
                follow(
                    receive,
                    || {
                        started.send(()).unwrap();
                        resumed.recv().unwrap();
                        result
                    },
                    || {
                        hides += 1;
                        hidden.send(()).unwrap();
                    },
                );
                hides
            });
            send.send(true).unwrap();
            start.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
            send.send(false).unwrap();
            resume.send(()).unwrap();
            if result == Show::Raised {
                hide.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
            }
            drop(send);
            assert_eq!(worker.join().unwrap(), usize::from(result == Show::Raised));
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    /// Read-only: asks whether the keyboard shows and where input comes from, changing nothing.
    #[test]
    fn reads_the_keyboard_state() {
        println!(
            "touch keyboard visible: {:?}, tablet: {}, touch: {}",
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
        assert_eq!(super::show(), super::Show::Raised, "start with the keyboard hidden");
        super::hide();
        std::thread::sleep(std::time::Duration::from_millis(600));
        assert_eq!(super::imp::visible(), Some(false), "the touch keyboard goes away");
    }
}
