//! The guard's decisions, free of Win32 so they can be tested: the taskbar state to put back, where the Helios app bars
//! go, the record a killed guard leaves for the next Helios start, and the command line.
//!
//! Work areas are never written directly. Explorer recomputes them from the registered app bars whenever anything
//! changes (it undoes a direct `SPI_SETWORKAREA` within a second), so the guard works with that machinery instead:
//! Explorer's taskbar is switched to auto-hide, which reserves nothing, and Helios registers app bars of its own for
//! the space its bar and dock need. Windows then keeps maximized windows clear of them by itself.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A rectangle as Windows reports it: left, top, right, bottom.
pub type Rect = [i32; 4];

/// `ABS_AUTOHIDE` in the taskbar state (`ABM_GETSTATE` / `ABM_SETSTATE`).
pub const AUTOHIDE: u32 = 0x1;

/// What the guard changed, written before it changes anything and deleted once it has put everything back. The hub
/// reads it at its next start if the guard itself did not get to finish (`ExplorerTaskbar.RecoverAbandoned`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub owner_pid: u32,
    /// Explorer's taskbar state before the guard switched it to auto-hide.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taskbar_state: Option<u32>,
}

impl Record {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// The state to set while Helios replaces the taskbar: the user's own state with auto-hide added, or nothing to do.
pub fn takeover_state(original: u32) -> Option<u32> {
    (original & AUTOHIDE == 0).then_some(original | AUTOHIDE)
}

/// Physical pixels kept free of maximized windows at the top and bottom of the primary monitor, for the Helios bar
/// and dock. Zero when Helios's desktop does not draw them (the hub covers the screen itself).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reserve {
    pub top: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Top,
    Bottom,
}

/// The app bars Helios registers on a monitor: one per non-empty edge of the reserve. A reserve that would leave less
/// than half the monitor is ignored as a mistake.
pub fn app_bars(monitor: Rect, reserve: Reserve) -> Vec<(Edge, Rect)> {
    let height = monitor[3] - monitor[1];
    let (top, bottom) = (reserve.top.max(0), reserve.bottom.max(0));
    if top + bottom > height / 2 {
        return Vec::new();
    }
    let mut bars = Vec::new();
    if top > 0 {
        bars.push((Edge::Top, [monitor[0], monitor[1], monitor[2], monitor[1] + top]));
    }
    if bottom > 0 {
        bars.push((Edge::Bottom, [monitor[0], monitor[3] - bottom, monitor[2], monitor[3]]));
    }
    bars
}

/// After Windows answered `ABM_QUERYPOS` (it may move the bar off other app bars), keep the bar's thickness from the
/// edge Windows settled on.
pub fn settle(edge: Edge, proposed: Rect, thickness: i32) -> Rect {
    match edge {
        Edge::Top => [proposed[0], proposed[1], proposed[2], proposed[1] + thickness],
        Edge::Bottom => [proposed[0], proposed[3] - thickness, proposed[2], proposed[3]],
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub owner: u32,
    pub record: PathBuf,
    pub reserve: Reserve,
    /// The event that ends the takeover: `--release <name>`, or [`release_event_name`] for the owner.
    pub release: String,
}

const USAGE: &str = "usage: helios-guard --owner <pid> --record <file> [--reserve <top>,<bottom>] [--release <event>]";

/// `helios-guard --owner <pid> --record <file> [--reserve <top>,<bottom>] [--release <event>]`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut owner = None;
    let mut record = None;
    let mut reserve = Reserve::default();
    let mut release = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--owner" => owner = args.next().and_then(|v| v.parse::<u32>().ok()).filter(|&pid| pid != 0),
            "--record" => record = args.next().map(PathBuf::from),
            "--reserve" => {
                let value = args.next().unwrap_or_default();
                let parts: Vec<i32> = value.split(',').filter_map(|p| p.trim().parse().ok()).collect();
                let [top, bottom] = parts[..] else { return Err(format!("--reserve wants top,bottom, not {value}")) };
                reserve = Reserve { top, bottom };
            }
            // Only this session's namespace: a guard obeys events its owner made, not global ones.
            "--release" => match args.next() {
                Some(name) if name.starts_with("Local\\HeliosTaskbarGuard.Release.") => release = Some(name),
                other => {
                    return Err(format!("--release wants a Local\\HeliosTaskbarGuard.Release.* name, not {other:?}"));
                }
            },
            other => return Err(format!("unknown argument {other}")),
        }
    }
    match (owner, record) {
        (Some(owner), Some(record)) => {
            Ok(Args { owner, record, reserve, release: release.unwrap_or_else(|| release_event_name(owner)) })
        }
        _ => Err(USAGE.into()),
    }
}

/// The event the owner signals to end the takeover. Named per owner, so a guard never obeys another process.
pub fn release_event_name(owner: u32) -> String {
    format!("Local\\HeliosTaskbarGuard.Release.{owner}")
}

/// One guard per session.
pub const MUTEX_NAME: &str = "Local\\HeliosTaskbarGuard";

#[cfg(test)]
mod tests {
    use super::*;

    const PRIMARY: Rect = [0, 0, 2560, 1600];

    #[test]
    fn auto_hide_is_added_and_the_rest_of_the_state_kept() {
        assert_eq!(takeover_state(0), Some(AUTOHIDE));
        assert_eq!(takeover_state(0x2), Some(0x2 | AUTOHIDE), "always-on-top survives");
        assert_eq!(takeover_state(AUTOHIDE), None, "already auto-hiding: nothing to change or restore");
    }

    #[test]
    fn the_bar_and_dock_become_app_bars_on_their_edges() {
        let bars = app_bars(PRIMARY, Reserve { top: 84, bottom: 114 });
        assert_eq!(bars, vec![(Edge::Top, [0, 0, 2560, 84]), (Edge::Bottom, [0, 1486, 2560, 1600])]);
        assert_eq!(app_bars(PRIMARY, Reserve { top: 84, bottom: 0 }).len(), 1);
        assert!(app_bars(PRIMARY, Reserve::default()).is_empty(), "the hub's takeover reserves nothing");
        assert!(app_bars(PRIMARY, Reserve { top: 900, bottom: 0 }).is_empty(), "an absurd reserve is ignored");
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
        let record = Record { owner_pid: 42, taskbar_state: Some(0x2) };
        assert_eq!(record.to_json(), r#"{"ownerPid":42,"taskbarState":2}"#);
        assert_eq!(Record::from_json(&record.to_json()), Some(record));
        assert_eq!(Record { owner_pid: 1, taskbar_state: None }.to_json(), r#"{"ownerPid":1}"#);
        assert_eq!(Record::from_json("{\"ownerPid\":"), None);
    }

    #[test]
    fn arguments() {
        let args = |list: &[&str]| parse_args(list.iter().map(|s| s.to_string()));
        assert_eq!(
            args(&["--owner", "12", "--record", "C:\\d\\taskbar-guard.json"]),
            Ok(Args {
                owner: 12,
                record: PathBuf::from("C:\\d\\taskbar-guard.json"),
                reserve: Reserve::default(),
                release: "Local\\HeliosTaskbarGuard.Release.12".into(),
            })
        );
        let named = args(&["--owner", "1", "--record", "r", "--release", "Local\\HeliosTaskbarGuard.Release.1.3"]);
        assert_eq!(named.unwrap().release, "Local\\HeliosTaskbarGuard.Release.1.3");
        assert!(args(&["--owner", "1", "--record", "r", "--release", "Global\\Other"]).is_err());
        let reserved = args(&["--owner", "1", "--record", "r", "--reserve", "56,92"]).unwrap();
        assert_eq!(reserved.reserve, Reserve { top: 56, bottom: 92 });
        assert!(args(&["--owner", "1", "--record", "r", "--reserve", "56"]).is_err());
        assert!(args(&["--owner", "0", "--record", "x"]).is_err());
        assert!(args(&["--owner", "12"]).is_err());
        assert!(args(&["--verbose"]).is_err());
        assert_eq!(release_event_name(12), "Local\\HeliosTaskbarGuard.Release.12");
    }
}
