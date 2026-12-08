//! The guard's decisions, free of Win32 so they can be tested: which work areas to expand, which to put back, the
//! record a crashed guard leaves for the next Helios start, and the command line.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// A rectangle as Windows reports it: left, top, right, bottom.
pub type Rect = [i32; 4];

/// One monitor's bounds and the work area Explorer gave it before Helios expanded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedArea {
    pub monitor: Rect,
    pub work: Rect,
}

/// What the guard changed, written before it changes anything more and deleted once it has put everything back. The
/// hub reads it at its next start if the guard itself did not get to finish (`ExplorerTaskbar.Restore(any: true)`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub owner_pid: u32,
    pub work_areas: Vec<SavedArea>,
}

impl Record {
    /// Remembers a monitor's original work area the first time it is expanded. A monitor that is already recorded
    /// keeps its first value: after an Explorer restart its work area is Explorer's again, not a new original.
    pub fn remember(&mut self, area: SavedArea) -> bool {
        if self.work_areas.iter().any(|saved| saved.monitor == area.monitor) {
            return false;
        }
        self.work_areas.push(area);
        true
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// Monitors whose work area is smaller than the monitor (a taskbar or another app bar reserves part of it).
pub fn to_expand(monitors: &[SavedArea]) -> Vec<SavedArea> {
    monitors.iter().copied().filter(|m| m.monitor != m.work && is_valid(m.work)).collect()
}

/// Saved work areas to apply again: only for monitors that still have the same bounds. A monitor that was unplugged,
/// moved or changed resolution has had its work area recomputed by Windows, and a stale one would be wrong.
pub fn to_restore(saved: &[SavedArea], current_monitors: &[Rect]) -> Vec<SavedArea> {
    saved.iter().copied().filter(|s| current_monitors.contains(&s.monitor) && is_valid(s.work)).collect()
}

fn is_valid(rect: Rect) -> bool {
    rect[2] > rect[0] && rect[3] > rect[1]
}

#[derive(Debug, PartialEq, Eq)]
pub struct Args {
    pub owner: u32,
    pub record: PathBuf,
}

/// `helios-guard --owner <pid> --record <file>`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut owner = None;
    let mut record = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--owner" => owner = args.next().and_then(|v| v.parse::<u32>().ok()).filter(|&pid| pid != 0),
            "--record" => record = args.next().map(PathBuf::from),
            other => return Err(format!("unknown argument {other}")),
        }
    }
    match (owner, record) {
        (Some(owner), Some(record)) => Ok(Args { owner, record }),
        _ => Err("usage: helios-guard --owner <pid> --record <file>".into()),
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

    const PRIMARY: Rect = [0, 0, 2560, 1440];
    const PRIMARY_WORK: Rect = [0, 0, 2560, 1392];
    const SECOND: Rect = [2560, 0, 4480, 1080];

    #[test]
    fn only_monitors_with_a_reserved_edge_are_expanded() {
        let monitors =
            [SavedArea { monitor: PRIMARY, work: PRIMARY_WORK }, SavedArea { monitor: SECOND, work: SECOND }];
        assert_eq!(to_expand(&monitors), vec![SavedArea { monitor: PRIMARY, work: PRIMARY_WORK }]);
    }

    #[test]
    fn degenerate_work_areas_are_never_applied() {
        let bad = SavedArea { monitor: PRIMARY, work: [0, 0, 0, 0] };
        assert!(to_expand(&[bad]).is_empty());
        assert!(to_restore(&[bad], &[PRIMARY]).is_empty());
    }

    #[test]
    fn restore_skips_monitors_that_changed_or_left() {
        let saved = [
            SavedArea { monitor: PRIMARY, work: PRIMARY_WORK },
            SavedArea { monitor: SECOND, work: [2560, 0, 4480, 1032] },
        ];
        // The second monitor was unplugged and the primary one changed resolution.
        assert!(to_restore(&saved, &[[0, 0, 1920, 1080]]).is_empty());
        assert_eq!(to_restore(&saved, &[PRIMARY]), vec![saved[0]]);
    }

    #[test]
    fn the_first_original_work_area_wins() {
        let mut record = Record { owner_pid: 7, work_areas: vec![] };
        assert!(record.remember(SavedArea { monitor: PRIMARY, work: PRIMARY_WORK }));
        // After an Explorer restart the guard expands again; the original from before Helios must survive.
        assert!(!record.remember(SavedArea { monitor: PRIMARY, work: [0, 48, 2560, 1440] }));
        assert_eq!(record.work_areas, vec![SavedArea { monitor: PRIMARY, work: PRIMARY_WORK }]);
    }

    #[test]
    fn the_record_has_the_shape_the_hub_reads() {
        let record = Record { owner_pid: 42, work_areas: vec![SavedArea { monitor: PRIMARY, work: PRIMARY_WORK }] };
        assert_eq!(
            record.to_json(),
            r#"{"ownerPid":42,"workAreas":[{"monitor":[0,0,2560,1440],"work":[0,0,2560,1392]}]}"#
        );
        assert_eq!(Record::from_json(&record.to_json()), Some(record));
        assert_eq!(Record::from_json("{\"ownerPid\":"), None);
    }

    #[test]
    fn arguments() {
        let args = |list: &[&str]| parse_args(list.iter().map(|s| s.to_string()));
        assert_eq!(
            args(&["--owner", "12", "--record", "C:\\d\\taskbar-guard.json"]),
            Ok(Args { owner: 12, record: PathBuf::from("C:\\d\\taskbar-guard.json") })
        );
        assert!(args(&["--owner", "0", "--record", "x"]).is_err());
        assert!(args(&["--owner", "12"]).is_err());
        assert!(args(&["--verbose"]).is_err());
        assert_eq!(release_event_name(12), "Local\\HeliosTaskbarGuard.Release.12");
    }
}
