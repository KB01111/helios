//! The Win32 side of the guard. Everything runs on one thread: a hidden top-level window receives the broadcasts
//! (`TaskbarCreated`, `WM_DISPLAYCHANGE`, `WM_POWERBROADCAST`, `WM_ENDSESSION`) and the out-of-context WinEvent hook,
//! hidden app-bar windows receive Explorer's app-bar notifications, and `MsgWaitForMultipleObjects` waits for the owner
//! process to end, the release event, or a peek request.
//!
//! A takeover goes Inactive → Preparing → Active → Restoring → Inactive (`plan::next`). The journal (`Record`) is on
//! disk before anything in Explorer changes, and is rewritten at every phase. Active is announced (the ack event) only
//! once Windows reports the result (`plan::check_active`); a takeover that cannot be verified within
//! `PREPARE_DEADLINE_MS` is put back. A restore is verified the same way (`plan::check_restored`) before the record is
//! deleted; one that cannot finish (Explorer missing) keeps the record for the next start or for Helios Recovery.
//!
//! The guard is per-monitor DPI aware: a DPI-unaware process sees scaled rectangles, and app bars registered with
//! them would reserve the wrong amount of space.

use crate::plan::{self, Args, Edge, Event, Exit, Observed, OwnerKind, Phase, Record, RecordStatus, Rect};
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_ABANDONED, WAIT_OBJECT_0,
    WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetProcessTimes, INFINITE, OpenEventW, OpenProcess,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    ReleaseMutex, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Shell::{
    ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE, ABM_SETPOS,
    ABM_SETSTATE, ABN_POSCHANGED, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_OBJECT_SHOW, FindWindowExW,
    GetForegroundWindow, GetPropW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, KillTimer, MB_ICONINFORMATION,
    MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MSG, MessageBoxW, MsgWaitForMultipleObjects, OBJID_WINDOW,
    PBT_APMRESUMEAUTOMATIC, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT, RegisterClassW, RegisterWindowMessageW,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer, SetWindowPos, ShowWindowAsync,
    TranslateMessage, WINEVENT_OUTOFCONTEXT, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_ENDSESSION, WM_POWERBROADCAST,
    WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};

/// The primary taskbar was shown again: hide it on the next message, not inside the WinEvent callback.
const WM_REHIDE: u32 = WM_APP + 1;
/// Explorer's notifications to the Helios app bars.
const WM_APPBAR: u32 = WM_APP + 2;
/// Re-apply after Explorer has finished rebuilding its bars (a restart or a display change arrives in bursts).
const TIMER_REAPPLY: usize = 1;
/// Checks a takeover against what Windows reports until it is verified or its deadline passes.
const TIMER_VERIFY: usize = 2;
/// Ends a peek at the taskbar.
const TIMER_PEEK: usize = 3;
const REAPPLY_AFTER_RESTART_MS: u32 = 500;
const REAPPLY_AFTER_DISPLAY_MS: u32 = 900;
/// Another app bar moved: settle ours again once the burst of notifications is over.
const REAPPLY_AFTER_APPBAR_MS: u32 = 150;
/// Something the takeover needs failed (saving the record, registering an app bar): try again after this.
const RETRY_AFTER_FAILURE_MS: u32 = 1000;
const VERIFY_EVERY_MS: u32 = 100;
/// A peek shows the taskbar this long, longer while it (or another Explorer window) has the foreground.
const PEEK_MS: u32 = 12_000;
const PEEK_EXTEND_MS: u32 = 3_000;
const PEEK_MAX: Duration = Duration::from_secs(60);
const LOG_LIMIT: u64 = 256 * 1024;

/// One registered app bar: a hidden window Explorer knows about, and the rectangle it was last given.
struct AppBar {
    edge: Edge,
    window: HWND,
    placed: Option<Rect>,
}

struct Guard {
    record: Record,
    reserve: plan::Reserve,
    record_path: PathBuf,
    log_path: PathBuf,
    bars: Vec<AppBar>,
    hook: Option<HWINEVENTHOOK>,
    hook_pid: u32,
    /// The record on disk matches `record`. Explorer is changed only once it does, so a killed guard always leaves
    /// the original state behind.
    saved: bool,
    started: Instant,
    /// The open verification window: since the takeover started, or since a change (Explorer restart, display change,
    /// resume) made Windows re-lay out its bars. `None` while verified.
    verifying_since: Option<Instant>,
    appbar_failures: u32,
    peeking_since: Option<Instant>,
    /// The primary taskbar window (and the Explorer process that owns it) the takeover state was last applied to.
    /// Another window or process there means Explorer restarted, and a state that differs is Explorer's reset rather
    /// than a user choice. The process is compared too: a new Explorer can be handed the old taskbar's handle value.
    applied_to: Option<(isize, u32)>,
    /// When a new Explorer taskbar was first seen (see `plan::EXPLORER_SETTLE_MS`).
    explorer_restarted_at: Option<Instant>,
    /// Windows has been seen with the takeover state. Until then a state that is still the original is a write that
    /// has not happened yet (a guard that died between saving the record and writing it), not a user's change.
    applied_confirmed: bool,
    ack: Option<HANDLE>,
    /// Set by a message handler: the loop restores and exits with this.
    finish: Option<(Exit, String)>,
}

thread_local! {
    static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) };
}

// Read by the window procedure and the WinEvent callback, which can run re-entrantly while `GUARD` is borrowed:
// app-bar messages make Explorer send notifications back to this thread before they return.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// Explorer restarted and forgot every app bar: register them again on the next apply.
static REREGISTER: AtomicBool = AtomicBool::new(false);

pub fn run(args: Args) -> i32 {
    let log_path = args.record.with_file_name("taskbar-guard.log");
    let log = |message: &str| write_log(&log_path, message);
    become_dpi_aware(&log);

    // Desktop and the hub's Helios mode never share the taskbar: refuse at once while the other one's takeover is live.
    if let Some(existing) = read_record(&args.record, &log)
        && plan::conflicts(&existing, args.kind, status_of(&existing))
    {
        log(&format!(
            "{:?} owns the taskbar (owner {}); not taking over for {:?}",
            existing.owner_kind, existing.owner_pid, args.kind
        ));
        return Exit::OtherOwner.code();
    }

    // One guard per session. A guard that is still finishing for a previous owner gets a moment to let go.
    let Some(mutex) = SessionMutex::acquire(3000, &log) else {
        log("another guard is active");
        return Exit::Busy.code();
    };

    // A record left by a guard that was killed holds the true original: adopt it, or it would be lost.
    let adopted = read_record(&args.record, &log);
    if let Some(existing) = &adopted
        && plan::conflicts(existing, args.kind, status_of(existing))
    {
        log("the other owner took the taskbar meanwhile");
        return Exit::OtherOwner.code();
    }

    // SAFETY: opening a process by id for SYNCHRONIZE and its start time only.
    let owner = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, args.owner) }
    {
        Ok(handle) => handle,
        Err(_) => {
            log(&format!("owner {} is gone; nothing to guard", args.owner));
            if let Some(stale) = adopted {
                restore_record(&stale, &args.record, &log, RestoreLimits::normal());
            }
            return Exit::OwnerGone.code();
        }
    };
    let owner_started = process_started(owner);

    // Explorer must be the shell and have its taskbar up; otherwise there is nothing to replace and nothing changes.
    if !wait_for_explorer(Duration::from_millis(plan::START_EXPLORER_WAIT_MS)) {
        log("Explorer's taskbar is not there; nothing changed");
        close(owner);
        return Exit::NoExplorer.code();
    }
    if adopted.is_none() && !restore_legacy_pixelperch(&legacy_pixelperch_marker(&args.record), &log) {
        close(owner);
        return Exit::SetupFailed.code();
    }

    let release_name = HSTRING::from(args.release.as_str());
    // SAFETY: a manual-reset named event; opens the owner's if it created it first.
    let release = match unsafe { CreateEventW(None, true, false, PCWSTR(release_name.as_ptr())) } {
        Ok(handle) => handle,
        Err(error) => {
            log(&format!("cannot open the release event: {error}"));
            close(owner);
            return Exit::SetupFailed.code();
        }
    };
    let ack = args.ack.as_deref().and_then(|name| {
        let name = HSTRING::from(name);
        // SAFETY: the owner's manual-reset event, created by it before starting the guard.
        unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) }.ok()
    });
    let peek = args.peek.as_deref().and_then(|name| {
        let name = HSTRING::from(name);
        // SAFETY: an auto-reset event the owner signals per peek.
        unsafe { CreateEventW(None, false, false, PCWSTR(name.as_ptr())) }.ok()
    });
    let Some(window) = register_class().then(|| create_window(w!("Helios taskbar guard"))).flatten() else {
        log("cannot create the message window");
        close(owner);
        close(release);
        return Exit::SetupFailed.code();
    };
    WINDOW.store(window.0 as isize, Ordering::Relaxed);
    // SAFETY: a constant string.
    TASKBAR_CREATED.store(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }, Ordering::Relaxed);

    let adopted_state = adopted.as_ref().and_then(|record| record.taskbar_state);
    let mut parking_owners = adopted.as_ref().map(|record| record.parking_owners.clone()).unwrap_or_default();
    if let Some(previous) = &adopted
        && previous.owner_pid != 0
        && previous.owner_pid != args.owner
        && !parking_owners.contains(&previous.owner_pid)
    {
        parking_owners.push(previous.owner_pid);
    }
    // Give queued return moves time to land during adoption. Wait between
    // enumeration rounds, and keep any unresolved owners in the new journal.
    parking_owners.retain(|pid| *pid != args.owner);
    let parking_deadline = Instant::now() + Duration::from_millis(500);
    loop {
        parking_owners.retain(|pid| !restore_parked(*pid));
        let remaining = parking_deadline.saturating_duration_since(Instant::now());
        if parking_owners.is_empty() || remaining.is_zero() {
            break;
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
    let record = Record {
        version: plan::RECORD_VERSION,
        owner_pid: args.owner,
        parking_owners,
        owner_started,
        owner_kind: Some(args.kind),
        phase: Phase::Inactive,
        taskbar_state: adopted_state.or_else(|| Some(taskbar_state())),
        applied_state: adopted.as_ref().and_then(|record| record.applied_state),
        guard_pid: Some(std::process::id()),
        release_event: Some(args.release.clone()),
        updated_ms: 0,
    };
    if adopted.is_some() {
        log(&format!("adopted an abandoned record (original state {adopted_state:?})"));
    }
    GUARD.with(|cell| {
        *cell.borrow_mut() = Some(Guard {
            record,
            reserve: args.reserve,
            record_path: args.record.clone(),
            log_path: log_path.clone(),
            bars: Vec::new(),
            hook: None,
            hook_pid: 0,
            saved: false,
            started: Instant::now(),
            verifying_since: None,
            appbar_failures: 0,
            peeking_since: None,
            applied_to: None,
            explorer_restarted_at: None,
            applied_confirmed: false,
            ack,
            finish: None,
        });
    });
    with_guard(|guard| {
        guard.transition(Event::Start);
        guard.apply();
    });
    log(&format!("preparing for {:?} owner {} (reserve {:?})", args.kind, args.owner, args.reserve));

    let mut handles = vec![owner, release];
    if let Some(peek) = peek {
        handles.push(peek);
    }
    let messages = WAIT_OBJECT_0.0 + handles.len() as u32;
    let (exit, reason, limits) = loop {
        if let Some((exit, reason)) = take_finish() {
            break (exit, reason, RestoreLimits::normal());
        }
        // SAFETY: every handle stays open for the loop's lifetime.
        let wait = unsafe { MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT) };
        match wait.0 {
            n if n == WAIT_OBJECT_0.0 => break (Exit::Restored, "the owner ended".into(), RestoreLimits::normal()),
            n if n == WAIT_OBJECT_0.0 + 1 => {
                break (Exit::Restored, "the owner released the taskbar".into(), RestoreLimits::normal());
            }
            n if n == WAIT_OBJECT_0.0 + 2 && peek.is_some() => with_guard(Guard::peek),
            n if n == messages => {
                if pump() {
                    break (Exit::Restored, "the session is ending".into(), RestoreLimits::session_ending());
                }
            }
            _ => break (Exit::Restored, "the wait failed".into(), RestoreLimits::normal()),
        }
    };
    let mut restored = false;
    with_guard(|guard| restored = guard.restore(&reason, limits, exit != Exit::Restored));
    let recovered = recovered_since(&args.record, SystemTime::now() - started_ago());
    let code = match (restored, exit) {
        (false, _) => Exit::RestoreIncomplete,
        (true, Exit::Restored) if recovered => Exit::Recovered,
        (true, exit) => exit,
    };
    log(&format!("exit {code:?} ({reason})"));
    // SAFETY: our own window and handles, released once.
    unsafe {
        let _ = DestroyWindow(window);
    }
    for handle in handles {
        close(handle);
    }
    if let Some(ack) = ack {
        close(ack);
    }
    drop(mutex);
    code.code()
}

/// How long the guard ran, for judging whether a recovery marker is newer than this takeover.
fn started_ago() -> Duration {
    let mut ago = Duration::ZERO;
    GUARD.with(|cell| {
        if let Ok(guard) = cell.try_borrow()
            && let Some(guard) = guard.as_ref()
        {
            ago = guard.started.elapsed();
        }
    });
    ago
}

fn take_finish() -> Option<(Exit, String)> {
    let mut finish = None;
    with_guard(|guard| finish = guard.finish.take());
    finish
}

/// Dispatches queued messages. True when the session is ending and the guard should restore and leave.
fn pump() -> bool {
    let mut msg = MSG::default();
    let mut ending = false;
    // SAFETY: standard message pump on this thread.
    unsafe {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_ENDSESSION && msg.wParam.0 != 0 {
                ending = true;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    ending || SESSION_ENDING.load(Ordering::Relaxed)
}

static SESSION_ENDING: AtomicBool = AtomicBool::new(false);

/// Runs `action` on the guard unless it is already in use further up this thread's stack (a re-entrant message);
/// every caller is idempotent, so skipping one is harmless.
fn with_guard(action: impl FnOnce(&mut Guard)) {
    GUARD.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut()
            && let Some(guard) = guard.as_mut()
        {
            action(guard);
        }
    });
}

impl Guard {
    fn log(&self, message: &str) {
        write_log(&self.log_path, message);
    }

    /// Moves to the next phase and journals it. An impossible transition is logged and turns into a restore.
    fn transition(&mut self, event: Event) {
        match plan::next(self.record.phase, event) {
            Some(phase) => {
                if phase != self.record.phase {
                    self.log(&format!("{:?} -> {phase:?} ({event:?}) after {} ms", self.record.phase, self.ms()));
                    self.record.phase = phase;
                    self.saved = false;
                    self.saved = self.save_record();
                }
            }
            None => {
                self.log(&format!("impossible transition {:?} on {event:?}; returning to Windows", self.record.phase));
                self.fail(Exit::NotVerified, "impossible transition");
            }
        }
    }

    fn ms(&self) -> u128 {
        self.started.elapsed().as_millis()
    }

    fn fail(&mut self, exit: Exit, why: &str) {
        if self.finish.is_none() {
            self.finish = Some((exit, why.to_string()));
            // Wake the loop: the finish is read between waits.
            post_wake();
        }
    }

    /// Switches Explorer's taskbar to auto-hide (recording the original and what it sets first), hides the primary
    /// taskbar, and keeps the Helios app bars registered where the bar and the dock are. Opens a verification window.
    fn apply(&mut self) {
        if self.finish.is_some() || matches!(self.record.phase, Phase::Restoring | Phase::Inactive) {
            return;
        }
        if tray_windows().is_empty() {
            // Explorer is restarting: TaskbarCreated brings us back. The verification window allows for it.
            self.open_verification();
            return;
        }
        let current = taskbar_state();
        let primary = primary_taskbar();
        if self.applied_to.is_some() && primary != self.applied_to {
            self.explorer_restarted_at = Some(Instant::now());
        }
        let restarted =
            self.explorer_restarted_at.is_some_and(|at| at.elapsed() < Duration::from_millis(plan::EXPLORER_SETTLE_MS));
        if self.record.applied_state == Some(current) {
            self.applied_confirmed = true;
        }
        let unwritten = !self.applied_confirmed && self.record.taskbar_state == Some(current);
        if plan::user_changed_state(self.record.applied_state, current, restarted || unwritten) {
            self.log(&format!("the taskbar state changed to {current:#x} outside Helios; keeping the user's choice"));
            self.fail(Exit::UserChanged, "the taskbar setting was changed in Windows");
            return;
        }
        if restarted && self.record.applied_state.is_some_and(|applied| applied != current) {
            self.log(&format!("Explorer restarted with taskbar state {current:#x}; applying the takeover state again"));
        }
        if self.record.applied_state.is_none()
            && let Some(target) = self.record.taskbar_state.and_then(plan::takeover_state)
        {
            self.record.applied_state = Some(target);
            self.saved = false;
        }
        if !self.saved || !self.record_path.exists() {
            self.saved = self.save_record();
        }
        if !self.saved {
            self.log("cannot save the record; Explorer's taskbar is left alone until it can be");
            self.open_verification();
            schedule(TIMER_REAPPLY, RETRY_AFTER_FAILURE_MS);
            return;
        }
        if let Some(target) = self.record.applied_state
            && current != target
        {
            set_taskbar_state(target);
            self.log(&format!("taskbar state {target:#x}"));
        }
        if self.record.applied_state.is_some() {
            self.applied_to = primary;
        }
        self.hide_primary();
        self.place_bars();
        self.rehook();
        self.open_verification();
    }

    /// Hides the primary taskbar and shows any secondary one an earlier Helios hid: a display without a Helios bar keeps
    /// Windows' taskbar (auto-hidden, at its edge).
    fn hide_primary(&self) {
        if self.peeking_since.is_some() {
            return;
        }
        for (index, bar) in tray_windows().into_iter().enumerate() {
            // SAFETY: window queries and asynchronous show commands: Explorer can be busy for a second after a state
            // change, and the guard must stay free to notice its owner ending.
            unsafe {
                let visible = IsWindowVisible(bar).as_bool();
                if index == 0 && visible {
                    let _ = ShowWindowAsync(bar, SW_HIDE);
                    self.log("hid the primary taskbar");
                } else if index > 0 && !visible {
                    let _ = ShowWindowAsync(bar, SW_SHOWNOACTIVATE);
                }
            }
        }
    }

    fn open_verification(&mut self) {
        if self.verifying_since.is_none() {
            self.verifying_since = Some(Instant::now());
        }
        schedule(TIMER_VERIFY, VERIFY_EVERY_MS);
    }

    /// Checks the takeover against what Windows reports. Preparing becomes Active (and the owner is told) only here; an
    /// unverifiable takeover past its deadline is put back.
    fn verify(&mut self) {
        let Some(since) = self.verifying_since else { return };
        if self.finish.is_some() || self.peeking_since.is_some() {
            return;
        }
        let observed = observe(self.bars.len(), self.wanted_bars());
        match plan::check_active(&observed, self.reserve) {
            Ok(()) => {
                self.verifying_since = None;
                self.appbar_failures = 0;
                self.applied_confirmed = true;
                kill(TIMER_VERIFY);
                if self.record.phase == Phase::Preparing {
                    self.transition(Event::Verified);
                    if let Some(ack) = self.ack {
                        // SAFETY: the owner's event.
                        unsafe {
                            let _ = SetEvent(ack);
                        }
                    }
                    self.log(&format!(
                        "active and verified after {} ms (work area {:?})",
                        self.ms(),
                        observed.work_area
                    ));
                } else {
                    self.log(&format!("re-verified after {} ms", since.elapsed().as_millis()));
                }
            }
            Err(unmet) => {
                let deadline = if observed.explorer { plan::PREPARE_DEADLINE_MS } else { plan::EXPLORER_WAIT_MS };
                if self.appbar_failures >= plan::APPBAR_ATTEMPTS {
                    self.fail(Exit::NotVerified, "Windows refused to register the Helios app bars");
                } else if since.elapsed() > Duration::from_millis(deadline) {
                    self.log(&format!("not verified within {deadline} ms: {unmet}"));
                    self.fail(Exit::NotVerified, unmet);
                } else if observed.explorer && observed.primary_taskbar_visible {
                    self.hide_primary();
                }
            }
        }
    }

    fn wanted_bars(&self) -> usize {
        primary_monitor().map(|monitor| plan::app_bars(monitor, self.reserve).len()).unwrap_or(0)
    }

    /// Shows the primary taskbar for a while (tray icons, the clock and notification flyouts are Windows' own), then
    /// hides it again unless an Explorer window is still in front.
    fn peek(&mut self) {
        if self.record.phase != Phase::Active || self.finish.is_some() {
            return;
        }
        if let Some(&primary) = tray_windows().first() {
            self.peeking_since = Some(Instant::now());
            // SAFETY: shows Explorer's own taskbar without taking focus.
            unsafe {
                let _ = ShowWindowAsync(primary, SW_SHOWNOACTIVATE);
            }
            schedule(TIMER_PEEK, PEEK_MS);
            self.log("peek: showing the taskbar");
        }
    }

    fn peek_tick(&mut self) {
        let Some(since) = self.peeking_since else { return };
        // SAFETY: foreground query.
        let front = unsafe { GetForegroundWindow() };
        if since.elapsed() < PEEK_MAX && self.hook_pid != 0 && window_pid(front) == self.hook_pid {
            schedule(TIMER_PEEK, PEEK_EXTEND_MS);
            return;
        }
        kill(TIMER_PEEK);
        self.peeking_since = None;
        self.log("peek over");
        self.apply();
    }

    /// Whether Explorer's primary taskbar is not the one this guard applied the takeover to (Explorer restarted).
    fn explorer_replaced(&self) -> bool {
        self.applied_to.is_none() || primary_taskbar() != self.applied_to
    }

    /// Registers, moves or removes the Helios app bars to match the reserve on the primary monitor.
    fn place_bars(&mut self) {
        if REREGISTER.swap(false, Ordering::Relaxed) {
            self.remove_bars();
        }
        let wanted = primary_monitor().map(|monitor| plan::app_bars(monitor, self.reserve)).unwrap_or_default();
        let (keep, gone): (Vec<AppBar>, Vec<AppBar>) = std::mem::take(&mut self.bars)
            .into_iter()
            .partition(|bar| wanted.iter().any(|(edge, _)| *edge == bar.edge));
        for bar in gone {
            drop_bar(bar);
        }
        self.bars = keep;
        for (edge, proposed) in wanted {
            let index = match self.bars.iter().position(|bar| bar.edge == edge) {
                Some(index) => index,
                None => match new_bar(edge) {
                    Some(bar) => {
                        self.bars.push(bar);
                        self.bars.len() - 1
                    }
                    None => {
                        self.appbar_failures += 1;
                        self.log(&format!(
                            "cannot register the {edge:?} app bar (attempt {} of {})",
                            self.appbar_failures,
                            plan::APPBAR_ATTEMPTS
                        ));
                        schedule(TIMER_REAPPLY, RETRY_AFTER_FAILURE_MS);
                        continue;
                    }
                },
            };
            let bar = &mut self.bars[index];
            let thickness = if matches!(edge, Edge::Left | Edge::Right) {
                proposed[2] - proposed[0]
            } else {
                proposed[3] - proposed[1]
            };
            let mut data = appbar_data(bar.window, edge, proposed);
            // SAFETY: a registered app bar's data, read and written by the shell.
            unsafe {
                SHAppBarMessage(ABM_QUERYPOS, &mut data);
            }
            let settled = plan::settle(edge, rect(data.rc), thickness);
            if bar.placed == Some(settled) {
                continue;
            }
            data.rc = win_rect(settled);
            // SAFETY: as above; the hidden window follows the space it reserves so Explorer's checks agree.
            unsafe {
                SHAppBarMessage(ABM_SETPOS, &mut data);
                let placed = rect(data.rc);
                let _ = SetWindowPos(
                    bar.window,
                    None,
                    placed[0],
                    placed[1],
                    placed[2] - placed[0],
                    placed[3] - placed[1],
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
            write_log(&self.log_path, &format!("{edge:?} app bar at {:?}", rect(data.rc)));
            bar.placed = Some(settled);
        }
    }

    fn remove_bars(&mut self) {
        for bar in std::mem::take(&mut self.bars) {
            drop_bar(bar);
        }
    }

    /// Follows Explorer across restarts: the hook is per process.
    fn rehook(&mut self) {
        let pid = tray_windows().first().map(|&bar| window_pid(bar)).unwrap_or(0);
        if pid == self.hook_pid && self.hook.is_some() {
            return;
        }
        self.unhook();
        self.hook_pid = pid;
        if pid == 0 {
            return;
        }
        // SAFETY: an out-of-context hook delivered to this thread's message loop.
        let hook = unsafe {
            SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_show), pid, 0, WINEVENT_OUTOFCONTEXT)
        };
        self.hook = (!hook.is_invalid()).then_some(hook);
    }

    fn unhook(&mut self) {
        if let Some(hook) = self.hook.take() {
            // SAFETY: a hook we installed.
            unsafe {
                let _ = UnhookWinEvent(hook);
            }
        }
    }

    /// Puts Windows back and verifies it. True once verified and the record is gone; false leaves the record (phase
    /// Restoring) for the next start or for Helios Recovery.
    fn restore(&mut self, reason: &str, limits: RestoreLimits, failed: bool) -> bool {
        for timer in [TIMER_REAPPLY, TIMER_VERIFY, TIMER_PEEK] {
            kill(timer);
        }
        self.log(&format!("restoring: {reason}"));
        if self.record.phase == Phase::Inactive {
            // Nothing was changed (the takeover never started): only clear a record this guard may have written.
            let _ = std::fs::remove_file(&self.record_path);
            return true;
        }
        self.transition(if failed { Event::Failed } else { Event::Release });
        self.unhook();
        self.remove_bars();
        let restored = restore_record(&self.record, &self.record_path, &|m| self.log(m), limits);
        if restored {
            self.record.phase = plan::next(self.record.phase, Event::Restored).unwrap_or(Phase::Inactive);
        }
        restored
    }

    /// Writes the record through a temporary file. True once it is on disk.
    fn save_record(&mut self) -> bool {
        self.record.updated_ms = now_ms();
        save(&self.record_path, &self.record)
    }
}

fn save(path: &Path, record: &Record) -> bool {
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, record.to_json()).is_ok() && std::fs::rename(&temp, path).is_ok()
}

#[derive(Clone, Copy)]
struct RestoreLimits {
    /// How long to wait for the taskbar to show and its state to read back.
    verify: Duration,
    /// How long to wait for Explorer to exist at all.
    explorer: Duration,
}

impl RestoreLimits {
    fn normal() -> Self {
        Self {
            verify: Duration::from_millis(plan::RESTORE_DEADLINE_MS),
            explorer: Duration::from_millis(plan::EXPLORER_WAIT_MS),
        }
    }

    /// Windows is signing out: do what can be done at once; a record left behind is handled at the next sign-in.
    fn session_ending() -> Self {
        Self { verify: Duration::from_millis(1000), explorer: Duration::from_millis(1000) }
    }
}

/// A desktop can use workspaces while Explorer still owns its taskbar.
/// Pin the owner process before acknowledging. Never touch Explorer or its journal.
pub fn watch_windows(pid: u32, ack: &str) -> i32 {
    become_dpi_aware(&|_| {});
    let Ok(owner) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return Exit::OwnerGone.code();
    };
    let name = HSTRING::from(ack);
    let Ok(ready) = (unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) }) else {
        close(owner);
        return Exit::SetupFailed.code();
    };
    let signalled = unsafe { SetEvent(ready) }.is_ok();
    close(ready);
    let exited = signalled && unsafe { WaitForSingleObject(owner, INFINITE) } == WAIT_OBJECT_0;
    close(owner);
    if !exited {
        return Exit::SetupFailed.code();
    }
    let deadline = Instant::now() + Duration::from_millis(plan::RESTORE_DEADLINE_MS);
    while !restore_parked(pid) {
        if Instant::now() >= deadline {
            return Exit::RestoreIncomplete.code();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Exit::Restored.code()
}

fn orphan_owners() -> windows::core::Result<std::collections::BTreeSet<u32>> {
    unsafe extern "system" fn inspect(h: HWND, data: LPARAM) -> windows::core::BOOL {
        if let Some(pid) = crate::parking::orphaned(h) {
            // SAFETY: EnumWindows runs synchronously with a pointer to the local set.
            unsafe { &mut *(data.0 as *mut std::collections::BTreeSet<u32>) }.insert(pid);
        }
        windows::core::BOOL(1)
    }
    let mut owners = std::collections::BTreeSet::new();
    // SAFETY: no callback outlives owners.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::EnumWindows(
            Some(inspect),
            LPARAM(std::ptr::from_mut(&mut owners) as isize),
        )?;
    }
    Ok(owners)
}

pub fn check_parking() -> i32 {
    match orphan_owners() {
        Ok(owners) if owners.is_empty() => 0,
        Ok(_) => 20,
        Err(_) => Exit::SetupFailed.code(),
    }
}

fn restore_parked(pid: u32) -> bool {
    unsafe extern "system" fn recover_window(h: HWND, owner: LPARAM) -> windows::core::BOOL {
        // SAFETY: synchronous enumeration receives a live stack tuple.
        let (pid, ok) = unsafe { &mut *(owner.0 as *mut (u32, bool)) };
        *ok &= crate::parking::restore_round(h, *pid);
        windows::core::BOOL(1)
    }
    let mut state = (pid, true);
    // SAFETY: callback does not retain the pointer.
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::EnumWindows(
            Some(recover_window),
            LPARAM(std::ptr::from_mut(&mut state) as isize),
        )
        .is_ok()
            && state.1
    }
}

#[cfg(test)]
#[test]
fn recover_after_parking_process_exits() {
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;
    const CHILD: &str = "HELIOS_TEST_PARK_FIXTURE";
    if let Ok(value) = std::env::var(CHILD) {
        let (raw, owner) = value.split_once(',').unwrap();
        let h = HWND(raw.parse::<usize>().unwrap() as *mut _);
        assert_eq!(window_pid(h), owner.parse::<u32>().unwrap());
        // SAFETY: verify this is the named, invisible fixture before moving it.
        unsafe {
            let mut title = [0u16; 64];
            let n = GetWindowTextW(h, &mut title);
            assert_eq!(String::from_utf16_lossy(&title[..n as usize]), "Helios isolated parking test");
            assert!(!IsWindowVisible(h).as_bool());
        }
        assert!(crate::parking::park(h, std::process::id()));
        std::process::exit(42);
    }
    // SAFETY: fixture belongs to the test thread, never shown or activated.
    unsafe {
        let h = CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("Helios isolated parking test"),
            WS_POPUP,
            63,
            71,
            200,
            90,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let bounds = || {
            let mut r = RECT::default();
            GetWindowRect(h, &mut r).unwrap();
            r
        };
        let before = bounds();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "guard::recover_after_parking_process_exits"])
            .env(CHILD, format!("{},{}", h.0 as usize, std::process::id()))
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > deadline {
                let _ = child.kill();
                panic!("fixture timed out");
            }
            pump_for(Duration::from_millis(10));
        }
        assert_eq!(child.wait().unwrap().code(), Some(42));
        pump_for(Duration::from_millis(50));
        assert!(bounds().right < GetSystemMetrics(SM_XVIRTUALSCREEN));
        let started = Instant::now();
        while !restore_parked(child.id()) {
            assert!(started.elapsed() < Duration::from_secs(1), "guard did not recover the fixture");
            pump_for(Duration::from_millis(10));
        }
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(bounds(), before);
        assert!(restore_parked(child.id()));
        DestroyWindow(h).unwrap();
    }
}

fn restore_record(record: &Record, path: &Path, log: &dyn Fn(&str), limits: RestoreLimits) -> bool {
    let started = Instant::now();
    let mut journal = record.clone();
    if journal.phase != Phase::Restoring {
        journal.phase = Phase::Restoring;
        journal.updated_ms = now_ms();
        if path.exists() {
            let _ = save(path, &journal);
        }
    }
    let mut wrote: Option<Option<u32>> = None;
    // The verification budget runs from when Explorer is there to verify against, not from the start: a restore that
    // waited for Explorer to come back still gets its full budget.
    let mut explorer_since: Option<Instant> = None;
    loop {
        let mut recovered = restore_parked(record.owner_pid);
        for &pid in &record.parking_owners {
            recovered &= restore_parked(pid);
        }
        let bars = tray_windows();
        if !bars.is_empty() {
            let since = *explorer_since.get_or_insert_with(Instant::now);
            for &bar in &bars {
                // SAFETY: shows Explorer's own bars again without taking focus.
                unsafe {
                    if !IsWindowVisible(bar).as_bool() {
                        let _ = ShowWindowAsync(bar, SW_SHOWNOACTIVATE);
                    }
                }
            }
            if wrote.is_none() {
                let target = plan::restore_state(record.taskbar_state, record.applied_state, taskbar_state());
                if let Some(state) = target {
                    set_taskbar_state(state);
                    log(&format!("taskbar state {state:#x} (the original)"));
                } else if record.taskbar_state.is_some() {
                    log("taskbar state left as the user set it");
                }
                wrote = Some(target);
            }
            let observed = observe(0, 0);
            // Confirm all current Explorer bars, not only the primary.
            let current_bars = tray_windows();
            let all_visible =
                !current_bars.is_empty() && current_bars.iter().all(|&bar| unsafe { IsWindowVisible(bar).as_bool() });
            if recovered && all_visible && plan::check_restored(&observed, wrote.flatten()).is_ok() {
                match std::fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        log(&format!("Windows restored, but the recovery record could not be removed: {error}"));
                        return false;
                    }
                }
                log(&format!("restored and verified in {} ms", started.elapsed().as_millis()));
                return true;
            }
            if since.elapsed() > limits.verify {
                break;
            }
        } else if started.elapsed() > limits.explorer {
            log("Explorer did not come back; the record is kept for the next start or Helios Recovery");
            return false;
        }
        pump_for(Duration::from_millis(100));
    }
    log("the restore could not be verified; the record is kept for the next start or Helios Recovery");
    false
}

/// Waits while still dispatching messages, so broadcasts sent to this thread's windows never stall.
fn pump_for(duration: Duration) {
    let until = Instant::now() + duration;
    let mut msg = MSG::default();
    while Instant::now() < until {
        // SAFETY: a short message wait and pump on this thread.
        unsafe {
            let _ = MsgWaitForMultipleObjects(None, false, 20, QS_ALLINPUT);
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

fn observe(bars_registered: usize, bars_wanted: usize) -> Observed {
    let bars = tray_windows();
    let (monitor, work_area) = primary_monitor_and_work().map_or((None, None), |(m, w)| (Some(m), Some(w)));
    Observed {
        explorer: !bars.is_empty(),
        // SAFETY: visibility query.
        primary_taskbar_visible: bars.first().is_some_and(|&bar| unsafe { IsWindowVisible(bar).as_bool() }),
        taskbar_state: taskbar_state(),
        monitor,
        work_area,
        bars_registered,
        bars_wanted,
    }
}

// ---- Recovery ----

/// `helios-guard --recover` (and the guard with no arguments: Start's Helios Recovery, `helios-recover`): puts Windows
/// back from every takeover record it can find, asks a live guard to let go first, and tells every owner to stop
/// replacing the taskbar until the user turns it on again. Works with GPUI and WinUI both closed or broken.
pub fn recover(
    record: Option<PathBuf>,
    quiet: bool,
    only_stale: bool,
    no_marker: bool,
    only_kind: Option<OwnerKind>,
    only_guard: Option<u32>,
) -> i32 {
    let records = match record {
        Some(path) => vec![path],
        None => data_dirs().into_iter().map(|dir| dir.join(RECORD_FILE_NAME)).collect(),
    };
    let first_log = records.first().map(|r| r.with_file_name("taskbar-guard.log"));
    let log_to = |path: &Path, message: &str| write_log(&path.with_file_name("taskbar-guard.log"), message);
    if let Some(path) = &first_log {
        become_dpi_aware(&|m| write_log(path, m));
    }
    let started = Instant::now();
    let mut marker_failed = false;
    if !only_stale && !no_marker {
        // Owners read this when their guard ends or before they take over again.
        let marker = format!("{{\"atMs\":{},\"by\":\"recovery\"}}", now_ms());
        for path in &records {
            if path.parent().is_some_and(Path::is_dir)
                && let Err(error) = std::fs::write(path.with_file_name(plan::RECOVERED_FILE_NAME), &marker)
            {
                marker_failed = true;
                log_to(path, &format!("could not persist the recovery marker: {error}"));
            }
        }
    }
    let mut outcome = Recovery::NothingFound;
    for path in records.iter().filter(|path| path.exists()) {
        let log = |message: &str| log_to(path, message);
        log(&format!("recovery requested ({})", if only_stale { "stale only" } else { "by the user" }));
        let result = recover_one(path, only_stale, only_kind, only_guard, &log);
        outcome = outcome.max(result);
    }
    // The old island wrote a marker even when Helios itself never managed the taskbar.
    // Keep recovery here so it also works with the island turned off.
    if only_guard.is_none() && only_kind != Some(OwnerKind::Hub) {
        for path in &records {
            let legacy = legacy_pixelperch_marker(path);
            if !legacy.exists() {
                continue;
            }
            let log = |message: &str| log_to(path, message);
            let Some(_ownership) = SessionMutex::acquire(0, &log) else {
                outcome = outcome.max(Recovery::LeftLive);
                continue;
            };
            if path.exists() {
                outcome = outcome.max(Recovery::LeftLive);
                continue;
            }
            let result =
                if restore_legacy_pixelperch(&legacy, &log) { Recovery::Restored } else { Recovery::Incomplete };
            outcome = outcome.max(result);
        }
    }
    if outcome == Recovery::NothingFound && !only_stale {
        // No journal anywhere: the safest thing that never guesses is to show every taskbar again, and say so only
        // once Windows shows them (no taskbar at all, while Explorer restarts, is not "back").
        let bars = tray_windows();
        // SAFETY: read-only visibility checks.
        let hidden = bars.is_empty() || bars.iter().any(|&bar| !unsafe { IsWindowVisible(bar) }.as_bool());
        if hidden {
            outcome = if show_taskbars() { Recovery::Restored } else { Recovery::Incomplete };
        }
    }
    // Window-only guards have no taskbar record. A manual recovery must
    // also find their dead owners without interfering with any live shell.
    if only_guard.is_none() && only_kind.is_none() {
        let deadline = Instant::now() + Duration::from_millis(plan::RESTORE_DEADLINE_MS);
        match orphan_owners() {
            Ok(mut owners) => {
                while !owners.is_empty() {
                    owners.retain(|pid| !restore_parked(*pid));
                    if owners.is_empty() {
                        break;
                    }
                    if Instant::now() >= deadline {
                        outcome = Recovery::Incomplete;
                        break;
                    }
                    pump_for(Duration::from_millis(25));
                }
            }
            Err(_) => outcome = Recovery::Incomplete,
        }
    }
    // Always try to restore first, including the no-journal fallback. Never promise
    // the next sign-in is safe if a recovery marker could not be written.
    if marker_failed || (outcome == Recovery::LeftLive && !only_stale && only_guard.is_none() && only_kind.is_none()) {
        outcome = Recovery::Incomplete;
    }
    let elapsed = started.elapsed().as_millis();
    if let Some(path) = &first_log {
        write_log(path, &format!("recovery finished: {outcome:?} in {elapsed} ms"));
    }
    if !quiet {
        let (text, icon) = match outcome {
            Recovery::Incomplete if marker_failed => (
                "Helios could not save the recovery setting. Disable Helios Desktop in Windows startup settings before signing out, then retry Helios Recovery.".to_string(),
                MB_ICONWARNING,
            ),
            Recovery::Incomplete => (
                "Helios could not fully restore the Windows taskbar. Sign out and \
                 back in, or run Helios Recovery again in a moment."
                    .to_string(),
                MB_ICONWARNING,
            ),
            _ => (
                "Windows' taskbar is back. Helios will not replace it again until you turn on \"Replace the Windows \
                 taskbar\" in Quick Access."
                    .to_string(),
                MB_ICONINFORMATION,
            ),
        };
        let text = HSTRING::from(text);
        // SAFETY: a modal message box owned by no window.
        unsafe {
            MessageBoxW(None, &text, w!("Helios Recovery"), MB_OK | icon | MB_SETFOREGROUND);
        }
    }
    match outcome {
        Recovery::Incomplete => Exit::RestoreIncomplete.code(),
        _ => Exit::Restored.code(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Recovery {
    NothingFound,
    LeftLive,
    Restored,
    Incomplete,
}

fn legacy_pixelperch_marker(record: &Path) -> PathBuf {
    record.with_file_name("PixelPerch").join("taskbar-hidden.txt")
}

/// The caller owns the session mutex and has checked for a current Helios journal.
fn restore_legacy_pixelperch(marker: &Path, log: &dyn Fn(&str)) -> bool {
    let text = match std::fs::read_to_string(marker) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return true,
        Err(error) => {
            log(&format!("cannot read the old PixelPerch taskbar marker: {error}"));
            if show_taskbars() {
                log("taskbars are visible; the original auto-hide state is unknown, so the marker was kept");
            } else {
                log("could not verify taskbar visibility; the marker was kept");
            }
            return false;
        }
    };
    let Some(record) = plan::legacy_pixelperch_record(&text, taskbar_state()) else {
        // Deleting the marker would leave auto-hide on with nothing left that knows to undo it.
        log("the old PixelPerch taskbar marker is not recognised");
        if show_taskbars() {
            log("taskbars are visible; the original auto-hide state is unknown, so the marker was kept");
        } else {
            log("could not verify taskbar visibility; the marker was kept");
        }
        return false;
    };
    log("recovering the taskbar from an earlier Helios PixelPerch build");
    restore_record(&record, marker, log, RestoreLimits::normal())
}

/// Waits for Explorer's primary taskbar, then shows and verifies the current taskbars within the same 2 s budget.
fn show_taskbars() -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut shown = Vec::new();
    while Instant::now() < deadline {
        let bars = tray_windows();
        if bars != shown {
            for &bar in &bars {
                // SAFETY: shows Explorer's own bars again without taking focus.
                unsafe {
                    let _ = ShowWindowAsync(bar, SW_SHOWNOACTIVATE);
                }
            }
            shown = bars;
        }
        // A secondary may have appeared while the show commands were posted.
        // Confirm the current set, not just the list we previously requested.
        let current = tray_windows();
        if !current.is_empty()
            && current == shown
            && current.iter().all(|&bar| unsafe { IsWindowVisible(bar) }.as_bool())
        {
            return true;
        }
        pump_for(Duration::from_millis(25).min(deadline.saturating_duration_since(Instant::now())));
    }
    false
}

fn recover_one(
    path: &Path,
    only_stale: bool,
    only_kind: Option<OwnerKind>,
    only_guard: Option<u32>,
    log: &dyn Fn(&str),
) -> Recovery {
    // Another owner's record, or a newer guard's: not this recovery's to undo.
    let not_ours = |record: &Record| {
        only_kind.is_some_and(|kind| record.owner_kind.is_some_and(|owner| owner != kind))
            || only_guard.is_some_and(|pid| record.guard_pid != Some(pid))
    };
    let Some(record) = read_record(path, log) else {
        // Damaged and moved aside by `read_record`: the original state is unknown, but the taskbars come back.
        return if show_taskbars() { Recovery::Restored } else { Recovery::Incomplete };
    };
    if not_ours(&record) {
        log(&format!(
            "the record is another takeover's ({:?}, guard {:?}); leaving it",
            record.owner_kind, record.guard_pid
        ));
        return Recovery::LeftLive;
    }
    let status = status_of(&record);
    if only_stale && status == RecordStatus::Live {
        return Recovery::LeftLive;
    }
    if status == RecordStatus::Live
        && let Some(name) = &record.release_event
    {
        // Ask the guard to restore; it verifies and removes the record itself.
        let name = HSTRING::from(name.as_str());
        // SAFETY: opening and signaling the live guard's release event.
        if let Ok(event) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(name.as_ptr())) } {
            unsafe {
                let _ = SetEvent(event);
            }
            close(event);
            log("asked the live guard to restore");
        }
    }
    // A live guard holds the session mutex until it has restored; a hung one is overridden after the wait, but only
    // when a person asked: a stale-only check (an owner starting up) never touches a session another guard holds.
    let mutex = SessionMutex::acquire(plan::RESTORE_DEADLINE_MS as u32, log);
    if mutex.is_none() {
        if only_stale {
            log("another guard holds the session; leaving it alone");
            return Recovery::LeftLive;
        }
        log("the guard did not let go in time; restoring anyway");
    }
    let Some(record) = read_record(path, log) else {
        log("the guard restored Windows");
        return Recovery::Restored;
    };
    // The journal may be a new guard's by now (it took the mutex while this one waited).
    if (only_stale && status_of(&record) == RecordStatus::Live) || not_ours(&record) {
        return Recovery::LeftLive;
    }
    if restore_record(&record, path, log, RestoreLimits::normal()) { Recovery::Restored } else { Recovery::Incomplete }
}

const RECORD_FILE_NAME: &str = "taskbar-guard.json";

/// Where takeover records can be: `HELIOS_DATA_DIR`, this package's LocalState, any installed Helios package's
/// LocalState, and the unpackaged fallback. Only folders that exist.
fn data_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("HELIOS_DATA_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    if let Some(local) = &local {
        if let Some(family) = package_family_name() {
            dirs.push(local.join("Packages").join(family).join("LocalState"));
        }
        if let Ok(entries) = std::fs::read_dir(local.join("Packages")) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with("KB01111.HeliosLauncher_") {
                    dirs.push(entry.path().join("LocalState"));
                }
            }
        }
        dirs.push(local.join("HeliosLauncher"));
    }
    let mut unique = Vec::new();
    for dir in dirs {
        if dir.is_dir() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique
}

fn package_family_name() -> Option<String> {
    let mut length = 0u32;
    // SAFETY: the documented two-call pattern; the first call asks for the length.
    unsafe {
        let _ = GetCurrentPackageFamilyName(&mut length, None);
        if length == 0 {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if GetCurrentPackageFamilyName(&mut length, Some(PWSTR(buffer.as_mut_ptr()))).0 != 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..length.saturating_sub(1) as usize]))
    }
}

/// True when `--recover` ran after `since` (its marker is newer): the owner turns its takeover off.
fn recovered_since(record: &Path, since: SystemTime) -> bool {
    std::fs::metadata(record.with_file_name(plan::RECOVERED_FILE_NAME))
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified >= since)
}

/// The record, if there is one. A damaged one is moved aside (`.corrupt-<seconds>`) and treated as absent; the
/// original state it held is lost, which the log says.
fn read_record(path: &Path, log: &dyn Fn(&str)) -> Option<Record> {
    let text = std::fs::read_to_string(path).ok()?;
    match Record::from_json(&text) {
        Some(record) => Some(record),
        None => {
            let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let aside = path.with_extension(format!("json.corrupt-{seconds}"));
            let _ = std::fs::rename(path, &aside);
            log(&format!("the record was damaged; kept as {}; the original taskbar state is unknown", aside.display()));
            None
        }
    }
}

fn status_of(record: &Record) -> RecordStatus {
    let owner_alive =
        process_alive(record.owner_pid).is_some_and(|started| plan::same_process(record.owner_started, started));
    let guard_alive = record
        .guard_pid
        .filter(|&pid| pid != std::process::id())
        .is_some_and(|pid| process_alive(pid).is_some() && process_is_guard(pid));
    plan::record_status(owner_alive, guard_alive)
}

/// `Some(start time)` while a process with this id runs.
fn process_alive(pid: u32) -> Option<Option<u64>> {
    if pid == 0 {
        return None;
    }
    // SAFETY: a query-only handle, closed below.
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: zero-timeout wait on our handle.
    let running = unsafe { WaitForSingleObject(handle, 0) } == WAIT_TIMEOUT;
    let started = process_started(handle);
    close(handle);
    running.then_some(started)
}

fn process_started(handle: HANDLE) -> Option<u64> {
    let (mut created, mut exited, mut kernel, mut user) =
        (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    // SAFETY: a process handle with query rights.
    unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some(((created.dwHighDateTime as u64) << 32) | created.dwLowDateTime as u64)
}

fn process_is_guard(pid: u32) -> bool {
    // SAFETY: a query-only handle, closed below.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return false };
    let mut buffer = [0u16; 512];
    let mut length = buffer.len() as u32;
    // SAFETY: writes at most `length` characters.
    let ok = unsafe { QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut length) }
        .is_ok();
    close(handle);
    ok && String::from_utf16_lossy(&buffer[..length as usize]).to_lowercase().ends_with("helios-guard.exe")
}

/// The session's guard mutex, released when dropped.
struct SessionMutex(HANDLE);

impl SessionMutex {
    fn acquire(wait_ms: u32, log: &dyn Fn(&str)) -> Option<Self> {
        let name = HSTRING::from(plan::MUTEX_NAME);
        // SAFETY: a named mutex in this session's namespace.
        let Ok(mutex) = (unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }) else {
            log("cannot create the session mutex");
            return None;
        };
        // SAFETY: waiting on our own handle. An abandoned mutex (a killed guard) is ours now: exactly the case to adopt.
        let wait = unsafe { WaitForSingleObject(mutex, wait_ms) };
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            Some(Self(mutex))
        } else {
            close(mutex);
            None
        }
    }
}

impl Drop for SessionMutex {
    fn drop(&mut self) {
        // SAFETY: owned by this thread since `acquire`.
        unsafe {
            let _ = ReleaseMutex(self.0);
        }
        close(self.0);
    }
}

fn close(handle: HANDLE) {
    // SAFETY: each caller closes a handle it owns once.
    unsafe {
        let _ = CloseHandle(handle);
    }
}

fn become_dpi_aware(log: &dyn Fn(&str)) {
    // The reserve and the monitor rectangles are physical pixels, which only a per-monitor-aware process sees.
    // SAFETY: process-wide setting, made before any window exists.
    if let Err(error) = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        log(&format!("cannot become per-monitor DPI aware ({error}); a scaled display may get a wrong reserve"));
    }
}

fn wait_for_explorer(limit: Duration) -> bool {
    let started = Instant::now();
    loop {
        if !tray_windows().is_empty() {
            return true;
        }
        if started.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn new_bar(edge: Edge) -> Option<AppBar> {
    let window = create_window(w!("Helios app bar"))?;
    let mut data = appbar_data(window, edge, [0; 4]);
    data.uCallbackMessage = WM_APPBAR;
    // SAFETY: registers our own window as an app bar.
    if unsafe { SHAppBarMessage(ABM_NEW, &mut data) } == 0 {
        // SAFETY: our own window.
        unsafe {
            let _ = DestroyWindow(window);
        }
        return None;
    }
    Some(AppBar { edge, window, placed: None })
}

fn drop_bar(bar: AppBar) {
    let mut data = appbar_data(bar.window, bar.edge, [0; 4]);
    // SAFETY: unregisters and destroys our own app-bar window.
    unsafe {
        SHAppBarMessage(ABM_REMOVE, &mut data);
        let _ = DestroyWindow(bar.window);
    }
}

fn appbar_data(window: HWND, edge: Edge, area: Rect) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: window,
        uEdge: match edge {
            Edge::Top => ABE_TOP,
            Edge::Left => ABE_LEFT,
            Edge::Right => ABE_RIGHT,
            Edge::Bottom => ABE_BOTTOM,
        },
        rc: win_rect(area),
        ..Default::default()
    }
}

/// `ABS_AUTOHIDE` / `ABS_ALWAYSONTOP` of Explorer's taskbar.
fn taskbar_state() -> u32 {
    let mut data = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    // SAFETY: a read-only query.
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) as u32 }
}

fn set_taskbar_state(state: u32) {
    let mut data = APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: tray_windows().first().copied().unwrap_or_default(),
        lParam: LPARAM(state as isize),
        ..Default::default()
    };
    // SAFETY: sets the taskbar's own state, as the taskbar settings page does.
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut data);
    }
}

unsafe extern "system" fn on_show(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    // Only the primary taskbar is Helios's to hide.
    if object != OBJID_WINDOW.0 || tray_windows().first() != Some(&hwnd) {
        return;
    }
    // SAFETY: posting to our own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), WM_REHIDE, WPARAM(0), LPARAM(0));
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let taskbar_created = TASKBAR_CREATED.load(Ordering::Relaxed);
    let main = window == main_window();
    match message {
        WM_REHIDE => with_guard(|guard| {
            if guard.peeking_since.is_none() {
                guard.apply();
            }
        }),
        WM_APPBAR if wparam.0 as u32 == ABN_POSCHANGED => schedule(TIMER_REAPPLY, REAPPLY_AFTER_APPBAR_MS),
        WM_APPBAR => {}
        WM_DISPLAYCHANGE | WM_DPICHANGED if main => schedule(TIMER_REAPPLY, REAPPLY_AFTER_DISPLAY_MS),
        // Back from sleep or hibernation: Explorer may have re-laid out its bars, and the primary monitor may differ.
        WM_POWERBROADCAST if main && wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC => {
            schedule(TIMER_REAPPLY, REAPPLY_AFTER_DISPLAY_MS);
        }
        WM_TIMER if wparam.0 == TIMER_REAPPLY => {
            kill(TIMER_REAPPLY);
            with_guard(Guard::apply);
        }
        WM_TIMER if wparam.0 == TIMER_VERIFY => with_guard(Guard::verify),
        WM_TIMER if wparam.0 == TIMER_PEEK => with_guard(Guard::peek_tick),
        WM_ENDSESSION if wparam.0 != 0 => SESSION_ENDING.store(true, Ordering::Relaxed),
        _ if main && message != 0 && message == taskbar_created => {
            // Helios Desktop's tray broadcasts TaskbarCreated too, to collect the apps' icons; only a new Explorer
            // taskbar (a restart) needs the app bars registered again.
            let mut replaced = true;
            with_guard(|guard| replaced = guard.explorer_replaced());
            if replaced {
                REREGISTER.store(true, Ordering::Relaxed);
                schedule(TIMER_REAPPLY, REAPPLY_AFTER_RESTART_MS);
            }
        }
        // SAFETY: default handling for everything else.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

fn main_window() -> HWND {
    HWND(WINDOW.load(Ordering::Relaxed) as *mut c_void)
}

/// Posts a no-op so `MsgWaitForMultipleObjects` returns and the loop reads `finish`.
fn post_wake() {
    // SAFETY: posting to our own window.
    unsafe {
        let _ = PostMessageW(Some(main_window()), WM_APP + 3, WPARAM(0), LPARAM(0));
    }
}

fn schedule(timer: usize, delay_ms: u32) {
    // SAFETY: a timer on our own window; setting it again restarts the countdown, which coalesces bursts.
    unsafe {
        SetTimer(Some(main_window()), timer, delay_ms, None);
    }
}

fn kill(timer: usize) {
    // SAFETY: our own timer.
    unsafe {
        let _ = KillTimer(Some(main_window()), timer);
    }
}

const CLASS: PCWSTR = w!("HeliosTaskbarGuard");

fn register_class() -> bool {
    // SAFETY: registers this process's window class once.
    unsafe {
        let Ok(module) = GetModuleHandleW(None) else { return false };
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: HINSTANCE(module.0),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&class) != 0
    }
}

/// A hidden top-level window (not message-only: those never receive broadcasts such as `TaskbarCreated`, and an app
/// bar must be a real window).
fn create_window(title: PCWSTR) -> Option<HWND> {
    // SAFETY: creates a window of our class owned by this thread; it is never shown.
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            CLASS,
            title,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(module.0)),
            None,
        )
        .ok()
    }
}

/// Explorer's primary taskbar first, then the secondary ones.
fn tray_windows() -> Vec<HWND> {
    let mut primary = None;
    let mut secondaries = Vec::new();
    // SAFETY: window lookups by class name.
    unsafe {
        // Helios Desktop's tray window has the same class while it collects the apps' icons; it is not Explorer's.
        let mut after: Option<HWND> = None;
        for _ in 0..16 {
            let Ok(next) = FindWindowExW(None, after, w!("Shell_TrayWnd"), PCWSTR::null()) else { break };
            if next.is_invalid() {
                break;
            }
            if GetPropW(next, w!("HeliosTrayHost")).is_invalid() {
                primary = Some(next);
                break;
            }
            after = Some(next);
        }
        let mut after: Option<HWND> = None;
        while let Ok(next) = FindWindowExW(None, after, w!("Shell_SecondaryTrayWnd"), PCWSTR::null()) {
            if next.is_invalid() || secondaries.contains(&next) {
                break;
            }
            secondaries.push(next);
            after = Some(next);
        }
    }
    // Never promote a secondary to primary, even if Explorer removed the
    // primary while enumerating other displays.
    secondaries.retain(|&bar| unsafe { IsWindow(Some(bar)).as_bool() });
    let primary = primary.filter(|&bar| unsafe { IsWindow(Some(bar)).as_bool() });
    plan::ordered_taskbars(primary, secondaries, |bar| bar.0 as usize)
}

/// Explorer's primary taskbar as its handle value and owning process id.
fn primary_taskbar() -> Option<(isize, u32)> {
    tray_windows().first().map(|&bar| (bar.0 as isize, window_pid(bar)))
}

fn window_pid(window: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: writes the owning process id.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut pid));
    }
    pid
}

/// The primary monitor's full rectangle, in physical pixels.
fn primary_monitor() -> Option<Rect> {
    primary_monitor_and_work().map(|(monitor, _)| monitor)
}

fn primary_monitor_and_work() -> Option<(Rect, Rect)> {
    // SAFETY: monitor queries.
    unsafe {
        // Windows puts the primary monitor's top-left corner at (0, 0) of the virtual screen, so that point always lies on it.
        let monitor = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        GetMonitorInfoW(monitor, &mut info).as_bool().then(|| (rect(info.rcMonitor), rect(info.rcWork)))
    }
}

fn rect(r: RECT) -> Rect {
    [r.left, r.top, r.right, r.bottom]
}

fn win_rect(r: Rect) -> RECT {
    RECT { left: r[0], top: r[1], right: r[2], bottom: r[3] }
}

fn write_log(path: &Path, message: &str) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LOG_LIMIT) {
        let _ = std::fs::remove_file(path);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{}.{:03} pid={} {message}", now.as_secs(), now.subsec_millis(), std::process::id());
    }
}
