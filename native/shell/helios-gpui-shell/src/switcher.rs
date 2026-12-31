//! Desktop Alt+Tab. The popup is passive so Escape and other dismissals leave the original app alone.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::{StreamExt, channel::mpsc::unbounded};
use gpui::{
    App, AppContext, BorrowAppContext, Bounds, Entity, Subscription, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, px, size,
};
use helios_ipc::shell::ShellMode;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_MENU;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsZoomed, SW_HIDE, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetForegroundWindow, SetWindowPos, ShowWindow,
};

use crate::store::{Store, StoreEvent};
use crate::switcher_keys::{self, Gate, Gesture, Hook};
use crate::switcher_layout::{REVEAL_DELAY, SLOT, activation_unconfirmed, should_animate_exit};
use crate::views::switcher::{Entry, SwitcherView};
use crate::win32::{self, TaskWindow};

const WATCH_INTERVAL: Duration = Duration::from_millis(65);
const ACTIVATION_OBSERVATION: Duration = Duration::from_millis(750);
type WindowId = (isize, u32);
static FOREGROUND: Mutex<VecDeque<WindowId>> = Mutex::new(VecDeque::new());
static FOREGROUND_EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn record_foreground(hwnd: HWND) {
    FOREGROUND_EPOCH.fetch_add(1, SeqCst);
    let mut pid = 0;
    // SAFETY: HWND queries only, including for a window that has since closed.
    let owner = win32::task_owner(hwnd);
    unsafe { GetWindowThreadProcessId(owner, Some(&mut pid)) };
    if pid != 0
        && let Ok(mut recent) = FOREGROUND.lock()
    {
        let id = (owner.0 as isize, pid);
        recent.retain(|entry| *entry != id);
        recent.push_front(id);
        recent.truncate(128);
    }
}

/// The bar may already have activated the shell when its click handler runs.
pub fn last_external_window() -> Option<isize> {
    let recent = FOREGROUND.lock().ok()?.clone();
    recent.into_iter().find_map(|(raw, pid)| {
        if pid == std::process::id() {
            return None;
        }
        let hwnd = HWND(raw as _);
        let mut current = 0;
        // SAFETY: query only. Reject stale or reused window handles.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut current));
            (pid == current
                && windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool()
                && !windows::Win32::UI::WindowsAndMessaging::IsIconic(hwnd).as_bool())
            .then_some(raw)
        }
    })
}

fn id(window: &TaskWindow) -> WindowId {
    (window.hwnd, window.pid)
}

fn order(windows: &mut [TaskWindow], recent: &VecDeque<WindowId>) {
    // EnumWindows order is the starting order for windows that predate this process.
    windows.sort_by_key(|window| {
        (!window.focused, recent.iter().position(|&entry| entry == id(window)).unwrap_or(usize::MAX))
    });
}

struct Session {
    id: u64,
    origin: isize,
    observed_origin: isize,
    windows: Vec<TaskWindow>,
    selected: usize,
    displayed: bool,
    backward: bool,
}

impl Session {
    fn new(id: u64, origin: isize, mut windows: Vec<TaskWindow>, backward: bool) -> Option<Self> {
        if !windows.iter().any(|window| !window.focused) {
            return None;
        }
        let recent = FOREGROUND.lock().ok();
        order(&mut windows, recent.as_deref().unwrap_or(&VecDeque::new()));
        let selected = if backward { windows.len() - 1 } else { usize::from(windows[0].focused) };
        Some(Self { id, origin, observed_origin: origin, windows, selected, displayed: false, backward })
    }

    fn step(&mut self, backward: bool) {
        let len = self.windows.len();
        self.selected = (self.selected + if backward { len - 1 } else { 1 }) % len;
    }

    // If selection disappears, choose its neighbor in the surviving list.
    fn prune(&mut self, backward: bool) -> (bool, bool) {
        let previous = self.windows.len();
        let mut index = 0;
        let mut before = 0;
        let mut selected_survived = false;
        self.windows.retain(|window| {
            let eligible = window.switchable();
            if eligible && index < self.selected {
                before += 1;
            } else if index == self.selected {
                selected_survived = eligible;
            }
            index += 1;
            eligible
        });
        let len = self.windows.len();
        self.selected =
            if selected_survived || len == 0 { before } else { (before + if backward { len - 1 } else { 0 }) % len };
        (previous != len, selected_survived)
    }
}

#[derive(Clone, Copy)]
struct FocusHandoff {
    id: u64,
    observed_origin: isize,
    source: isize,
    source_owner: Option<WindowId>,
    destination: WindowId,
}

impl FocusHandoff {
    fn follows(self, id: u64, origin: isize) -> bool {
        self.id.checked_add(1) == Some(id) && (origin == self.observed_origin || origin == self.source)
    }

    fn rebase(self, id: u64, origin: isize, foreground: isize, foreground_owner: Option<WindowId>) -> Option<isize> {
        (self.follows(id, origin) && foreground_owner == Some(self.destination)).then_some(foreground)
    }
}

struct Switcher {
    store: Entity<Store>,
    popup: WindowHandle<SwitcherView>,
    gate: Arc<Gate>,
    session: Option<Session>,
    cancelled_through: u64,
    handoff: Option<FocusHandoff>,
    _hook: Hook,
    _subscriptions: Vec<Subscription>,
}

impl gpui::Global for Switcher {}

pub fn start(store: &Entity<Store>, cx: &mut App) {
    if let Err(error) = install(store, cx) {
        eprintln!("helios-gpui-shell: Desktop Alt+Tab is unavailable: {error:#}");
    }
}

fn install(store: &Entity<Store>, cx: &mut App) -> anyhow::Result<()> {
    let sid = win32::current_user_sid()?;
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(244.), px(100.)), cx))),
        kind: WindowKind::PopUp,
        show: false,
        focus: false,
        titlebar: None,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let popup = cx.open_window(options, |window, cx| {
        if let Some(hwnd) = win32::hwnd_of(window) {
            win32::set_no_activate(hwnd, true);
        }
        cx.new(|_| SwitcherView::new())
    })?;
    let result = (|| {
        let picker = popup
            .update(cx, |_, window, _| win32::hwnd_of(window))?
            .ok_or_else(|| anyhow::anyhow!("the picker has no HWND"))?;
        let gate = Arc::new(Gate::new(picker.0 as isize, &sid));
        let (send, mut receive) = unbounded();
        let hook = Hook::start(gate.clone(), send)?;
        let setting = cx.subscribe(store, |_, event, cx| {
            if matches!(event, StoreEvent::Mode | StoreEvent::Windowed | StoreEvent::Switcher) {
                cx.update_global::<Switcher, _>(|switcher, cx| switcher.apply_mode(cx));
            } else if matches!(event, StoreEvent::Icons) {
                cx.update_global::<Switcher, _>(|switcher, cx| switcher.redraw_visible(cx));
            }
        });
        let display = cx.observe_displays(|_, cx| suspend_session(cx));
        let theme = cx.observe_global::<crate::theme::ThemeGlobal>(|cx| {
            cx.update_global::<Switcher, _>(|switcher, cx| switcher.redraw_visible(cx));
        });
        cx.set_global(Switcher {
            store: store.clone(),
            popup,
            gate,
            session: None,
            cancelled_through: 0,
            handoff: None,
            _hook: hook,
            _subscriptions: vec![setting, display, theme],
        });
        cx.update_global::<Switcher, _>(|switcher, cx| switcher.apply_mode(cx));
        cx.spawn(async move |cx| {
            while let Some((id, event)) = receive.next().await {
                if let Gesture::Start { origin, .. } = event {
                    // SetForegroundWindow can complete on the target thread just after it returns.
                    // Let a queued tap observe that switch without slowing the input hook.
                    let deadline = Instant::now() + Duration::from_millis(60);
                    while Instant::now() < deadline
                        && cx.update(|cx| {
                            let switcher = cx.global::<Switcher>();
                            switcher.gate.enabled.load(SeqCst)
                                && switcher.handoff.is_some_and(|handoff| {
                                    handoff.follows(id, origin)
                                        && valid_origin(handoff.source)
                                        && handoff.source_owner != Some(handoff.destination)
                                })
                        })
                    {
                        cx.background_executor().timer(Duration::from_millis(8)).await;
                    }
                }
                cx.update(|cx| cx.update_global::<Switcher, _>(|switcher, cx| switcher.handle(id, event, cx)));
            }
        })
        .detach();
        cx.on_app_quit(|cx| {
            suspend(cx);
            async {}
        })
        .detach();
        Ok(())
    })();
    if result.is_err() {
        let _ = popup.update(cx, |_, window, _| window.remove_window());
    }
    result
}

pub fn suspend(cx: &mut App) {
    if cx.has_global::<Switcher>() {
        cx.update_global::<Switcher, _>(|switcher, cx| {
            switcher.gate.enabled.store(false, SeqCst);
            switcher.gate.active.store(0, SeqCst);
            switcher.handoff = None;
            switcher.hide(cx);
        });
    }
}

fn suspend_session(cx: &mut App) {
    cx.update_global::<Switcher, _>(|switcher, cx| {
        // A tap can already have cleared active while its Start and Commit are still queued.
        switcher.cancelled_through = switcher.gate.latest.load(SeqCst);
        switcher.gate.abandon(switcher.cancelled_through);
        switcher.handoff = None;
        switcher.hide(cx);
    });
}

fn valid_origin(origin: isize) -> bool {
    win32::is_foreground(hwnd(origin))
}

/// A foreground modal belongs to its nearest eligible app owner. Validate the process as well as the HWND so a
/// recycled handle cannot confirm the handoff; an eligible owned APPWINDOW remains a separate task.
fn task_owner_id(window: HWND) -> Option<WindowId> {
    // SAFETY: read-only HWND and process queries; stale or invalid handles have no identity.
    let owner = win32::task_owner(window);
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(owner, Some(&mut pid)) };
    (pid != 0).then_some((owner.0 as isize, pid))
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut c_void)
}

impl Switcher {
    fn redraw_visible(&mut self, cx: &mut App) {
        if self.session.as_ref().is_some_and(|session| session.displayed) {
            self.draw(cx);
        }
    }

    fn apply_mode(&mut self, cx: &mut App) {
        let state = &self.store.read(cx).state;
        let enabled =
            !self.store.read(cx).smooth && state.desktop_alt_tab && !state.windowed && state.mode == ShellMode::Work;
        self.gate.enabled.store(enabled, SeqCst);
        if !enabled {
            self.gate.active.store(0, SeqCst);
            self.handoff = None;
            self.hide(cx);
        }
    }

    fn handle(&mut self, id: u64, event: Gesture, cx: &mut App) {
        if id <= self.cancelled_through {
            self.gate.abandon(id);
            return;
        }
        if let Gesture::Start { origin: observed_origin, backward } = event {
            // The previous gesture may have ended while its cancel fade is still
            // visible. A new gesture must start with an empty, hidden popup.
            self.hide(cx);
            let handoff = self.handoff.take();
            // SAFETY: reads the current foreground and its top-level owner without changing either.
            let foreground = unsafe { GetForegroundWindow() };
            let raw = foreground.0 as isize;
            let owner = task_owner_id(foreground);
            let origin = if raw == observed_origin {
                Some(raw)
            } else {
                handoff.and_then(|handoff| handoff.rebase(id, observed_origin, raw, owner))
            };
            let Some(origin) = origin.filter(|_| self.gate.owns_input()) else {
                self.gate.abandon(id);
                return;
            };
            let Some(mut session) = Session::new(id, origin, win32::task_windows(), backward) else {
                self.gate.abandon(id);
                self.replay_if_current(id, origin, backward);
                return;
            };
            session.observed_origin = observed_origin;
            self.session = Some(session);
            if self.gate.active.load(SeqCst) == id {
                switcher_keys::suppress_alt_menu();
                // A quick tap commits without ever presenting a dimmed overlay.
                // Holding Alt or stepping again reveals the picker; commit is
                // still immediate and independent of this visual delay.
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(REVEAL_DELAY).await;
                    while cx.update(|cx| cx.update_global::<Switcher, _>(|switcher, cx| switcher.watch(id, cx))) {
                        cx.background_executor().timer(WATCH_INTERVAL).await;
                    }
                })
                .detach();
            }
            return;
        }
        let Some(session) = self.session.as_mut().filter(|session| session.id == id) else { return };
        if !self.gate.owns_input() || !valid_origin(session.origin) {
            self.hide(cx);
            return;
        }
        match event {
            Gesture::Start { .. } => unreachable!(),
            Gesture::Step { backward } => {
                let (_, selected_survived) = session.prune(backward);
                if session.windows.iter().any(|window| !window.focused) {
                    if selected_survived {
                        session.step(backward);
                    }
                    if self.gate.active.load(SeqCst) == id {
                        self.draw(cx);
                    }
                } else {
                    self.hide(cx);
                }
            }
            Gesture::Close => {
                if let Some(task) = session.windows.get(session.selected) {
                    task.request_close();
                }
            }
            Gesture::Commit => {
                let origin = hwnd(session.origin);
                let source_owner = task_owner_id(origin);
                let foreground_epoch = FOREGROUND_EPOCH.load(SeqCst);
                let activated = if let Some(target) =
                    session.windows.get(session.selected).filter(|target| target.switchable())
                    && (source_owner == Some((target.hwnd, target.pid)) || activate(target, origin))
                {
                    self.handoff = Some(FocusHandoff {
                        id,
                        observed_origin: session.observed_origin,
                        source: session.origin,
                        source_owner,
                        destination: (target.hwnd, target.pid),
                    });
                    true
                } else {
                    false
                };
                // Do not dim the selected app while handing focus over, including
                // on a refusal. Never silently activate a different target.
                self.finish(true, cx);
                if !activated {
                    self.report_activation_notice("Windows did not activate the selected window.", cx);
                } else if let Some(handoff) =
                    self.handoff.filter(|h| h.source_owner.is_some_and(|source| source != h.destination))
                {
                    // SetForegroundWindow can complete asynchronously. Allow a
                    // busy target time to respond, and never retry activation.
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(ACTIVATION_OBSERVATION).await;
                        cx.update(|cx| {
                            cx.update_global::<Switcher, _>(|picker, cx| {
                                if picker.gate.latest.load(SeqCst) == handoff.id
                                    && picker.gate.owns_input()
                                    && picker.session.is_none()
                                    && picker.handoff.is_some_and(|h| h.id == handoff.id)
                                    && activation_unconfirmed(
                                        handoff.source_owner,
                                        handoff.destination,
                                        // SAFETY: no arguments; reads only the current foreground HWND.
                                        task_owner_id(unsafe { GetForegroundWindow() }),
                                        FOREGROUND_EPOCH.load(SeqCst) != foreground_epoch,
                                    )
                                {
                                    // A timeout is not proof of refusal. The app
                                    // may finish the accepted request later.
                                    picker.report_activation_notice(
                                        "Windows has not confirmed the selected window yet.",
                                        cx,
                                    );
                                }
                            })
                        });
                    })
                    .detach();
                }
            }
            Gesture::Cancel => self.finish(false, cx),
        }
    }

    fn report_activation_notice(&self, message: &str, cx: &mut App) {
        eprintln!("helios-gpui-shell: {message}");
        self.store.update(cx, |store, cx| {
            store.notice = Some(message.into());
            cx.emit(StoreEvent::Hub);
        });
    }

    fn watch(&mut self, id: u64, cx: &mut App) -> bool {
        let Some(session) = self.session.as_mut().filter(|session| session.id == id) else { return false };
        if self.gate.active.load(SeqCst) != id {
            return false; // Key-up or Enter queued the commit already.
        }
        if !self.gate.owns_input() || !valid_origin(session.origin) {
            self.hide(cx);
            return false;
        }
        if !switcher_keys::down(VK_MENU) {
            // The hook may have queued a commit since the first active check.
            if self.gate.active.load(SeqCst) == id {
                if self._hook.queue_missed_release(id) {
                    // Let the hook thread append Commit behind queued Steps;
                    // a physical release or new gesture invalidates this id.
                    return true;
                }
                // Failed to reach the hook: cancel safely, never guess a target.
                self.hide(cx);
            }
            return false;
        }
        let (changed, _) = session.prune(false);
        let details_changed =
            session.windows.get_mut(session.selected).is_some_and(TaskWindow::refresh_switcher_details);
        if !session.windows.iter().any(|window| !window.focused) {
            self.hide(cx);
            return false;
        }
        if !session.displayed || changed || details_changed {
            self.draw(cx);
        }
        self.session.is_some()
    }

    fn draw(&mut self, cx: &mut App) {
        let Some(session) = &mut self.session else { return };
        if let Some(selected) = session.windows.get_mut(session.selected) {
            selected.refresh_switcher_details();
        }
        let Some((scale, work)) = monitor(hwnd(session.origin)) else {
            self.fail_to_open(cx);
            return;
        };
        let width = ((work.right - work.left) as f32 / scale).max(132.);
        let capacity = ((width - 20.) / SLOT).floor() as usize;
        let visible = capacity.clamp(1, 8).min(session.windows.len());
        if visible == 0 {
            self.hide(cx);
            return;
        }
        let start = session.selected.saturating_sub(visible / 2).min(session.windows.len() - visible);
        let entries = self.store.update(cx, |store, _| {
            session
                .windows
                .iter()
                .enumerate()
                .map(|(i, task)| Entry {
                    task: task.clone(),
                    icon: if (start.saturating_sub(1)..start + visible + 1).contains(&i) {
                        store.switcher_icon(task)
                    } else {
                        None
                    },
                })
                .collect()
        });
        let selected = session.selected;
        let token = session.id;
        let first = !session.displayed;
        if self
            .popup
            .update(cx, |view, _, cx| {
                view.present(token, entries, selected, visible, cx);
            })
            .is_err()
        {
            self.fail_to_open(cx);
            return;
        }
        let rect = work;
        let (x, y, w, h) = (work.left, work.top, work.right - work.left, work.bottom - work.top);
        let popup = hwnd(self.gate.picker);
        if first {
            pass_through(popup, false);
        }
        let mut current = RECT::default();
        // SAFETY: the popup is ours. Position in physical pixels on the origin's monitor and never activate it.
        let positioned = unsafe {
            let place = || SetWindowPos(popup, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            let at_target = |current: &mut RECT| GetWindowRect(popup, current).is_ok() && *current == rect;
            (!first && at_target(&mut current))
                || (place().is_ok()
                // GPUI handles WM_DPICHANGED during the move and can accept Windows' size suggestion. Apply our
                // intended row size once more after the new scale is established.
                && (at_target(&mut current) || place().is_ok() && at_target(&mut current)))
        };
        if positioned {
            session.displayed = true;
        } else {
            self.fail_to_open(cx);
        }
    }

    fn replay_if_current(&self, id: u64, origin: isize, backward: bool) {
        if self.gate.latest.load(SeqCst) == id && self.gate.owns_input() && valid_origin(origin) {
            switcher_keys::replay_tab(backward);
        }
    }

    fn fail_to_open(&mut self, cx: &mut App) {
        let failed = self.session.as_ref().map(|session| (session.id, session.origin, session.backward));
        self.hide(cx);
        if let Some((id, origin, backward)) = failed {
            self.replay_if_current(id, origin, backward);
        }
    }

    fn finish(&mut self, commit: bool, cx: &mut App) {
        let Some(session) = self.session.take() else { return };
        self.gate.abandon(session.id);
        if should_animate_exit(commit, session.displayed, win32::animations_enabled())
            && self.popup.update(cx, |view, _, cx| view.dismiss(session.selected, cx)).is_ok()
        {
            pass_through(hwnd(self.gate.picker), true);
            // A minimized or occluded popup may stop receiving frames during handoff.
            let token = session.id;
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(130)).await;
                cx.update(|cx| {
                    cx.update_global::<Switcher, _>(|picker, cx| {
                        if picker.session.is_none() && picker.gate.latest.load(SeqCst) == token {
                            picker.hide(cx);
                        }
                    })
                });
            })
            .detach();
            return;
        }
        self.hide(cx);
    }

    fn hide(&mut self, cx: &mut App) {
        if let Some(session) = self.session.take() {
            self.gate.abandon(session.id);
        }
        let _ = self.popup.update(cx, |view, _, cx| view.hide(cx));
        // SAFETY: hide our passive popup; it never had the foreground.
        unsafe {
            let _ = ShowWindow(hwnd(self.gate.picker), SW_HIDE);
        }
    }
}

/// Defer until GPUI releases the popup borrow. A stale pointer event must
/// never commit a different session or a recycled HWND.
pub(crate) fn pointer(token: u64, target: Option<WindowId>, event: Gesture, cx: &mut App) {
    cx.defer(move |cx| {
        cx.update_global::<Switcher, _>(|picker, cx| {
            if picker.gate.active.load(SeqCst) != token {
                return;
            }
            let Some(session) = picker.session.as_mut().filter(|s| s.id == token) else { return };
            if let Some(key) = target {
                let Some(i) = session.windows.iter().position(|w| id(w) == key) else { return };
                session.selected = i;
            }
            picker.handle(token, event, cx);
        })
    });
}

fn pass_through(popup: HWND, enabled: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_TRANSPARENT,
    };
    // SAFETY: the popup belongs to this UI thread. Preserve WS_EX_NOACTIVATE.
    unsafe {
        let ex = GetWindowLongPtrW(popup, GWL_EXSTYLE);
        let flag = WS_EX_TRANSPARENT.0 as isize;
        SetWindowLongPtrW(popup, GWL_EXSTYLE, if enabled { ex | flag } else { ex & !flag });
    }
}
fn monitor(origin: HWND) -> Option<(f32, RECT)> {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: DPI and work-area queries use a current monitor handle.
    unsafe {
        let monitor = MonitorFromWindow(origin, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return None;
        }
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        Some((x as f32 / 96., info.rcWork))
    }
}

pub fn fullscreen(origin: HWND) -> bool {
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let mut rect = RECT::default();
    let mut pid = 0;
    // SAFETY: read-only HWND and monitor geometry queries. The Helios desktop itself can fill the monitor.
    unsafe {
        GetWindowThreadProcessId(origin, Some(&mut pid));
        pid != windows::Win32::System::Threading::GetCurrentProcessId()
            && !IsZoomed(origin).as_bool()
            && GetMonitorInfoW(MonitorFromWindow(origin, MONITOR_DEFAULTTONEAREST), &mut info).as_bool()
            && GetWindowRect(origin, &mut rect).is_ok()
            && rect.left <= info.rcMonitor.left + 1
            && rect.top <= info.rcMonitor.top + 1
            && rect.right >= info.rcMonitor.right - 1
            && rect.bottom >= info.rcMonitor.bottom - 1
    }
}

fn activate(target: &TaskWindow, origin: HWND) -> bool {
    if win32::focus_task_window(target) {
        return true;
    }
    let Some(target) = target.live_handle() else { return false };
    // SAFETY: explicit keyboard selection, with the same short-lived input attachment as the WinUI switcher.
    unsafe {
        let source = GetWindowThreadProcessId(origin, None);
        let current = GetCurrentThreadId();
        if source != 0
            && source != current
            && win32::is_foreground(origin)
            && AttachThreadInput(current, source, true).as_bool()
        {
            let requested = SetForegroundWindow(target).as_bool();
            let _ = AttachThreadInput(current, source, false);
            return requested;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_taps_follow_only_the_previous_switchers_foreground_change() {
        let first = FocusHandoff {
            id: 1,
            observed_origin: 100,
            source: 100,
            source_owner: Some((100, 1)),
            destination: (200, 2),
        };
        assert_eq!(first.rebase(2, 100, 201, Some((200, 2))), Some(201));
        assert_eq!(first.rebase(2, 100, 300, Some((300, 3))), None);
        assert_eq!(first.rebase(2, 100, 201, Some((200, 9))), None);
        assert_eq!(first.rebase(2, 100, 201, None), None);
        assert_eq!(first.rebase(3, 100, 200, Some((200, 2))), None);
        assert_eq!(first.rebase(2, 300, 200, Some((200, 2))), None);
        let second = FocusHandoff {
            id: 2,
            observed_origin: 100,
            source: 201,
            source_owner: Some((200, 2)),
            destination: (300, 3),
        };
        assert_eq!(second.rebase(3, 100, 300, Some((300, 3))), Some(300));
    }

    fn task(hwnd: isize, focused: bool, minimized: bool) -> TaskWindow {
        TaskWindow {
            hwnd,
            pid: hwnd as u32,
            exe: format!("app{hwnd}.exe"),
            title: format!("Window {hwnd}"),
            app_id: None,
            focused,
            minimized,
        }
    }

    #[test]
    fn foreground_then_mru_then_windows_that_predate_us() {
        let mut windows = [task(3, false, false), task(4, false, false), task(2, false, true), task(1, true, false)];
        order(&mut windows, &VecDeque::from([(2, 2), (3, 99)]));
        assert_eq!(windows.map(|window| window.hwnd), [1, 2, 3, 4]);
    }

    #[test]
    fn forward_skips_origin_and_backward_wraps() {
        let windows = vec![task(1, true, false), task(2, false, true), task(3, false, false)];
        let mut forward = Session::new(1, 1, windows.clone(), false).unwrap();
        let backward = Session::new(2, 1, windows, true).unwrap();
        assert!(forward.windows[forward.selected].minimized);
        assert_eq!(backward.windows[backward.selected].hwnd, 3);
        forward.step(true);
        assert!(forward.windows[forward.selected].focused);
        forward.step(true);
        assert_eq!(forward.selected, backward.selected);
        assert!(Session::new(3, 1, vec![task(1, true, false)], false).is_none());
    }
}
