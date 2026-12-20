//! Retargetable motion for the shell's own surfaces: the dock's workspace marker, the desktop's workspace slide and
//! the tiling overlay all use it.
//!
//! - **Continue, never queue.** A new target starts from wherever the value is at that moment, so rapid workspace
//!   switches or tile focus changes bend the motion instead of restarting it or stacking animations.
//! - **Frames only while moving.** [`Glide::sample`] says whether the value is still moving; callers ask for the next
//!   frame only then (`cx.on_next_frame` in GPUI, a short timer on the tiler thread), so a resting desktop draws
//!   nothing.
//! - **Reduced motion keeps the function.** With Animation effects off the value takes its target at once: the state
//!   changes, only the movement is skipped.

use std::time::{Duration, Instant};

/// The workspace marker and content slide: inside the 140–180 ms range for a directed hint.
pub const WORKSPACE: Duration = Duration::from_millis(160);
/// How far the desktop's content travels when a workspace changes, in logical pixels.
pub const WORKSPACE_SHIFT: f32 = 12.;

/// Cubic deceleration for tracking and a critically damped spring for settling.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Curve {
    Decelerate,
    Spring,
}

const EPSILON: f32 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Glide {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
    curve: Curve,
}

impl Glide {
    /// A value at rest.
    pub fn at(value: f32, now: Instant) -> Self {
        Self { from: value, to: value, started: now, duration: Duration::ZERO, curve: Curve::Decelerate }
    }

    #[cfg(test)]
    pub fn target(&self) -> f32 {
        self.to
    }

    /// The value at `now`, and whether it is still moving (the caller should draw another frame).
    pub fn sample(&self, now: Instant) -> (f32, bool) {
        if self.from == self.to || self.duration.is_zero() {
            return (self.to, false);
        }
        let progress = now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32();
        if progress >= 1. {
            return (self.to, false);
        }
        let eased = if self.curve == Curve::Spring {
            let t = 10. * progress;
            1. - (1. + t) * (-t).exp()
        } else {
            1. - (1. - progress).powi(3)
        };
        let value = self.from + (self.to - self.from) * eased;
        if (value - self.to).abs() <= EPSILON { (self.to, false) } else { (value, true) }
    }

    /// Moves toward `to` from wherever the value is now. `animate` false (Animation effects off) jumps there.
    pub fn retarget(&mut self, to: f32, duration: Duration, animate: bool, now: Instant) {
        self.move_to(to, duration, animate, now, Curve::Decelerate);
    }

    pub fn spring_to(&mut self, to: f32, duration: Duration, animate: bool, now: Instant) {
        self.move_to(to, duration, animate, now, Curve::Spring);
    }

    fn move_to(&mut self, to: f32, duration: Duration, animate: bool, now: Instant, curve: Curve) {
        if !animate || duration.is_zero() {
            *self = Self::at(to, now);
            return;
        }
        if to == self.to {
            return;
        }
        let (current, _) = self.sample(now);
        *self = Self { from: current, to, started: now, duration, curve };
    }

    /// Pushes the value by `by` (kept within `±limit`) and lets it settle back to `rest`: the desktop's directed
    /// workspace hint. A second push mid-flight adds to where the value is, so quick switches back and forth stay
    /// continuous and bounded.
    pub fn kick(&mut self, by: f32, limit: f32, rest: f32, duration: Duration, animate: bool, now: Instant) {
        if !animate || duration.is_zero() {
            *self = Self::at(rest, now);
            return;
        }
        let (current, _) = self.sample(now);
        let from = (current + by).clamp(rest - limit, rest + limit);
        *self = Self { from, to: rest, started: now, duration, curve: Curve::Spring };
    }
}

/// A rectangle (x, y, width, height) whose four edges glide together: the tiling overlay's focus frame and target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlideRect {
    edges: [Glide; 4],
}

impl GlideRect {
    pub fn at(rect: [f32; 4], now: Instant) -> Self {
        Self { edges: rect.map(|value| Glide::at(value, now)) }
    }

    #[cfg(test)]
    pub fn target(&self) -> [f32; 4] {
        self.edges.map(|edge| edge.target())
    }

    pub fn sample(&self, now: Instant) -> ([f32; 4], bool) {
        let mut moving = false;
        let rect = self.edges.map(|edge| {
            let (value, still) = edge.sample(now);
            moving |= still;
            value
        });
        (rect, moving)
    }

    pub fn retarget(&mut self, rect: [f32; 4], duration: Duration, animate: bool, now: Instant) {
        for (edge, value) in self.edges.iter_mut().zip(rect) {
            edge.retarget(value, duration, animate, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn tiny_moves_settle_without_a_frame() {
        let now = Instant::now();
        let mut g = Glide::at(0., now);
        g.retarget(0.0005, WORKSPACE, true, now);
        assert_eq!(g.sample(now), (0.0005, false));
    }

    #[test]
    fn eases_to_its_target_and_then_stops_asking_for_frames() {
        let now = Instant::now();
        let mut glide = Glide::at(0., now);
        assert_eq!(glide.sample(now), (0., false), "a value at rest draws nothing");
        glide.retarget(100., WORKSPACE, true, now);
        assert_eq!(glide.sample(now), (0., true));
        let (half, moving) = glide.sample(now + WORKSPACE / 2);
        assert!(moving && half > 50. && half < 100., "decelerates: past halfway at half time ({half})");
        assert_eq!(glide.sample(now + WORKSPACE), (100., false));
        assert_eq!(glide.sample(now + WORKSPACE * 10), (100., false));
    }

    #[test]
    fn a_new_target_mid_flight_continues_from_the_current_value() {
        let now = Instant::now();
        let mut glide = Glide::at(0., now);
        glide.retarget(100., WORKSPACE, true, now);
        let midway = now + MS(40);
        let (current, _) = glide.sample(midway);
        glide.retarget(200., WORKSPACE, true, midway);
        // No jump back to the old start and no jump ahead to the old target.
        assert_eq!(glide.sample(midway), (current, true));
        // It ends exactly one duration after the last change, not after a queue of motions.
        assert_eq!(glide.sample(midway + WORKSPACE), (200., false));
        // Reversing direction also starts from where it is.
        let back = midway + MS(30);
        let (current, _) = glide.sample(back);
        glide.retarget(0., WORKSPACE, true, back);
        assert_eq!(glide.sample(back).0, current);
    }

    #[test]
    fn retargeting_to_the_same_value_does_not_restart_the_motion() {
        let now = Instant::now();
        let mut glide = Glide::at(0., now);
        glide.retarget(100., WORKSPACE, true, now);
        let later = now + MS(100);
        glide.retarget(100., WORKSPACE, true, later);
        assert_eq!(glide.sample(now + WORKSPACE), (100., false));
    }

    #[test]
    fn with_animation_effects_off_the_state_changes_at_once() {
        let now = Instant::now();
        let mut glide = Glide::at(0., now);
        glide.retarget(100., WORKSPACE, false, now);
        assert_eq!(glide.sample(now), (100., false));
        glide.kick(WORKSPACE_SHIFT, WORKSPACE_SHIFT, 0., WORKSPACE, false, now);
        assert_eq!(glide.sample(now), (0., false));
    }

    #[test]
    fn kicks_are_directed_bounded_and_settle_at_rest() {
        let now = Instant::now();
        let mut glide = Glide::at(0., now);
        glide.kick(WORKSPACE_SHIFT, WORKSPACE_SHIFT, 0., WORKSPACE, true, now);
        assert_eq!(glide.sample(now), (WORKSPACE_SHIFT, true), "content enters from the side it moved to");
        // A quick second switch the same way cannot push it further than the limit.
        let soon = now + MS(10);
        glide.kick(WORKSPACE_SHIFT, WORKSPACE_SHIFT, 0., WORKSPACE, true, soon);
        assert_eq!(glide.sample(soon).0, WORKSPACE_SHIFT);
        // Back the other way: it continues from where it is, crossing over smoothly.
        let back = soon + MS(60);
        let (current, _) = glide.sample(back);
        glide.kick(-WORKSPACE_SHIFT, WORKSPACE_SHIFT, 0., WORKSPACE, true, back);
        assert!((glide.sample(back).0 - (current - WORKSPACE_SHIFT)).abs() < 1e-4);
        assert_eq!(glide.sample(back + WORKSPACE), (0., false));
    }

    #[test]
    fn spring_reverses_at_the_current_position_and_stops_under_epsilon() {
        let now = Instant::now();
        let mut glide = Glide::at(0., now);
        glide.spring_to(24., WORKSPACE, true, now);
        let turn = now + MS(30);
        let current = glide.sample(turn);
        assert!(current.1 && current.0 > 0. && current.0 < 24.);
        glide.spring_to(0., WORKSPACE, true, turn);
        assert_eq!(glide.sample(turn), current);
        assert_eq!(glide.sample(turn + WORKSPACE), (0., false));
        glide.spring_to(EPSILON / 2., WORKSPACE, true, turn + WORKSPACE);
        assert_eq!(glide.sample(turn + WORKSPACE), (EPSILON / 2., false));
    }

    #[test]
    fn rectangles_move_their_edges_together() {
        let now = Instant::now();
        let mut rect = GlideRect::at([0., 0., 100., 100.], now);
        assert!(!rect.sample(now).1);
        rect.retarget([200., 0., 100., 50.], WORKSPACE, true, now);
        let (half, moving) = rect.sample(now + WORKSPACE / 2);
        assert!(moving && half[0] > 0. && half[0] < 200. && half[3] < 100. && half[3] > 50.);
        assert_eq!(half[1], 0., "an edge that does not move stays put");
        assert_eq!(rect.sample(now + WORKSPACE), ([200., 0., 100., 50.], false));
        assert_eq!(rect.target(), [200., 0., 100., 50.]);
    }
}
