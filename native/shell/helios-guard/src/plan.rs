//! The guard's decisions, free of Win32 so they can be tested: the takeover journal (what was changed, by whom, and how
//! far the takeover got), the bounded transition between phases, what counts as a verified takeover or restore, the
//! taskbar state to put back, where the Helios app bars go, and the command line.
//!
//! Work areas are never written directly. Explorer recomputes them from the registered app bars whenever anything
//! changes (it undoes a direct `SPI_SETWORKAREA` within a second), so the guard works with that machinery instead:
//! Explorer's taskbar is switched to auto-hide, which reserves nothing, and Helios registers app bars of its own for
//! the space its bar and dock need. Windows then keeps maximized windows clear of them by itself.
//!
//! Only the primary taskbar (`Shell_TrayWnd`) is hidden. It is the one the Helios bar and dock replace; a secondary
//! display has no Helios bar, so its taskbar stays reachable (auto-hidden, it slides in at the screen edge).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A rectangle as Windows reports it: left, top, right, bottom.
pub type Rect = [i32; 4];

/// A list whose first element is interpreted as the primary must never start
/// with a secondary bar. During Explorer startup we wait for the primary.
/// Canonicalize secondaries by identity, not enumeration Z-order, so showing a
/// taskbar cannot change the comparison between consecutive snapshots.
#[cfg(any(windows, test))]
pub fn ordered_taskbars<T: Copy + PartialEq, K: Ord>(
    primary: Option<T>,
    mut secondaries: Vec<T>,
    key: impl FnMut(&T) -> K,
) -> Vec<T> {
    let Some(primary) = primary else { return Vec::new() };
    secondaries.sort_unstable_by_key(key);
    let mut bars = vec![primary];
    for bar in secondaries {
        if !bars.contains(&bar) {
            bars.push(bar);
        }
    }
    bars
}

/// `ABS_AUTOHIDE` in the taskbar state (`ABM_GETSTATE` / `ABM_SETSTATE`).
pub const AUTOHIDE: u32 = 0x1;
/// `ABS_AUTOHIDE | ABS_ALWAYSONTOP`: anything else in a record is damage.
pub const STATE_MASK: u32 = 0x3;

/// The journal format. Version 1 (December 2026, before phases) had only `ownerPid` and `taskbarState`.
pub const RECORD_VERSION: u32 = 2;

/// Which Helios process asked for the takeover. The two never share it: a guard for one refuses to start while the
/// other's takeover is live, so Desktop and the hub's Helios mode never fight over Explorer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnerKind {
    /// The GPUI desktop (`helios-gpui-shell`), with its bar and dock reserved as app bars.
    Desktop,
    /// The WinUI hub in Helios mode (full screen, no reserve).
    Hub,
}

impl OwnerKind {
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "desktop" => Some(Self::Desktop),
            "hub" => Some(Self::Hub),
            _ => None,
        }
    }
}

/// How far a takeover got. Written to the journal at every step, so whoever finds the record knows what to undo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Nothing changed (no record on disk means the same).
    Inactive,
    /// The original state is recorded and Explorer is being changed, not yet verified.
    Preparing,
    /// Verified: the primary taskbar is hidden, auto-hide is on and the work area leaves the reserve free. A version 1
    /// record (no phase) was only ever written by a guard that went on to hide the taskbar, so it reads as this.
    #[default]
    Active,
    /// Putting Windows back. The record stays until the restore is verified.
    Restoring,
}

/// What moves a takeover from one phase to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// An owner asked for the takeover.
    Start,
    /// The checks in [`check_active`] passed.
    Verified,
    /// Something the takeover needs failed or timed out.
    Failed,
    /// The owner released it, ended, or the user asked for Windows back.
    Release,
    /// The checks in [`check_restored`] passed.
    Restored,
}

/// The bounded state machine. `None` is a transition that must not happen (the caller logs it and restores).
pub fn next(phase: Phase, event: Event) -> Option<Phase> {
    use Event as E;
    use Phase as P;
    match (phase, event) {
        (P::Inactive, E::Start) => Some(P::Preparing),
        (P::Preparing, E::Verified) | (P::Active, E::Verified) => Some(P::Active),
        (P::Preparing | P::Active, E::Failed | E::Release) => Some(P::Restoring),
        // Retried until the restore deadline; a release while restoring changes nothing.
        (P::Restoring, E::Failed | E::Release) => Some(P::Restoring),
        (P::Restoring, E::Restored) => Some(P::Inactive),
        // Already back: releasing again is harmless.
        (P::Inactive, E::Release | E::Restored) => Some(P::Inactive),
        _ => None,
    }
}

/// How long a takeover may stay in Preparing before it is abandoned and Windows is put back.
pub const PREPARE_DEADLINE_MS: u64 = 5_000;
/// How long a restore waits for Explorer to show the taskbar again before it gives up and leaves the record for the
/// next start (or for Helios Recovery).
pub const RESTORE_DEADLINE_MS: u64 = 5_000;
/// How long a restore waits for Explorer to exist at all (it may be restarting).
pub const EXPLORER_WAIT_MS: u64 = 30_000;
/// How long a takeover waits for Explorer's taskbar before refusing to start.
pub const START_EXPLORER_WAIT_MS: u64 = 5_000;
/// After a new Explorer taskbar appears, Explorer loads its saved settings for a while (about a second on a CI
/// runner): a taskbar state that changes in this window is Explorer's, and the guard applies its own again. A user
/// who changes auto-hide in these seconds is the one case the guard cannot tell apart.
pub const EXPLORER_SETTLE_MS: u64 = 10_000;
/// App bar registrations Windows may refuse before the takeover is abandoned.
pub const APPBAR_ATTEMPTS: u32 = 3;

/// What the guard changed, written before it changes anything and deleted only once a restore is verified. Whoever
/// finds a record whose owner and guard are both gone (the next guard, `helios-guard --recover`, the hub) restores it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    /// 1 for records written before phases; [`RECORD_VERSION`] since.
    #[serde(default = "version_one")]
    pub version: u32,
    pub owner_pid: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parking_owners: Vec<u32>,
    /// The owner's process creation time (FILETIME), so a reused process id is never taken for the owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_started: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_kind: Option<OwnerKind>,
    #[serde(default)]
    pub phase: Phase,
    /// Explorer's taskbar state before the guard switched it to auto-hide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taskbar_state: Option<u32>,
    /// The expected takeover state, even when Explorer already had auto-hide enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_state: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_pid: Option<u32>,
    /// The event that releases the guard, so `--recover` can ask a live guard to restore instead of racing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_event: Option<String>,
    /// Milliseconds since the Unix epoch of the last write.
    #[serde(default)]
    pub updated_ms: u64,
}

fn version_one() -> u32 {
    1
}

impl Record {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// A record, or `None` when the text is not one. Out-of-range taskbar states are dropped rather than trusted: a
    /// restore never writes a value Windows did not report.
    pub fn from_json(text: &str) -> Option<Self> {
        let mut record: Self = serde_json::from_str(text).ok()?;
        record.taskbar_state = record.taskbar_state.filter(|state| state & !STATE_MASK == 0);
        record.applied_state = record.applied_state.filter(|state| state & !STATE_MASK == 0);
        Some(record)
    }
}

/// What a record found on disk means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordStatus {
    /// Its owner (same process id and start time) or its guard still runs: leave it to them.
    Live,
    /// Nobody is looking after it any more: restore it.
    Stale,
}

/// `owner_alive` is true only when a process with the recorded id exists *and* its creation time matches (or the record
/// is too old to carry one); `guard_alive` when the recorded guard process still runs.
pub fn record_status(owner_alive: bool, guard_alive: bool) -> RecordStatus {
    if owner_alive || guard_alive { RecordStatus::Live } else { RecordStatus::Stale }
}

/// The process behind a recorded id is the recorded owner: the id exists and, when both are known, started at the
/// recorded time (process ids are reused).
pub fn same_process(recorded_started: Option<u64>, actual_started: Option<u64>) -> bool {
    match (recorded_started, actual_started) {
        (Some(recorded), Some(actual)) => recorded == actual,
        _ => true,
    }
}

/// Whether a new guard for `kind` may take over while `record` (from another owner) is on disk.
pub fn conflicts(record: &Record, kind: OwnerKind, status: RecordStatus) -> bool {
    status == RecordStatus::Live
        && record.owner_kind.is_some_and(|other| other != kind)
        && record.phase != Phase::Inactive
}

/// Keep an expected state even when no write is needed. A later change must still release the takeover.
pub fn takeover_state(original: u32) -> u32 {
    original | AUTOHIDE
}

/// What a restore should write, given the original state, the state the guard set (if any) and the state now. The
/// original goes back only while the taskbar still has the guard's state: if the user changed it since (in Settings,
/// while Helios was running), that newer choice is kept.
pub fn restore_state(original: Option<u32>, applied: Option<u32>, current: u32) -> Option<u32> {
    let original = original?;
    let ours = applied.unwrap_or_else(|| takeover_state(original));
    (current == ours && current != original).then_some(original)
}

/// Older Helios PixelPerch builds stored the original auto-hide bit in a separate marker.
/// Preserve all other taskbar flags and leave a newer user choice alone. A marker that says nothing usable gives no
/// record: the original auto-hide state is unknown, so the caller must keep the marker instead of treating it as done.
pub fn legacy_pixelperch_record(marker: &str, current: u32) -> Option<Record> {
    let taskbar_state = match marker.trim() {
        "autohide_was=0" => current & !AUTOHIDE,
        "autohide_was=1" => current | AUTOHIDE,
        _ => return None,
    };
    Some(Record {
        phase: Phase::Restoring,
        taskbar_state: Some(taskbar_state),
        applied_state: Some(taskbar_state | AUTOHIDE),
        ..Record::default()
    })
}

/// The user changed the taskbar's state while the takeover was live (the guard never fights that: it releases).
/// A new Explorer (its taskbar is another window than the one the state was applied to) starts from its own saved
/// settings, which need not be the state the guard set: that is Explorer's reset, not a user choice, and the guard
/// applies its state again.
pub fn user_changed_state(applied: Option<u32>, current: u32, explorer_restarted: bool) -> bool {
    !explorer_restarted && applied.is_some_and(|applied| applied != current)
}

/// What the guard sees of Windows when it checks a takeover or a restore.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observed {
    /// `Shell_TrayWnd` exists (Explorer runs as the shell).
    pub explorer: bool,
    pub primary_taskbar_visible: bool,
    pub taskbar_state: u32,
    /// The primary monitor and its work area, physical pixels.
    pub monitor: Option<Rect>,
    pub work_area: Option<Rect>,
    /// App bars Helios has registered, out of the ones the reserve needs.
    pub bars_registered: usize,
    pub bars_wanted: usize,
}

/// Why a check failed, for the log and the owner's notice.
pub type Unmet = &'static str;

/// A takeover is real once the primary taskbar is hidden, auto-hide is on (so it reserves nothing), every app bar is
/// registered, and the primary work area leaves the reserve free (other app bars may take more, never less).
pub fn check_active(observed: &Observed, reserve: Reserve) -> Result<(), Unmet> {
    if !observed.explorer {
        return Err("Explorer's taskbar is missing");
    }
    if observed.primary_taskbar_visible {
        return Err("the taskbar is still visible");
    }
    if observed.taskbar_state & AUTOHIDE == 0 {
        return Err("the taskbar does not auto-hide");
    }
    if observed.bars_registered < observed.bars_wanted {
        return Err("an app bar is not registered");
    }
    let (Some(monitor), Some(work)) = (observed.monitor, observed.work_area) else {
        return Err("the primary monitor cannot be read");
    };
    if work[0] < monitor[0] || work[1] < monitor[1] || work[2] > monitor[2] || work[3] > monitor[3] {
        return Err("the work area is outside the monitor");
    }
    if work[2] <= work[0] || work[3] <= work[1] {
        return Err("the work area is empty");
    }
    if work[0] < monitor[0] + reserve.left.max(0)
        || work[2] > monitor[2] - reserve.right.max(0)
        || work[1] < monitor[1] + reserve.top.max(0)
        || work[3] > monitor[3] - reserve.bottom.max(0)
    {
        return Err("the work area overlaps the Helios bar or dock");
    }
    Ok(())
}

/// A restore is real once Explorer shows the primary taskbar again and its state is the one the restore wrote (when
/// it wrote one).
pub fn check_restored(observed: &Observed, wrote: Option<u32>) -> Result<(), Unmet> {
    if !observed.explorer {
        return Err("Explorer's taskbar is missing");
    }
    if !observed.primary_taskbar_visible {
        return Err("the taskbar is still hidden");
    }
    if wrote.is_some_and(|state| state != observed.taskbar_state) {
        return Err("the taskbar state did not change back");
    }
    Ok(())
}

/// Physical pixels kept free of maximized windows along the edges of the primary monitor, for the Helios bar
/// and dock. Zero when Helios's desktop does not draw them (the hub covers the screen itself).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reserve {
    pub top: i32,
    pub bottom: i32,
    pub left: i32,
    pub right: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

/// The app bars Helios registers on a monitor: one per non-empty edge of the reserve. A reserve that would leave less
/// than half the monitor is ignored as a mistake.
pub fn app_bars(monitor: Rect, reserve: Reserve) -> Vec<(Edge, Rect)> {
    let height = monitor[3] - monitor[1];
    let (top, bottom) = (reserve.top.max(0), reserve.bottom.max(0));
    let (left, right) = (reserve.left.max(0), reserve.right.max(0));
    if top.saturating_add(bottom) > height / 2 || left.saturating_add(right) > (monitor[2] - monitor[0]) / 2 {
        return Vec::new();
    }
    let mut bars = Vec::new();
    if top > 0 {
        bars.push((Edge::Top, [monitor[0], monitor[1], monitor[2], monitor[1] + top]));
    }
    if bottom > 0 {
        bars.push((Edge::Bottom, [monitor[0], monitor[3] - bottom, monitor[2], monitor[3]]));
    }
    if left > 0 {
        bars.push((Edge::Left, [monitor[0], monitor[1], monitor[0] + left, monitor[3]]));
    }
    if right > 0 {
        bars.push((Edge::Right, [monitor[2] - right, monitor[1], monitor[2], monitor[3]]));
    }
    bars
}

/// After Windows answered `ABM_QUERYPOS` (it may move the bar off other app bars), keep the bar's thickness from the
/// edge Windows settled on.
pub fn settle(edge: Edge, proposed: Rect, thickness: i32) -> Rect {
    match edge {
        Edge::Left => [proposed[0], proposed[1], proposed[0] + thickness, proposed[3]],
        Edge::Right => [proposed[2] - thickness, proposed[1], proposed[2], proposed[3]],
        Edge::Top => [proposed[0], proposed[1], proposed[2], proposed[1] + thickness],
        Edge::Bottom => [proposed[0], proposed[3] - thickness, proposed[2], proposed[3]],
    }
}

/// How the guard ended, as its exit code. Owners act on it (see `takeover.rs` and `ExplorerTaskbar.cs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum Exit {
    /// Restored (released, owner ended, session ending) and verified.
    Restored = 0,
    BadArguments = 2,
    /// Another guard of the same owner kind held the session for the whole wait.
    Busy = 3,
    OwnerGone = 4,
    SetupFailed = 5,
    /// The other owner kind's takeover is live: Desktop and Helios mode never share the taskbar.
    OtherOwner = 6,
    /// No Explorer taskbar to take over (Explorer is not the shell, or is restarting): nothing was changed.
    NoExplorer = 7,
    /// The takeover could not be verified in time; Windows was put back.
    NotVerified = 8,
    /// The user changed the taskbar setting while Helios had it; released, keeping the user's choice.
    UserChanged = 9,
    /// Windows could not be fully put back (Explorer missing); the record is kept for the next start or for recovery.
    RestoreIncomplete = 10,
    /// Helios Recovery (or the keyboard exit) asked for Windows back: owners turn the takeover off.
    Recovered = 12,
}

impl Exit {
    pub fn code(self) -> i32 {
        self as i32
    }
}

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Guard(Args),
    CheckParking,
    WatchWindows {
        owner: u32,
        ack: String,
    },
    /// `--recover`: put Windows back from the record (or show the taskbar when there is none), turn the takeover off for
    /// every owner, and say so. `only_stale` leaves a live takeover alone (an owner checking at start).
    Recover {
        record: Option<PathBuf>,
        quiet: bool,
        only_stale: bool,
        /// Restore without turning the takeover off (an owner cleaning up after its own dead guard).
        no_marker: bool,
        /// `--kind` with `--recover`: only a record this kind of owner wrote. An owner cleaning up after its own guard
        /// never releases the other owner's live takeover.
        only_kind: Option<OwnerKind>,
        /// `--guard <pid>`: only the record that guard wrote. An owner cleaning up after a guard that died never
        /// releases a newer one that has taken over since.
        only_guard: Option<u32>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub owner: u32,
    pub record: PathBuf,
    pub reserve: Reserve,
    pub kind: OwnerKind,
    /// The event that ends the takeover: `--release <name>`, or [`release_event_name`] for the owner.
    pub release: String,
    /// Signaled once the takeover is verified (Active).
    pub ack: Option<String>,
    /// Signaled to show the primary taskbar for a moment (tray icons, the clock flyout) without ending the takeover.
    pub peek: Option<String>,
}

const USAGE: &str = "usage: helios-guard --owner <pid> --record <file> [--kind desktop|hub] [--reserve <top>,<bottom>[,<left>,<right>]] \
                     [--release <event>] [--ack <event>] [--peek <event>]\n       helios-guard [--recover [--record \
                     <file>] [--quiet] [--only-stale] [--no-marker] [--kind desktop|hub] [--guard <pid>]]";

const EVENT_PREFIX: &str = "Local\\HeliosTaskbarGuard.";

fn event_arg(name: Option<String>, kind: &str) -> Result<String, String> {
    let prefix = format!("{EVENT_PREFIX}{kind}.");
    match name {
        // Only this session's namespace: a guard obeys events its owner made, not global ones.
        Some(name) if name.starts_with(&prefix) && name.len() > prefix.len() => Ok(name),
        other => Err(format!("--{} wants a {prefix}* name, not {other:?}", kind.to_lowercase())),
    }
}

/// Parses the command line. No arguments at all is `--recover`: that is what the Helios Recovery entry in Start and
/// the `helios-recover` alias run.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let args: Vec<String> = args.into_iter().collect();
    if args == ["--check-parking"] {
        return Ok(Command::CheckParking);
    }
    if let [flag, owner, key, ack] = args.as_slice()
        && flag == "--watch-windows"
        && key == "--ack"
    {
        let owner = owner.parse::<u32>().ok().filter(|pid| *pid != 0).ok_or(USAGE)?;
        return Ok(Command::WatchWindows { owner, ack: event_arg(Some(ack.clone()), "Ack")? });
    }
    if args.is_empty() {
        return Ok(Command::Recover {
            record: None,
            quiet: false,
            only_stale: false,
            no_marker: false,
            only_kind: None,
            only_guard: None,
        });
    }
    let mut owner = None;
    let mut record = None;
    let mut reserve = Reserve::default();
    let mut release = None;
    let mut ack = None;
    let mut peek = None;
    let mut kind = OwnerKind::Hub;
    let mut kind_given = None;
    let mut only_guard = None;
    let (mut recover, mut quiet, mut only_stale, mut no_marker) = (false, false, false, false);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--owner" => owner = args.next().and_then(|v| v.parse::<u32>().ok()).filter(|&pid| pid != 0),
            // A missing value must not swallow the next option: `--record --only-stale` would recover a file named
            // "--only-stale" and, finding none, show taskbars a live guard is replacing.
            "--record" => match args.next() {
                Some(value) if !value.starts_with("--") => record = Some(PathBuf::from(value)),
                _ => return Err("--record wants a path".into()),
            },
            "--reserve" => {
                let value = args.next().unwrap_or_default();
                let parts = value
                    .split(',')
                    .map(|p| p.trim().parse::<i32>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| "Invalid reserve")?;
                reserve = match parts[..] {
                    [top, bottom] => Reserve { top, bottom, ..Default::default() },
                    [top, bottom, left, right] => Reserve { top, bottom, left, right },
                    _ => return Err(format!("--reserve wants top,bottom[,left,right], got {value}")),
                };
            }
            "--kind" => {
                let value = args.next().unwrap_or_default();
                kind = OwnerKind::parse(&value).ok_or_else(|| format!("--kind wants desktop or hub, not {value}"))?;
                kind_given = Some(kind);
            }
            "--guard" => match args.next().and_then(|v| v.parse::<u32>().ok()).filter(|&pid| pid != 0) {
                Some(pid) => only_guard = Some(pid),
                None => return Err("--guard wants a process id".into()),
            },
            "--release" => release = Some(event_arg(args.next(), "Release")?),
            "--ack" => ack = Some(event_arg(args.next(), "Ack")?),
            "--peek" => peek = Some(event_arg(args.next(), "Peek")?),
            "--recover" => recover = true,
            "--quiet" => quiet = true,
            "--only-stale" => only_stale = true,
            "--no-marker" => no_marker = true,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if recover {
        return Ok(Command::Recover { record, quiet, only_stale, no_marker, only_kind: kind_given, only_guard });
    }
    match (owner, record) {
        (Some(owner), Some(record)) => Ok(Command::Guard(Args {
            owner,
            record,
            reserve,
            kind,
            release: release.unwrap_or_else(|| release_event_name(owner)),
            ack,
            peek,
        })),
        _ => Err(USAGE.into()),
    }
}

/// The event the owner signals to end the takeover. Named per owner, so a guard never obeys another process.
pub fn release_event_name(owner: u32) -> String {
    format!("{EVENT_PREFIX}Release.{owner}")
}

/// One guard per session.
pub const MUTEX_NAME: &str = "Local\\HeliosTaskbarGuard";

/// Left by `--recover` beside the record: owners that find it turn their takeover off until the user turns it on again.
pub const RECOVERED_FILE_NAME: &str = "taskbar-recovered.json";

#[cfg(test)]
mod tests {
    #[test]
    fn secondary_only_during_explorer_restart_is_not_a_primary_taskbar() {
        assert!(super::ordered_taskbars(None, vec![2u32, 3], |bar| *bar).is_empty());
        assert_eq!(super::ordered_taskbars(Some(1), vec![2, 1, 3], |bar| *bar), vec![1, 2, 3]);
    }

    #[test]
    fn secondary_z_order_changes_do_not_change_primary_first_taskbar_identity() {
        let first = super::ordered_taskbars(Some(9), vec![3, 1, 9, 3], |bar| *bar);
        let second = super::ordered_taskbars(Some(9), vec![1, 3], |bar| *bar);
        assert_eq!(first, second);
        assert_eq!(first, vec![9, 1, 3]);
        assert_ne!(first, super::ordered_taskbars(Some(9), vec![1, 4], |bar| *bar));
        assert_ne!(first, super::ordered_taskbars(Some(8), vec![1, 3], |bar| *bar));
    }

    use super::*;

    #[test]
    fn legacy_pixelperch_marker_only_restores_an_auto_hide_bit_it_changed() {
        for (marker, current, expected) in
            [("autohide_was=0\n", 3, Some(2)), ("autohide_was=1\r\n", 3, None), ("autohide_was=1", 2, None)]
        {
            let record = legacy_pixelperch_record(marker, current).expect("a recognised marker");
            assert_eq!(record.phase, Phase::Restoring);
            assert_eq!(restore_state(record.taskbar_state, record.applied_state, current), expected);
        }
    }

    #[test]
    fn an_unrecognised_legacy_marker_gives_no_record_to_finish() {
        for marker in ["invalid", "", "autohide_was=2", "autohide_was=0 extra"] {
            assert!(legacy_pixelperch_record(marker, 3).is_none(), "{marker:?}");
        }
    }

    const PRIMARY: Rect = [0, 0, 2560, 1600];

    #[test]
    fn auto_hide_is_added_and_the_rest_of_the_state_kept() {
        assert_eq!(takeover_state(0), AUTOHIDE);
        assert_eq!(takeover_state(0x2), 0x2 | AUTOHIDE, "always-on-top survives");
    }

    #[test]
    fn disabling_preexisting_auto_hide_releases_without_restoring_over_the_user() {
        let original = AUTOHIDE | 0x2;
        let expected = Some(takeover_state(original));
        assert_eq!(expected, Some(original));
        assert!(user_changed_state(expected, 0x2, false));
        assert!(!user_changed_state(expected, 0x2, true));
        assert_eq!(restore_state(Some(original), expected, 0x2), None);
        assert_eq!(restore_state(Some(original), expected, original), None);
    }

    #[test]
    fn the_transitions_are_bounded() {
        use Event as E;
        use Phase as P;
        assert_eq!(next(P::Inactive, E::Start), Some(P::Preparing));
        assert_eq!(next(P::Preparing, E::Verified), Some(P::Active));
        assert_eq!(next(P::Preparing, E::Failed), Some(P::Restoring), "a failed handoff returns to Windows");
        assert_eq!(next(P::Preparing, E::Release), Some(P::Restoring));
        assert_eq!(next(P::Active, E::Release), Some(P::Restoring));
        assert_eq!(next(P::Active, E::Failed), Some(P::Restoring));
        assert_eq!(next(P::Active, E::Verified), Some(P::Active), "re-checked after a display change");
        assert_eq!(next(P::Restoring, E::Restored), Some(P::Inactive));
        assert_eq!(next(P::Restoring, E::Failed), Some(P::Restoring));
        assert_eq!(next(P::Inactive, E::Release), Some(P::Inactive));
        // Never announce success without going through Preparing, and never skip the restore.
        assert_eq!(next(P::Inactive, E::Verified), None);
        assert_eq!(next(P::Active, E::Start), None, "one takeover owner at a time");
        assert_eq!(next(P::Active, E::Restored), None);
        assert_eq!(next(P::Restoring, E::Verified), None, "a restore is never undone by a late check");
        assert_eq!(next(P::Restoring, E::Start), None);
        // Every phase reaches Inactive through Restoring.
        for phase in [P::Inactive, P::Preparing, P::Active, P::Restoring] {
            let mut current = phase;
            for _ in 0..3 {
                current = next(current, E::Release).unwrap_or(current);
                current = next(current, E::Restored).unwrap_or(current);
            }
            assert_eq!(current, P::Inactive, "{phase:?} returns to Windows");
        }
    }

    #[test]
    fn the_original_goes_back_unless_the_user_chose_something_newer() {
        // Normal: the guard set auto-hide and it is still on.
        assert_eq!(restore_state(Some(0), Some(AUTOHIDE), AUTOHIDE), Some(0));
        assert_eq!(restore_state(Some(0x2), Some(0x3), 0x3), Some(0x2));
        // The user turned auto-hide off in Settings meanwhile: their choice stays.
        assert_eq!(restore_state(Some(0), Some(AUTOHIDE), 0), None);
        // Auto-hide was on before Helios: the guard changed nothing, so it restores nothing.
        assert_eq!(restore_state(Some(AUTOHIDE), None, AUTOHIDE), None);
        // A guard killed between writing the original and recording what it set: still recognised as the guard's.
        assert_eq!(restore_state(Some(0), None, AUTOHIDE), Some(0));
        // No record of the original: never guess.
        assert_eq!(restore_state(None, Some(AUTOHIDE), AUTOHIDE), None);
        assert!(user_changed_state(Some(AUTOHIDE), 0, false));
        assert!(!user_changed_state(Some(AUTOHIDE), AUTOHIDE, false));
        assert!(!user_changed_state(None, 0, false));
        // A restarted Explorer that came back without auto-hide is not the user turning it off.
        assert!(!user_changed_state(Some(AUTOHIDE), 0, true));
    }

    #[test]
    fn a_takeover_is_verified_against_what_windows_reports() {
        let reserve = Reserve { top: 84, bottom: 114, ..Default::default() };
        let good = Observed {
            explorer: true,
            primary_taskbar_visible: false,
            taskbar_state: AUTOHIDE,
            monitor: Some(PRIMARY),
            work_area: Some([0, 84, 2560, 1486]),
            bars_registered: 2,
            bars_wanted: 2,
        };
        assert_eq!(check_active(&good, reserve), Ok(()));
        // Another app bar took more room: still fine.
        assert_eq!(check_active(&Observed { work_area: Some([0, 124, 2560, 1486]), ..good }, reserve), Ok(()));
        let fails = |observed: Observed| check_active(&observed, reserve).unwrap_err();
        assert_eq!(fails(Observed { explorer: false, ..good }), "Explorer's taskbar is missing");
        assert_eq!(fails(Observed { primary_taskbar_visible: true, ..good }), "the taskbar is still visible");
        assert_eq!(fails(Observed { taskbar_state: 0, ..good }), "the taskbar does not auto-hide");
        assert_eq!(fails(Observed { bars_registered: 1, ..good }), "an app bar is not registered");
        assert_eq!(
            fails(Observed { work_area: Some([0, 0, 2560, 1600]), ..good }),
            "the work area overlaps the Helios bar or dock"
        );
        assert_eq!(fails(Observed { work_area: None, ..good }), "the primary monitor cannot be read");
        assert_eq!(fails(Observed { work_area: Some([0, 84, 2560, 84]), ..good }), "the work area is empty");
        // The hub reserves nothing: a full-monitor work area is the goal.
        let hub = Observed { work_area: Some(PRIMARY), bars_wanted: 0, bars_registered: 0, ..good };
        assert_eq!(check_active(&hub, Reserve::default()), Ok(()));
    }

    #[test]
    fn a_restore_is_verified_too() {
        let back = Observed { explorer: true, primary_taskbar_visible: true, taskbar_state: 0, ..Default::default() };
        assert_eq!(check_restored(&back, Some(0)), Ok(()));
        assert_eq!(check_restored(&back, None), Ok(()), "a user's newer state is left as found");
        assert!(check_restored(&Observed { primary_taskbar_visible: false, ..back }, Some(0)).is_err());
        assert!(check_restored(&Observed { taskbar_state: AUTOHIDE, ..back }, Some(0)).is_err());
        assert!(check_restored(&Observed { explorer: false, ..back }, None).is_err());
    }

    #[test]
    fn records_are_judged_by_who_still_runs() {
        assert_eq!(record_status(false, false), RecordStatus::Stale);
        assert_eq!(record_status(true, false), RecordStatus::Live);
        assert_eq!(record_status(false, true), RecordStatus::Live, "a guard whose owner died is still restoring");
        assert!(same_process(Some(5), Some(5)));
        assert!(!same_process(Some(5), Some(6)), "a reused process id is not the owner");
        assert!(same_process(None, Some(6)), "a version 1 record has no start time to compare");
        let desktop = Record { owner_kind: Some(OwnerKind::Desktop), phase: Phase::Active, ..Default::default() };
        assert!(conflicts(&desktop, OwnerKind::Hub, RecordStatus::Live), "the hub never takes Desktop's taskbar");
        assert!(!conflicts(&desktop, OwnerKind::Desktop, RecordStatus::Live), "the same owner restarting its guard");
        assert!(!conflicts(&desktop, OwnerKind::Hub, RecordStatus::Stale), "an abandoned record is recovered instead");
        let legacy = Record { owner_kind: None, ..Default::default() };
        assert!(!conflicts(&legacy, OwnerKind::Hub, RecordStatus::Live));
    }

    #[test]
    fn the_bar_and_dock_become_app_bars_on_their_edges() {
        let bars = app_bars(PRIMARY, Reserve { top: 84, bottom: 114, ..Default::default() });
        assert_eq!(bars, vec![(Edge::Top, [0, 0, 2560, 84]), (Edge::Bottom, [0, 1486, 2560, 1600])]);
        assert_eq!(app_bars(PRIMARY, Reserve { top: 84, bottom: 0, ..Default::default() }).len(), 1);
        assert!(app_bars(PRIMARY, Reserve::default()).is_empty(), "the hub's takeover reserves nothing");
        assert!(
            app_bars(PRIMARY, Reserve { top: 900, bottom: 0, ..Default::default() }).is_empty(),
            "an absurd reserve is ignored"
        );
    }

    #[test]
    fn a_settled_bar_keeps_its_thickness() {
        // Windows moved the proposed top bar down below another app bar 40 px tall.
        assert_eq!(settle(Edge::Top, [0, 40, 2560, 124], 84), [0, 40, 2560, 124]);
        assert_eq!(settle(Edge::Top, [0, 40, 2560, 84], 84), [0, 40, 2560, 124]);
        assert_eq!(settle(Edge::Bottom, [0, 1486, 2560, 1560], 114), [0, 1446, 2560, 1560]);
    }

    #[test]
    fn the_record_has_the_shape_the_hub_reads() {
        let record = Record {
            version: RECORD_VERSION,
            owner_pid: 42,
            parking_owners: Vec::new(),
            owner_started: Some(133_000_000_000_000_000),
            owner_kind: Some(OwnerKind::Desktop),
            phase: Phase::Preparing,
            taskbar_state: Some(0x2),
            applied_state: Some(0x3),
            guard_pid: Some(43),
            release_event: Some("Local\\HeliosTaskbarGuard.Release.42.0".into()),
            updated_ms: 1,
        };
        let json = record.to_json();
        assert!(json.contains(r#""ownerPid":42"#) && json.contains(r#""taskbarState":2"#), "{json}");
        assert!(json.contains(r#""phase":"preparing""#) && json.contains(r#""ownerKind":"desktop""#), "{json}");
        assert_eq!(Record::from_json(&json), Some(record));
        assert_eq!(Record::from_json("{\"ownerPid\":"), None);
    }

    #[test]
    fn version_one_records_and_damage_are_read_safely() {
        let legacy = Record::from_json(r#"{"ownerPid":7,"taskbarState":2}"#).unwrap();
        assert_eq!(legacy.version, 1);
        assert_eq!(legacy.phase, Phase::Active, "a version 1 record means the taskbar was hidden");
        assert_eq!(legacy.taskbar_state, Some(2));
        assert_eq!(legacy.owner_kind, None);
        // A state Windows never reports is not written back.
        let damaged = Record::from_json(r#"{"ownerPid":7,"taskbarState":4096,"appliedState":7}"#).unwrap();
        assert_eq!((damaged.taskbar_state, damaged.applied_state), (None, None));
        assert_eq!(Record::from_json(r#"{"ownerPid":"x"}"#), None);
        assert_eq!(Record::from_json(r#"{"ownerPid":1,"phase":"exploded"}"#), None);
        assert_eq!(Record::from_json(""), None);
    }

    #[test]
    fn arguments() {
        let args = |list: &[&str]| parse_args(list.iter().map(|s| s.to_string()));
        let watch = ["--watch-windows", "12", "--ack", r"Local\HeliosTaskbarGuard.Ack.12.1"];
        assert!(matches!(args(&watch), Ok(Command::WatchWindows { owner: 12, .. })));
        assert!(args(&["--watch-windows", "0", "--ack", watch[3]]).is_err());
        assert!(args(&["--watch-windows", "12", "--ack", "unrelated"]).is_err());
        let guard = |list: &[&str]| match args(list) {
            Ok(Command::Guard(args)) => args,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            guard(&["--owner", "12", "--record", "C:\\d\\taskbar-guard.json"]),
            Args {
                owner: 12,
                record: PathBuf::from("C:\\d\\taskbar-guard.json"),
                reserve: Reserve::default(),
                kind: OwnerKind::Hub,
                release: "Local\\HeliosTaskbarGuard.Release.12".into(),
                ack: None,
                peek: None,
            }
        );
        let named = guard(&[
            "--owner",
            "1",
            "--record",
            "r",
            "--kind",
            "desktop",
            "--release",
            "Local\\HeliosTaskbarGuard.Release.1.3",
            "--ack",
            "Local\\HeliosTaskbarGuard.Ack.1.3",
            "--peek",
            "Local\\HeliosTaskbarGuard.Peek.1.3",
        ]);
        assert_eq!(named.release, "Local\\HeliosTaskbarGuard.Release.1.3");
        assert_eq!(named.ack.as_deref(), Some("Local\\HeliosTaskbarGuard.Ack.1.3"));
        assert_eq!(named.peek.as_deref(), Some("Local\\HeliosTaskbarGuard.Peek.1.3"));
        assert_eq!(named.kind, OwnerKind::Desktop);
        assert!(args(&["--owner", "1", "--record", "r", "--release", "Global\\Other"]).is_err());
        assert!(args(&["--owner", "1", "--record", "r", "--ack", "Local\\HeliosTaskbarGuard.Release.1"]).is_err());
        assert!(args(&["--owner", "1", "--record", "r", "--ack", "Local\\HeliosTaskbarGuard.Ack."]).is_err());
        assert!(args(&["--owner", "1", "--record", "r", "--kind", "xbox"]).is_err());
        let reserved = guard(&["--owner", "1", "--record", "r", "--reserve", "56,92"]);
        let sides = guard(&["--owner", "1", "--record", "r", "--reserve", "0,0,70,56"]).reserve;
        assert_eq!(
            app_bars(PRIMARY, sides),
            vec![(Edge::Left, [0, 0, 70, 1600]), (Edge::Right, [2504, 0, 2560, 1600])]
        );
        assert_eq!(settle(Edge::Left, [4, 0, 70, 1600], 70), [4, 0, 74, 1600]);
        assert_eq!(settle(Edge::Right, [2504, 0, 2556, 1600], 56), [2500, 0, 2556, 1600]);
        assert_eq!(reserved.reserve, Reserve { top: 56, bottom: 92, ..Default::default() });
        assert!(args(&["--owner", "1", "--record", "r", "--reserve", "56"]).is_err());
        assert!(args(&["--owner", "0", "--record", "x"]).is_err());
        assert!(args(&["--owner", "12"]).is_err());
        assert!(args(&["--verbose"]).is_err());
        assert_eq!(release_event_name(12), "Local\\HeliosTaskbarGuard.Release.12");
        // Recovery: Start's Helios Recovery entry and the helios-recover alias run the guard with no arguments.
        assert_eq!(
            args(&[]),
            Ok(Command::Recover {
                record: None,
                quiet: false,
                only_stale: false,
                no_marker: false,
                only_kind: None,
                only_guard: None
            })
        );
        assert_eq!(
            args(&["--recover", "--kind", "hub", "--no-marker"]),
            Ok(Command::Recover {
                record: None,
                quiet: false,
                only_stale: false,
                no_marker: true,
                only_kind: Some(OwnerKind::Hub),
                only_guard: None
            })
        );
        assert_eq!(
            args(&["--recover", "--record", "r", "--quiet", "--only-stale", "--no-marker"]),
            Ok(Command::Recover {
                record: Some(PathBuf::from("r")),
                quiet: true,
                only_stale: true,
                no_marker: true,
                only_kind: None,
                only_guard: None
            })
        );
        assert_eq!(
            args(&["--recover", "--kind", "desktop", "--guard", "4242", "--no-marker"]),
            Ok(Command::Recover {
                record: None,
                quiet: false,
                only_stale: false,
                no_marker: true,
                only_kind: Some(OwnerKind::Desktop),
                only_guard: Some(4242)
            })
        );
        assert!(args(&["--recover", "--guard"]).is_err());
        assert!(args(&["--recover", "--guard", "0"]).is_err());
        assert!(args(&["--recover", "--record", "--only-stale"]).is_err());
        assert!(args(&["--recover", "--record"]).is_err());
    }
}
