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
pub const SNAPPY_SPRING: Duration = Duration::from_millis(160);
pub const SPATIAL_SPRING: Duration = Duration::from_millis(205);
pub const TACTILE_PRESS: Duration = Duration::from_millis(100);
pub const WORKSPACE: Duration = SNAPPY_SPRING;

/// All channels use one clock, gate and resting representation.
pub type SpringChannel = Channel<true>;
pub type EaseChannel = Channel<false>;
/// Existing mixed-curve callers opt into a spring with `spring_to`.
pub type Glide = EaseChannel;
pub type RectSpring = GlideRect;

pub fn stagger(index: usize, count: usize) -> Duration {
    let last = count.saturating_sub(1);
    Duration::from_millis((index.min(last) * 4).min(24 * index.min(last) / last.max(1)) as u64)
}
pub fn exit_duration(enter: Duration) -> Duration {
    enter.mul_f32(0.75)
}

/// How far the desktop's content travels when a workspace changes, in logical pixels.
pub const WORKSPACE_SHIFT: f32 = 20.;

/// Cubic deceleration for tracking and a critically damped spring for settling.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Curve {
    Decelerate,
    Spring,
    Follow,
    Panel,
}

const EPSILON: f32 = 0.001;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Channel<const SPRING: bool> {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
    velocity: f32,
    curve: Curve,
}

impl<const SPRING: bool> Channel<SPRING> {
    /// A value at rest.
    pub fn at(value: f32, now: Instant) -> Self {
        Self { from: value, to: value, started: now, duration: Duration::ZERO, velocity: 0., curve: Curve::Decelerate }
    }

    #[cfg(test)]
    pub fn target(&self) -> f32 {
        self.to
    }

    /// The value at `now`, and whether it is still moving (the caller should draw another frame).
    pub fn sample(&self, now: Instant) -> (f32, bool) {
        let (position, _, active) = self.state(now);
        (position, active)
    }

    pub fn settle(&mut self, now: Instant) {
        *self = Self::at(self.to, now);
    }

    pub fn velocity(&self, now: Instant) -> f32 {
        self.state(now).1
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.state(now).2
    }

    /// Critical damping, unit mass. Velocity is in logical units per second.
    /// Solve from the original conditions, independent of display cadence.
    fn state(&self, now: Instant) -> (f32, f32, bool) {
        let elapsed = now.saturating_duration_since(self.started).as_secs_f32();
        let duration = self.duration.as_secs_f32();
        if duration == 0. || (self.from == self.to && self.velocity == 0.) {
            return (self.to, 0., false);
        }
        let delta = self.from - self.to;
        let (offset, velocity, remaining) = match self.curve {
            Curve::Spring => {
                let omega = 10. / duration;
                let b = self.velocity + omega * delta;
                let decay = (-omega * elapsed).exp();
                ((delta + b * elapsed) * decay, (self.velocity - omega * b * elapsed) * decay, None)
            }
            // Smooth 0.7.1, normal speed. Solve the underdamped oscillator
            // from the last position and velocity, independent of frame rate.
            Curve::Follow | Curve::Panel => {
                let (omega, damping): (f32, f32) = if self.curve == Curve::Follow { (22., 0.82) } else { (15., 0.78) };
                let decay = damping * omega;
                let frequency = omega * (1. - damping * damping).sqrt();
                let (sin, cos) = (frequency * elapsed).sin_cos();
                let envelope = (-decay * elapsed).exp();
                let b = (self.velocity + decay * delta) / frequency;
                let pos = delta * cos + b * sin;
                // Both amplitude bounds shrink with time, even near a zero crossing.
                let speed = self.velocity.hypot(-frequency * delta - decay * b);
                (
                    envelope * pos,
                    envelope * (frequency * (b * cos - delta * sin) - decay * pos),
                    Some((envelope * delta.hypot(b), envelope * speed)),
                )
            }
            Curve::Decelerate => {
                let left = (1. - elapsed / duration).max(0.);
                (delta * left.powi(3), -3. * delta * left * left / duration, None)
            }
        };
        // Relative tolerances keep large distances and tiny normalized channels on the same clock.
        let scale = delta.abs().max(1.);
        // Keep the velocity tolerance relative to travel, but never snap
        // more than a quarter of a logical pixel even on a multi-monitor move.
        let (error, speed) = remaining.unwrap_or((offset.abs(), velocity.abs()));
        if error <= (EPSILON * scale).min(0.25) && speed <= 0.06 * scale {
            (self.to, 0., false)
        } else {
            (if elapsed == 0. { self.from } else { self.to + offset }, velocity, true)
        }
    }

    pub fn retarget_with_velocity(&mut self, to: f32, velocity: f32, duration: Duration, animate: bool, now: Instant) {
        let from = self.sample(now).0;
        *self = if animate && !duration.is_zero() {
            Self { from, to, started: now, duration, velocity, curve: Curve::Spring }
        } else {
            Self::at(to, now)
        };
    }

    /// Moves toward `to` from wherever the value is now. `animate` false (Animation effects off) jumps there.
    pub fn retarget(&mut self, to: f32, duration: Duration, animate: bool, now: Instant) {
        self.move_to(to, duration, animate, now, if SPRING { Curve::Spring } else { Curve::Decelerate });
    }

    pub fn spring_to(&mut self, to: f32, duration: Duration, animate: bool, now: Instant) {
        self.move_to(to, duration, animate, now, Curve::Spring);
    }

    pub fn follow(&mut self, to: f32, animate: bool, now: Instant) {
        self.move_to(to, SNAPPY_SPRING, animate, now, Curve::Follow);
    }

    pub fn panel(&mut self, to: f32, animate: bool, now: Instant) {
        self.move_to(to, SPATIAL_SPRING, animate, now, Curve::Panel);
    }

    fn move_to(&mut self, to: f32, duration: Duration, animate: bool, now: Instant, curve: Curve) {
        if !animate || duration.is_zero() {
            *self = Self::at(to, now);
            return;
        }
        if to == self.to {
            return;
        }
        let (from, velocity, _) = self.state(now);
        *self = Self {
            from,
            to,
            started: now,
            duration,
            curve,
            velocity: if curve != Curve::Decelerate { velocity } else { 0. },
        };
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
        *self = Self { from, to: rest, started: now, duration, velocity: self.state(now).1, curve: Curve::Spring };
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

    pub fn settle(&mut self, now: Instant) {
        for edge in &mut self.edges {
            edge.settle(now);
        }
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

    pub fn follow(&mut self, rect: [f32; 4], animate: bool, now: Instant) {
        for (edge, value) in self.edges.iter_mut().zip(rect) {
            edge.follow(value, animate, now);
        }
    }

    pub fn retarget(&mut self, rect: [f32; 4], duration: Duration, animate: bool, now: Instant) {
        for (edge, value) in self.edges.iter_mut().zip(rect) {
            edge.spring_to(value, duration, animate, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    #[test]
    fn spring_cadence_does_not_change_position_or_restart_a_settled_channel() {
        let start = Instant::now();
        for hz in [60, 90, 120, 144, 165, 240] {
            for duration in [SNAPPY_SPRING, SPATIAL_SPRING, TACTILE_PRESS] {
                let mut g = SpringChannel::at(0., start);
                g.retarget(3000., duration, true, start);
                let mut previous = 0.;
                for frame in 0..=hz / 2 {
                    let t = start + Duration::from_secs_f64(frame as f64 / hz as f64);
                    let (x, moving) = g.sample(t);
                    assert!((previous..=3000.).contains(&x));
                    if !moving {
                        assert_eq!(x, 3000.);
                    }
                    previous = x;
                }
                assert_eq!(previous, 3000.);
                assert!(!g.is_active(start + MS(500)));
                g.retarget(10., duration, false, start);
                assert_eq!(g.sample(start), (10., false));
            }
        }
    }

    #[test]
    fn smooth_follow_and_panel_have_distinct_peaks_and_settle() {
        let now = Instant::now();
        let mut g = Glide::at(0., now);
        g.follow(1., true, now);
        assert!((1.010..1.012).contains(&g.sample(now + MS(250)).0));
        let turn = now + MS(100);
        let before = g.state(turn);
        g.panel(0., true, turn);
        let after = g.state(turn);
        assert_eq!(before.0, after.0);
        assert!((before.1 - after.1).abs() < 0.001);
        assert_eq!(g.sample(now + MS(1100)), (0., false));
        let mut g = Glide::at(0., now);
        g.panel(1., true, now);
        assert!((1.019..1.021).contains(&g.sample(now + MS(335)).0));
        g.follow(0., false, now);
        assert_eq!(g.sample(now), (0., false));
    }

    #[test]
    fn panel_stays_settled_after_returning_to_rest() {
        let now = Instant::now();
        let mut g = Glide::at(1.1, now);
        g.panel(1., true, now);
        let mut settled = false;
        for ms in 0..=1000 {
            let sample = g.sample(now + MS(ms));
            if settled {
                assert_eq!(sample, (1., false), "restarted at {ms} ms");
            }
            settled |= !sample.1;
        }
        assert!(settled);
    }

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

    #[test]
    fn reversals_keep_momentum_and_quick_tabs_land() {
        let mut now = Instant::now();
        let mut g = SpringChannel::at(0., now);
        for index in [1, 2, 3, 2, 4, 0, 1, 5, 4] {
            let before = g.state(now);
            g.retarget(index as f32, SNAPPY_SPRING, true, now);
            let after = g.state(now);
            assert_eq!((after.0, after.1), (before.0, before.1));
            now += MS(22);
        }
        assert_eq!(g.sample(now + MS(250)), (4., false));
    }

    #[test]
    fn repeated_layout_passes_at_240_hz_do_not_wake_settled_rectangles() {
        let start = Instant::now();
        let target = [16., 40., 256., 120.];
        let mut rect = RectSpring::at([0.; 4], start);
        rect.retarget(target, SPATIAL_SPRING, true, start);
        for frame in 240..480 {
            let time = start + Duration::from_secs_f64(f64::from(frame) / 240.);
            rect.retarget(target, SPATIAL_SPRING, true, time);
            assert_eq!(rect.sample(time), (target, false));
        }
    }

    #[test]
    fn presets_sleep_and_disabled_handoffs_snap() {
        let now = Instant::now();
        for duration in [SNAPPY_SPRING, SPATIAL_SPRING, TACTILE_PRESS, exit_duration(MS(120))] {
            let mut g = EaseChannel::at(0., now);
            g.retarget(1., duration, true, now);
            let mut previous = 0.;
            for ms in 0..300 {
                let v = g.sample(now + MS(ms)).0;
                assert!((previous..=1.).contains(&v));
                previous = v;
            }
            assert!(!g.is_active(now + MS(300)));
            g.retarget_with_velocity(20., -1500., duration, true, now);
            assert_eq!(g.state(now).1, -1500.);
            assert_eq!(g.sample(now + MS(400)), (20., false));
            g.retarget_with_velocity(0., 100., duration, false, now);
            assert_eq!(g.sample(now), (0., false));
        }
        assert_eq!(stagger(999, 1000), MS(24));
        assert_eq!(stagger(0, 0), Duration::ZERO);
    }
}
