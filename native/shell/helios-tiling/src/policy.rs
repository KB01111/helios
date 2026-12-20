//! Which windows tile. The same rules as the hub's `TilingPolicy.ShouldTile`, plus the cases only a desktop that runs
//! all day meets: windows Helios cannot move (another user's or an elevated process's), cloaked windows on another
//! virtual desktop, full-screen windows and apps that refused a move.

/// What the controller knows about a top-level window when deciding whether to tile it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Candidate {
    /// A window Alt+Tab would list: visible, unowned or app-window styled, not a tool window.
    pub switcher_candidate: bool,
    /// `WS_THICKFRAME`.
    pub resizable: bool,
    /// `WS_MAXIMIZEBOX`. Dialogs, splash screens and tool palettes have none.
    pub maximizable: bool,
    /// It has an owner window: a dialog or a secondary window of another app window.
    pub owned: bool,
    /// `WS_EX_TOPMOST`: picture-in-picture players, overlays and similar.
    pub topmost: bool,
    /// One of Helios's own windows.
    pub helios: bool,
    /// A game: the hub's game session, or a process the game list knows.
    pub game: bool,
    /// Its process runs at a higher integrity level than Helios (an elevated app, an installer, Task Manager), so
    /// `SetWindowPos` from Helios would fail (UIPI). Helios never asks for elevation to move one.
    pub privileged: bool,
    /// DWM-cloaked: on another virtual desktop, or a suspended UWP frame.
    pub cloaked: bool,
    /// Minimized.
    pub minimized: bool,
    /// Covers its whole monitor with no frame: a borderless game, a video, a presentation.
    pub fullscreen: bool,
    pub class_name: Option<String>,
}

/// Windows that pass the generic rules but are transient system surfaces.
const FLOATING_CLASSES: &[&str] = &[
    "#32770",                // Standard dialogs.
    "OperationStatusWindow", // File copy progress.
    "ConsoleWindowClass_Hidden",
    "Credential Dialog Xaml Host", // Windows Security prompts.
    "ApplicationFrameWindow_Splash",
];

/// Why a window floats, for the log and tests. `None` means it tiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    NotAnAppWindow,
    NotResizable,
    Dialog,
    Topmost,
    Helios,
    Game,
    Privileged,
    Cloaked,
    Minimized,
    Fullscreen,
    SystemSurface,
}

pub fn skip_reason(window: &Candidate) -> Option<Skip> {
    excluded(window, true)
}

fn excluded(window: &Candidate, require_maximize: bool) -> Option<Skip> {
    Some(if !window.switcher_candidate {
        Skip::NotAnAppWindow
    } else if window.helios {
        Skip::Helios
    } else if window.game {
        Skip::Game
    } else if window.privileged {
        Skip::Privileged
    } else if window.cloaked {
        Skip::Cloaked
    } else if window.minimized {
        Skip::Minimized
    } else if window.fullscreen {
        Skip::Fullscreen
    } else if window.topmost {
        Skip::Topmost
    } else if !window.resizable || (require_maximize && !window.maximizable) {
        Skip::NotResizable
    } else if window.owned {
        Skip::Dialog
    } else if window.class_name.as_deref().is_some_and(|c| FLOATING_CLASSES.contains(&c)) {
        Skip::SystemSurface
    } else {
        return None;
    })
}

/// Parking only changes position. An ordinary resizable app without a maximize
/// button can follow its workspace without being admitted to the tiling tree.
pub fn should_park(window: &Candidate) -> bool {
    excluded(window, false).is_none()
}

pub fn should_tile(window: &Candidate) -> bool {
    skip_reason(window).is_none()
}

/// Tiling pauses while the foreground window is a full-screen game or video, so nothing moves under it and no
/// work happens behind it. It resumes when that window leaves the foreground or full screen.
pub fn suspended(foreground: &Candidate) -> bool {
    foreground.fullscreen || foreground.game
}

/// Inner gap and outer margin in physical pixels for the hub's gap presets at a display scale.
pub fn gap_pixels(preset: &str, scale: f64) -> (i32, i32) {
    let (inner, outer) = match preset {
        "none" => (0.0, 0.0),
        "medium" => (10.0, 14.0),
        "large" => (18.0, 26.0),
        _ => (5.0, 8.0),
    };
    let scale = if scale > 0.0 { scale } else { 1.0 };
    ((inner * scale).round_ties_even() as i32, (outer * scale).round_ties_even() as i32)
}

/// Install folders of the common PC game stores and launchers. A window whose executable lives under one is a game,
/// windowed or not, and is never tiled (a fullscreen one also pauses tiling through `suspended`).
const GAME_FOLDERS: [&str; 9] = [
    r"\steamapps\common\",
    r"\epic games\",
    r"\xboxgames\",
    r"\gog games\",
    r"\gog galaxy\games\",
    r"\riot games\",
    r"\ea games\",
    r"\ubisoft game launcher\games\",
    r"\battle.net\games\",
];

/// Whether an executable path looks like an installed game (see `GAME_FOLDERS`).
pub fn looks_like_game(executable: &str) -> bool {
    let path = executable.replace('/', r"\").to_lowercase();
    GAME_FOLDERS.iter().any(|folder| path.contains(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_are_recognised_by_their_store_folder() {
        assert!(looks_like_game(r"D:\SteamLibrary\steamapps\common\Hades\Hades.exe"));
        assert!(looks_like_game(r"C:\Program Files\Epic Games\Fortnite\FortniteClient.exe"));
        assert!(looks_like_game("C:/XboxGames/Forza/Content/forza.exe"));
        assert!(!looks_like_game(r"C:\Program Files\Microsoft VS Code\Code.exe"));
        assert!(!looks_like_game(r"C:\Program Files (x86)\Steam\steam.exe"));
    }

    fn app() -> Candidate {
        Candidate { switcher_candidate: true, resizable: true, maximizable: true, ..Candidate::default() }
    }

    #[test]
    fn moving_without_resizing_still_rejects_dialogs_games_and_protected_windows() {
        let tool = Candidate { maximizable: false, ..app() };
        assert!(!should_tile(&tool));
        assert!(should_park(&tool));
        assert!(!should_park(&Candidate { owned: true, ..tool.clone() }));
        assert!(!should_park(&Candidate { game: true, ..tool.clone() }));
        assert!(!should_park(&Candidate { privileged: true, ..tool.clone() }));
        assert!(!should_park(&Candidate { resizable: false, ..tool.clone() }));
        assert!(!should_park(&Candidate { class_name: Some("#32770".into()), ..tool }));
    }

    #[test]
    fn ordinary_app_windows_tile() {
        assert!(should_tile(&app()));
    }

    #[test]
    fn everything_else_floats_with_a_reason() {
        type Change = fn(&mut Candidate);
        let cases: [(Change, Skip); 11] = [
            (|c| c.switcher_candidate = false, Skip::NotAnAppWindow),
            (|c| c.resizable = false, Skip::NotResizable),
            (|c| c.maximizable = false, Skip::NotResizable),
            (|c| c.owned = true, Skip::Dialog),
            (|c| c.topmost = true, Skip::Topmost),
            (|c| c.helios = true, Skip::Helios),
            (|c| c.game = true, Skip::Game),
            (|c| c.privileged = true, Skip::Privileged),
            (|c| c.cloaked = true, Skip::Cloaked),
            (|c| c.fullscreen = true, Skip::Fullscreen),
            (|c| c.class_name = Some("#32770".into()), Skip::SystemSurface),
        ];
        for (change, reason) in cases {
            let mut window = app();
            change(&mut window);
            assert_eq!(skip_reason(&window), Some(reason));
        }
    }

    #[test]
    fn games_and_fullscreen_suspend_tiling() {
        assert!(!suspended(&app()));
        assert!(suspended(&Candidate { fullscreen: true, ..app() }));
        assert!(suspended(&Candidate { game: true, ..app() }));
    }

    #[test]
    fn gaps_scale_like_the_hub() {
        assert_eq!(gap_pixels("small", 1.5), (8, 12));
        assert_eq!(gap_pixels("none", 2.0), (0, 0));
        assert_eq!(gap_pixels("medium", 1.25), (12, 18));
    }
}
