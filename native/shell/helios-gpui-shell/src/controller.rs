//! The controller drives the shell, as it drives the hub (`Controller.cs`): XInput is read while the shell is in
//! front, and each press becomes the key the shell already answers to, so every view's keyboard navigation works
//! with a pad. The D-pad and the left stick are the arrow keys (held, they repeat), A is Enter, B is Escape, the
//! bumpers move between regions (Shift+Tab and Tab), X opens the context menu (Shift+F10), Menu opens Quick Access
//! and View the Control Center.
//!
//! In the background a game owns the controller, so the shell only checks every [`BACKGROUND`] whether it is in front
//! again; with no controller connected it looks for one every [`DISCOVERY`].

use std::time::{Duration, Instant};

/// What one press does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A keystroke in GPUI's form (`down`, `shift-tab`).
    Key(&'static str),
    QuickAccess,
    ControlCenter,
}

pub const ACTIVE: Duration = Duration::from_millis(16);
pub const BACKGROUND: Duration = Duration::from_millis(500);
pub const DISCOVERY: Duration = Duration::from_millis(1500);
/// A held direction repeats after this, then every [`REPEAT`].
const FIRST_REPEAT: Duration = Duration::from_millis(380);
const REPEAT: Duration = Duration::from_millis(90);
/// How far the left stick must lean to count as a direction (of 32767).
const STICK: i32 = 16_000;

// XINPUT_GAMEPAD button bits.
const DPAD_UP: u16 = 0x0001;
const DPAD_DOWN: u16 = 0x0002;
const DPAD_LEFT: u16 = 0x0004;
const DPAD_RIGHT: u16 = 0x0008;
const START: u16 = 0x0010;
const BACK: u16 = 0x0020;
const LEFT_SHOULDER: u16 = 0x0100;
const RIGHT_SHOULDER: u16 = 0x0200;
const A: u16 = 0x1000;
const B: u16 = 0x2000;
const X: u16 = 0x4000;

const PRESSES: [(u16, Input); 7] = [
    (A, Input::Key("enter")),
    (B, Input::Key("escape")),
    (X, Input::Key("shift-f10")),
    (LEFT_SHOULDER, Input::Key("shift-tab")),
    (RIGHT_SHOULDER, Input::Key("tab")),
    (START, Input::QuickAccess),
    (BACK, Input::ControlCenter),
];

/// Turns successive pad states into presses.
#[derive(Debug, Default)]
pub struct Pad {
    previous: u16,
    /// The direction held, and when it next repeats.
    held: Option<(&'static str, Instant)>,
    /// After the shell comes back to the front, ignore what was already held (a game's last input).
    needs_neutral: bool,
}

impl Pad {
    /// Forget the held state; presses count again once everything has been let go.
    pub fn reset(&mut self) {
        self.held = None;
        self.needs_neutral = true;
    }

    pub fn step(&mut self, buttons: u16, stick_x: i16, stick_y: i16, now: Instant) -> Vec<Input> {
        let direction = direction(buttons, stick_x, stick_y);
        if self.needs_neutral {
            if buttons & !(DPAD_UP | DPAD_DOWN | DPAD_LEFT | DPAD_RIGHT) == 0 && direction.is_none() {
                self.needs_neutral = false;
            }
            self.previous = buttons;
            return Vec::new();
        }
        let mut inputs: Vec<Input> = PRESSES
            .iter()
            .filter(|(bit, _)| buttons & bit != 0 && self.previous & bit == 0)
            .map(|(_, input)| *input)
            .collect();
        self.previous = buttons;
        match (direction, self.held) {
            (None, _) => self.held = None,
            (Some(key), Some((held, next))) if key == held => {
                if now >= next {
                    inputs.push(Input::Key(key));
                    self.held = Some((key, now + REPEAT));
                }
            }
            (Some(key), _) => {
                inputs.push(Input::Key(key));
                self.held = Some((key, now + FIRST_REPEAT));
            }
        }
        inputs
    }
}

/// The direction the D-pad or the left stick points, the D-pad first.
fn direction(buttons: u16, stick_x: i16, stick_y: i16) -> Option<&'static str> {
    let pad = [(DPAD_UP, "up"), (DPAD_DOWN, "down"), (DPAD_LEFT, "left"), (DPAD_RIGHT, "right")];
    if let Some((_, key)) = pad.iter().find(|(bit, _)| buttons & bit != 0) {
        return Some(key);
    }
    let (x, y) = (i32::from(stick_x), i32::from(stick_y));
    if x.abs() < STICK && y.abs() < STICK {
        return None;
    }
    Some(if y.abs() >= x.abs() {
        if y > 0 { "up" } else { "down" }
    } else if x > 0 {
        "right"
    } else {
        "left"
    })
}

/// The first connected controller's buttons and left stick, or `None` when none is connected.
#[cfg(windows)]
pub fn read() -> Option<(u16, i16, i16)> {
    use windows::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};
    (0..4).find_map(|index| {
        let mut state = XINPUT_STATE::default();
        // SAFETY: a valid out-pointer; XInput fills it for a connected pad (the call runs before the state is read).
        (unsafe { XInputGetState(index, &mut state) } == 0).then_some((
            state.Gamepad.wButtons.0,
            state.Gamepad.sThumbLX,
            state.Gamepad.sThumbLY,
        ))
    })
}

#[cfg(not(windows))]
pub fn read() -> Option<(u16, i16, i16)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presses_fire_once_and_directions_repeat() {
        let start = Instant::now();
        let mut pad = Pad::default();
        assert_eq!(pad.step(A, 0, 0, start), [Input::Key("enter")]);
        assert_eq!(pad.step(A, 0, 0, start), []);
        assert_eq!(pad.step(0, 0, 0, start), []);
        assert_eq!(pad.step(START | BACK, 0, 0, start), [Input::QuickAccess, Input::ControlCenter]);
        assert_eq!(pad.step(DPAD_DOWN, 0, 0, start), [Input::Key("down")]);
        assert_eq!(pad.step(DPAD_DOWN, 0, 0, start + Duration::from_millis(200)), []);
        assert_eq!(pad.step(DPAD_DOWN, 0, 0, start + Duration::from_millis(400)), [Input::Key("down")]);
        assert_eq!(pad.step(DPAD_DOWN, 0, 0, start + Duration::from_millis(450)), []);
        assert_eq!(pad.step(DPAD_DOWN, 0, 0, start + Duration::from_millis(500)), [Input::Key("down")]);
        // The stick leans: up beats a smaller right.
        assert_eq!(pad.step(0, 9_000, 30_000, start), [Input::Key("up")]);
        assert_eq!(pad.step(0, -20_000, 0, start), [Input::Key("left")]);
        assert_eq!(pad.step(0, 4_000, -4_000, start), []);
    }

    #[test]
    fn coming_back_to_the_front_waits_for_neutral() {
        let now = Instant::now();
        let mut pad = Pad::default();
        pad.reset();
        assert_eq!(pad.step(A, 0, 0, now), []);
        assert_eq!(pad.step(0, 0, 0, now), []);
        assert_eq!(pad.step(A, 0, 0, now), [Input::Key("enter")]);
    }
}

#[cfg(all(test, windows))]
mod live {
    /// Read-only: whatever is connected.
    #[test]
    fn reads_a_controller_if_one_is_connected() {
        println!("controller: {:?}", super::read());
    }
}
