//! Edge swipes on a touch screen: a finger that starts at the left edge and slides in opens Quick Access, from the
//! right edge the Control Center, and from the top the notifications. The full-screen shell turns Windows' own edge
//! swipes off for its window (Windows still keeps them for every other app), so these reach it.

/// How close to the edge a swipe must start, in pixels.
const EDGE: f32 = 24.;
/// How far it must travel inward.
const TRAVEL: f32 = 72.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
}

/// The edge a touch at `(x, y)` in a `width`×`height` window starts a swipe from, if any.
pub fn start(x: f32, y: f32, width: f32, height: f32) -> Option<Edge> {
    if x <= EDGE {
        Some(Edge::Left)
    } else if x >= width - EDGE {
        Some(Edge::Right)
    } else if y <= EDGE && y < height {
        Some(Edge::Top)
    } else {
        None
    }
}

/// A swipe from `edge` that went from `from` to `to` counts: far enough inward, and more inward than sideways.
pub fn completes(edge: Edge, from: (f32, f32), to: (f32, f32)) -> bool {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let (inward, sideways) = match edge {
        Edge::Left => (dx, dy.abs()),
        Edge::Right => (-dx, dy.abs()),
        Edge::Top => (dy, dx.abs()),
    };
    inward >= TRAVEL && inward > 1.5 * sideways
}

/// Only the last two physical scan lines of the primary monitor reveal the dock.
pub fn bottom_touch(x: i32, y: i32, width: i32, height: i32) -> bool {
    (0..width).contains(&x) && (height - 2..height).contains(&y)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reveal_strip_excludes_adjacent_monitors() {
        assert!(bottom_touch(10, 1078, 1920, 1080));
        assert!(bottom_touch(1919, 1079, 1920, 1080));
        for (x, y) in [(0, 1077), (0, 1080), (-1, 1079), (1920, 1079)] {
            assert!(!bottom_touch(x, y, 1920, 1080));
        }
    }

    #[test]
    fn swipes_start_at_the_edges_and_must_travel_inward() {
        assert_eq!(start(4., 500., 1920., 1080.), Some(Edge::Left));
        assert_eq!(start(1910., 500., 1920., 1080.), Some(Edge::Right));
        assert_eq!(start(900., 3., 1920., 1080.), Some(Edge::Top));
        assert_eq!(start(900., 500., 1920., 1080.), None);
        assert!(completes(Edge::Left, (2., 500.), (120., 530.)));
        assert!(!completes(Edge::Left, (2., 500.), (50., 500.)), "too short");
        assert!(!completes(Edge::Left, (2., 500.), (100., 700.)), "mostly sideways");
        assert!(completes(Edge::Right, (1915., 400.), (1780., 410.)));
        assert!(!completes(Edge::Right, (1915., 400.), (1990., 400.)), "outward");
        assert!(completes(Edge::Top, (900., 2.), (905., 150.)));
    }
}
