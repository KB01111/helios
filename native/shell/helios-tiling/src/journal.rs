//! Which windows Helios moved, where they were before, and whether they went where they were sent.
//!
//! The hub's tiler re-applied a placement to a window that refused it forever, and put windows back where they started
//! even after the user had moved them. The journal fixes both:
//!
//! - An original placement is kept only once a move has been verified (the window really went where Helios sent it),
//!   so a window Helios never managed to move is never "restored" anywhere.
//! - A window that misses its target after [`MAX_ATTEMPTS`] moves floats, and is never retried until it is reopened.
//! - Restoring puts a window back only while it is still where Helios last put it: a window the user has since moved
//!   or resized keeps the user's placement.

use std::collections::HashMap;

use crate::layout::{Rect, WindowId};

/// Moves sent to a window before it counts as refusing. The second try covers apps that apply the first move late
/// (they resize themselves once after showing).
pub const MAX_ATTEMPTS: u8 = 2;

/// Pixels a window may land away from its target on each edge and still count as placed. Terminals and some editors
/// snap their size to a character grid; DWM's invisible resize borders differ by a few pixels between apps.
pub const TOLERANCE: i32 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    /// The window is where it was sent (within [`TOLERANCE`]).
    Placed,
    /// It is not there yet: send the move again.
    Retry,
    /// It refused [`MAX_ATTEMPTS`] moves: float it and stop sending.
    Refused,
}

#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    /// Where the window was before Helios first moved it. Set by the first verified move.
    original: Option<Rect>,
    /// Where it was when Helios sent the move that is waiting for verification.
    before: Option<Rect>,
    /// The last placement sent.
    target: Option<Rect>,
    /// Where the window landed on the last verified move.
    placed: Option<Rect>,
    /// The target that move was sent to.
    settled: Option<Rect>,
    attempts: u8,
    refused: bool,
}

pub fn near(a: Rect, b: Rect, tolerance: i32) -> bool {
    (a.x - b.x).abs() <= tolerance
        && (a.y - b.y).abs() <= tolerance
        && (a.right() - b.right()).abs() <= tolerance
        && (a.bottom() - b.bottom()).abs() <= tolerance
}

#[derive(Clone, Debug, Default)]
pub struct Journal {
    entries: HashMap<WindowId, Entry>,
}

impl Journal {
    /// Whether to send a move at all: false for a window that refused, or one verified at this target with no other
    /// move outstanding (a Grow sent elsewhere and not yet verified still needs the move back).
    pub fn should_move(&self, window: WindowId, target: Rect) -> bool {
        match self.entries.get(&window) {
            Some(entry) if entry.refused => false,
            Some(entry) => !(entry.settled == Some(target) && entry.target == Some(target)),
            None => true,
        }
    }

    /// Whether a first move was already sent (and not forgotten since): its placement before that move is the one a
    /// restore goes back to, so anything else about the window's starting state is read before that move only.
    pub fn started(&self, window: WindowId) -> bool {
        self.entries.get(&window).is_some_and(|e| e.before.is_some())
    }

    /// Notes a move about to be sent, with the window's placement before it.
    pub fn sending(&mut self, window: WindowId, current: Rect, target: Rect) {
        let entry = self.entries.entry(window).or_default();
        if entry.target != Some(target) {
            entry.attempts = 0;
        }
        entry.before.get_or_insert(current);
        entry.target = Some(target);
        entry.attempts = entry.attempts.saturating_add(1);
    }

    /// Checks where the window actually is after a move.
    pub fn verify(&mut self, window: WindowId, actual: Rect) -> Check {
        let Some(entry) = self.entries.get_mut(&window) else {
            return Check::Placed;
        };
        let Some(target) = entry.target else {
            return Check::Placed;
        };
        if near(actual, target, TOLERANCE) {
            if entry.original.is_none() {
                entry.original = entry.before;
            }
            entry.placed = Some(actual);
            entry.settled = Some(target);
            entry.attempts = 0;
            return Check::Placed;
        }
        if entry.attempts >= MAX_ATTEMPTS {
            entry.refused = true;
            entry.target = None;
            return Check::Refused;
        }
        Check::Retry
    }

    pub fn refused(&self, window: WindowId) -> bool {
        self.entries.get(&window).is_some_and(|e| e.refused)
    }

    /// A user's move or resize ended (`EVENT_SYSTEM_MOVESIZEEND`): the window is no longer where Helios put it, so
    /// later restores must leave it alone. The tiler then swaps or floats it. True when the original placement was
    /// dropped (whatever the caller kept about that original, such as a maximized state, is stale too).
    pub fn user_moved(&mut self, window: WindowId, actual: Rect) -> bool {
        if let Some(entry) = self.entries.get_mut(&window)
            && entry.placed.is_some_and(|placed| !near(placed, actual, 1))
        {
            entry.original = None;
            entry.before = None;
            entry.placed = None;
            entry.settled = None;
            entry.target = None;
            return true;
        }
        false
    }

    /// The window left its tile and Helios is about to put it back (a drag that landed on no other tile): send the
    /// move again, keeping the original placement.
    pub fn unsettle(&mut self, window: WindowId) {
        if let Some(entry) = self.entries.get_mut(&window) {
            entry.settled = None;
            entry.placed = None;
            // Whatever was outstanding is moot: the window is somewhere else now.
            entry.target = None;
            entry.attempts = 0;
        }
    }

    /// Whether a move to this window is waiting to be verified.
    pub fn pending(&self, window: WindowId) -> bool {
        self.entries.get(&window).is_some_and(|e| e.target.is_some() && e.settled != e.target && !e.refused)
    }

    /// Where to put a window back when Helios lets go of it (tiling off, it floats, Helios exits): its original
    /// placement, only if Helios verifiably moved it and it is still where Helios last put it. Forgets the window.
    pub fn release(&mut self, window: WindowId, current: Rect) -> Option<Rect> {
        let target = self.release_target(window, current);
        self.forget(window);
        target
    }

    /// Preview the same verified release for the guard before parking hides the visible frame.
    pub fn release_target(&self, window: WindowId, current: Rect) -> Option<Rect> {
        self.verified_original(window, current).filter(|&original| original != current)
    }

    /// The original frame even when it matches the current tile. The caller may need to restore window state.
    pub fn verified_original(&self, window: WindowId, current: Rect) -> Option<Rect> {
        let mut entry = *self.entries.get(&window)?;
        // A move that already landed but was not verified yet counts as placed.
        if let Some(target) = entry.target
            && entry.settled != entry.target
            && !entry.refused
            && near(current, target, TOLERANCE)
        {
            entry.original = entry.original.or(entry.before);
            entry.placed = Some(current);
        }
        match (entry.original, entry.placed) {
            (Some(original), Some(placed)) if near(placed, current, 1) => Some(original),
            _ => None,
        }
    }

    /// For a minimized window (whose frame says nothing): where Helios last placed it and where it was before, so its
    /// restore position can be moved back. `normal` is the frame it restores to, when known: a move that landed
    /// before the window was minimized, but was not verified yet, counts as placed. Forgets the window.
    pub fn release_minimized(&mut self, window: WindowId, normal: Option<Rect>) -> Option<(Rect, Rect)> {
        let mut entry = self.entries.remove(&window)?;
        if let (Some(target), Some(normal)) = (entry.target, normal)
            && entry.settled != entry.target
            && !entry.refused
            && near(normal, target, TOLERANCE)
        {
            entry.original = entry.original.or(entry.before);
            entry.placed = Some(target);
        }
        Some((entry.placed?, entry.original?))
    }

    /// The target of a move still waiting to be verified, if any.
    pub fn outstanding(&self, window: WindowId) -> Option<Rect> {
        if self.pending(window) { self.entries.get(&window).and_then(|e| e.target) } else { None }
    }

    /// Moves a live window's placement history to another workspace journal.
    pub fn transfer(&mut self, window: WindowId, destination: &mut Self) {
        if let Some(entry) = self.entries.remove(&window) {
            destination.entries.insert(window, entry);
        }
    }

    /// The window closed.
    pub fn forget(&mut self, window: WindowId) {
        self.entries.remove(&window);
    }

    /// Windows with an original placement to put back.
    pub fn moved(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.entries.iter().filter(|(_, e)| e.original.is_some()).map(|(w, _)| *w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: Rect = Rect::new(100, 100, 800, 600);
    const TILE: Rect = Rect::new(0, 0, 960, 1080);

    #[test]
    fn a_move_back_is_sent_while_another_target_is_outstanding() {
        let mut journal = Journal::default();
        let grown = Rect::new(0, 0, 1100, 1080);
        journal.sending(1, START, TILE);
        assert_eq!(journal.verify(1, TILE), Check::Placed);
        assert!(!journal.should_move(1, TILE));
        journal.sending(1, TILE, grown);
        // Shrink before the Grow was verified: the window must be sent back to TILE.
        assert!(journal.should_move(1, TILE));
    }

    #[test]
    fn a_landed_but_unverified_move_is_restored_on_release() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        assert_eq!(journal.release(1, TILE), Some(START));
    }

    #[test]
    fn a_verified_move_is_restored() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        assert_eq!(journal.verify(1, TILE), Check::Placed);
        assert!(!journal.should_move(1, TILE));
        assert_eq!(journal.release(1, TILE), Some(START));
        assert_eq!(journal.release(1, TILE), None, "released once");
    }

    #[test]
    fn a_window_that_never_moved_is_not_restored() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        assert_eq!(journal.release(1, START), None);
    }

    #[test]
    fn a_refusing_window_floats_after_two_tries_and_is_not_retried() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        assert_eq!(journal.verify(1, START), Check::Retry);
        journal.sending(1, START, TILE);
        assert_eq!(journal.verify(1, START), Check::Refused);
        assert!(journal.refused(1));
        assert!(!journal.should_move(1, TILE));
        assert_eq!(journal.release(1, START), None);
    }

    #[test]
    fn grid_snapping_within_tolerance_counts_as_placed() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        assert_eq!(journal.verify(1, Rect::new(0, 0, 952, 1071)), Check::Placed);
    }

    #[test]
    fn a_user_move_wins_over_restore() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        journal.verify(1, TILE);
        let dragged = Rect::new(300, 200, 960, 1080);
        journal.user_moved(1, dragged);
        assert_eq!(journal.release(1, dragged), None);
    }

    #[test]
    fn a_window_moved_elsewhere_since_is_left_alone() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        journal.verify(1, TILE);
        // Moved by something Helios did not see as a user drag (a snap shortcut, the app itself).
        assert_eq!(journal.release(1, Rect::new(0, 0, 1920, 1080)), None);
    }

    #[test]
    fn a_new_target_resets_the_attempts_but_keeps_the_true_original() {
        let mut journal = Journal::default();
        journal.sending(1, START, TILE);
        journal.verify(1, TILE);
        let half = Rect::new(0, 0, 960, 540);
        journal.sending(1, TILE, half);
        assert_eq!(journal.verify(1, half), Check::Placed);
        assert_eq!(journal.release(1, half), Some(START));
    }
}
