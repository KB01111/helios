//! Saved layouts, per workspace and display. A saved layout names durable *slots* (the app that sat in each place,
//! by its executable path or AppUserModelID), never window handles, which die with the window. When the windows come
//! back, each slot takes the first unclaimed window of its app; anything else follows in its current order.
//!
//! A display that is gone (a laptop undocked) is not an error: its workspace falls back to the layout saved for
//! the display the windows are on now, or else the one saved most recently for that workspace.

use serde::{Deserialize, Serialize};

use crate::layout::{DEFAULT_MASTER_RATIO, Layout, WindowId, Workspace};

pub const FILE_NAME: &str = "tiling-layouts.json";
pub const VERSION: u32 = 1;
/// Old layouts beyond this many are dropped, least recently saved first.
pub const MAX_SAVED: usize = 64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLayout {
    pub workspace: String,
    /// A stable display key from the controller (the monitor's device interface name), not `\\.\DISPLAYn`.
    pub display: String,
    #[serde(default, serialize_with = "serialize_legacy_layout")]
    pub layout: Layout,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mosaic: bool,
    #[serde(default = "default_ratio")]
    pub master_ratio: f64,
    /// App ids in tile order: the first is the main window.
    #[serde(default)]
    pub slots: Vec<String>,
}

// Older shells can still read every record and use its Master arrangement.
fn serialize_legacy_layout<S: serde::Serializer>(_: &Layout, serializer: S) -> Result<S::Ok, S::Error> {
    Layout::Master.serialize(serializer)
}

fn default_ratio() -> f64 {
    DEFAULT_MASTER_RATIO
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLayouts {
    #[serde(default)]
    pub version: u32,
    /// Most recently saved first.
    #[serde(default)]
    pub layouts: Vec<SavedLayout>,
}

/// Normalizes an app id so the same app matches across runs: case-insensitive paths, forward or back slashes.
pub fn app_key(app: &str) -> String {
    app.trim().replace('/', "\\").to_lowercase()
}

impl SavedLayouts {
    /// Reads saved layouts. A file that cannot be read, or one from a newer Helios, gives none: layouts are a
    /// convenience, and a damaged file must never stop tiling.
    pub fn from_json(text: &str) -> Self {
        match serde_json::from_str::<SavedLayouts>(text) {
            Ok(saved) if saved.version <= VERSION => Self {
                version: VERSION,
                layouts: saved
                    .layouts
                    .into_iter()
                    .map(|mut layout| {
                        if layout.mosaic {
                            layout.layout = Layout::Mosaic;
                        }
                        layout
                    })
                    .filter(|l| !l.workspace.is_empty() && !l.display.is_empty() && l.master_ratio.is_finite())
                    .collect(),
            },
            _ => Self { version: VERSION, layouts: Vec::new() },
        }
    }

    pub fn to_json(&self) -> String {
        let mut layouts = self.layouts.clone();
        for layout in &mut layouts {
            layout.mosaic = layout.layout == Layout::Mosaic;
        }
        serde_json::to_string_pretty(&Self { version: VERSION, layouts }).unwrap_or_default()
    }

    /// Remembers a workspace's arrangement on a display. `app_of` names each window's app; windows without one
    /// (it could not be read) are left out of the slots.
    pub fn save(
        &mut self,
        workspace: &str,
        display: &str,
        tiles: &Workspace,
        app_of: impl Fn(WindowId) -> Option<String>,
    ) {
        let layout = SavedLayout {
            workspace: workspace.to_owned(),
            display: display.to_owned(),
            layout: tiles.layout,
            mosaic: tiles.layout == Layout::Mosaic,
            master_ratio: tiles.master_ratio(),
            slots: tiles.windows().iter().filter_map(|&w| app_of(w)).map(|app| app_key(&app)).collect(),
        };
        self.layouts.retain(|l| !(l.workspace == workspace && l.display == display));
        self.layouts.insert(0, layout);
        self.layouts.truncate(MAX_SAVED);
    }

    /// The layout for a workspace on a display: the one saved there, else the most recent one for the workspace on
    /// any display (the display it was saved on may be gone).
    pub fn find(&self, workspace: &str, display: &str) -> Option<&SavedLayout> {
        self.layouts
            .iter()
            .find(|l| l.workspace == workspace && l.display == display)
            .or_else(|| self.layouts.iter().find(|l| l.workspace == workspace))
    }
}

/// The order to put windows in so each slot gets a window of its app. `windows` are the tiled windows in their
/// current order with their app ids.
pub fn slot_order(slots: &[String], windows: &[(WindowId, String)]) -> Vec<WindowId> {
    let mut claimed = vec![false; windows.len()];
    let mut order = Vec::with_capacity(windows.len());
    for slot in slots {
        let slot = app_key(slot);
        if let Some(index) = windows.iter().enumerate().position(|(i, (_, app))| !claimed[i] && app_key(app) == slot) {
            claimed[index] = true;
            order.push(windows[index].0);
        }
    }
    order.extend(windows.iter().enumerate().filter(|(i, _)| !claimed[*i]).map(|(_, (w, _))| *w));
    order
}

/// Applies a saved layout to a workspace: its mode, ratio, and windows in slot order. True when anything changed.
pub fn apply(saved: &SavedLayout, tiles: &mut Workspace, app_of: impl Fn(WindowId) -> Option<String>) -> bool {
    let before = (tiles.layout, tiles.windows().to_vec(), tiles.master_ratio());
    tiles.layout = saved.layout;
    tiles.set_master_ratio(saved.master_ratio);
    let windows: Vec<(WindowId, String)> =
        tiles.windows().iter().map(|&w| (w, app_of(w).unwrap_or_default())).collect();
    tiles.reorder(&slot_order(&saved.slots, &windows));
    before != (tiles.layout, tiles.windows().to_vec(), tiles.master_ratio())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mosaic_records_keep_the_version_one_layout_readable() {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        enum LegacyLayout {
            Master,
        }
        #[derive(Deserialize)]
        struct LegacyRecord {
            layout: LegacyLayout,
            workspace: String,
        }
        #[derive(Deserialize)]
        struct LegacyFile {
            layouts: Vec<LegacyRecord>,
        }

        let mut saved = SavedLayouts::default();
        saved.save("work", "A", &Workspace::new(Layout::Master), |_| None);
        saved.save("research", "B", &Workspace::new(Layout::Mosaic), |_| None);

        let json = saved.to_json();
        let legacy: LegacyFile = serde_json::from_str(&json).unwrap();
        assert_eq!(legacy.layouts.len(), 2);
        assert!(legacy.layouts.iter().all(|record| matches!(record.layout, LegacyLayout::Master)));
        assert_eq!(legacy.layouts[1].workspace, "work");
        assert_eq!(SavedLayouts::from_json(&json).find("research", "B").unwrap().layout, Layout::Mosaic);
    }

    fn app(window: WindowId) -> Option<String> {
        Some(match window {
            1 | 4 => r"C:\Program Files\Microsoft VS Code\Code.exe".into(),
            2 => r"C:\Program Files\Mozilla Firefox\firefox.exe".into(),
            3 => "Claude_pzs8sxrjxfjjc!Claude".into(),
            _ => return None,
        })
    }

    fn tiles(windows: &[WindowId]) -> Workspace {
        let mut workspace = Workspace::new(Layout::Master);
        for &w in windows {
            workspace.add(w);
        }
        workspace
    }

    #[test]
    fn slots_survive_new_window_handles() {
        let mut saved = SavedLayouts::default();
        let mut before = tiles(&[1, 2, 3]);
        before.set_master_ratio(0.6);
        saved.save("code", "MON-A", &before, app);
        let text = saved.to_json();

        // Next session: the same apps, opened in another order, with new handles (4 is Code again).
        let restored = SavedLayouts::from_json(&text);
        let mut after = tiles(&[3, 2, 4]);
        assert!(apply(restored.find("code", "MON-A").unwrap(), &mut after, app));
        assert_eq!(after.windows(), &[4, 2, 3]);
        assert!((after.master_ratio() - 0.6).abs() < 1e-12);
    }

    #[test]
    fn a_missing_display_falls_back_to_the_workspace_layout() {
        let mut saved = SavedLayouts::default();
        saved.save("code", "DOCK-MONITOR", &tiles(&[1, 2]), app);
        assert_eq!(saved.find("code", "LAPTOP-PANEL").unwrap().display, "DOCK-MONITOR");
        assert!(saved.find("chat", "LAPTOP-PANEL").is_none());
    }

    #[test]
    fn the_display_specific_layout_wins() {
        let mut saved = SavedLayouts::default();
        saved.save("code", "A", &tiles(&[1, 2]), app);
        saved.save("code", "B", &tiles(&[2, 1]), app);
        assert_eq!(saved.find("code", "A").unwrap().slots[0], app_key(&app(1).unwrap()));
        assert_eq!(saved.layouts.len(), 2);
        saved.save("code", "A", &tiles(&[2]), app);
        assert_eq!(saved.layouts.len(), 2, "replaced, not appended");
    }

    #[test]
    fn duplicate_apps_fill_slots_in_turn_and_extras_follow() {
        let order = slot_order(
            &["code".into(), "browser".into(), "code".into()],
            &[(7, "browser".into()), (8, "code".into()), (9, "CODE".into()), (10, "other".into())],
        );
        assert_eq!(order, vec![8, 7, 9, 10]);
    }

    #[test]
    fn damaged_or_newer_files_give_no_layouts() {
        assert!(SavedLayouts::from_json("{not json").layouts.is_empty());
        assert!(
            SavedLayouts::from_json(r#"{"version":99,"layouts":[{"workspace":"a","display":"b"}]}"#).layouts.is_empty()
        );
        let ok = SavedLayouts::from_json(
            r#"{"version":1,"layouts":[{"workspace":"a","display":"b"},{"workspace":"","display":"b"}]}"#,
        );
        assert_eq!(ok.layouts.len(), 1);
        assert!((ok.layouts[0].master_ratio - DEFAULT_MASTER_RATIO).abs() < 1e-12);
    }
}
