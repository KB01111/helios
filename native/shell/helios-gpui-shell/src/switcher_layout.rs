//! Pure switcher layout and presentation policy (no GPUI or Windows handles).
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

pub const SLOT: f32 = 112.;
pub const REVEAL_DELAY: Duration = Duration::from_millis(48);
pub const ENTER: Duration = Duration::from_millis(105);
pub const REMOVE: Duration = Duration::from_millis(85);
pub const SELECTION: Duration = Duration::from_millis(115);
pub const SCROLL: Duration = Duration::from_millis(145);
const GAP: f32 = 12.;
const MARGIN: f32 = 24.;
const MIN_TITLE: f32 = 34.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub title_height: f32,
}
impl Preview {
    pub fn image_height(self) -> f32 {
        self.height - self.title_height
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub row_top: f32,
    pub preview: Option<Preview>,
}

pub fn layout(viewport_width: f32, viewport_height: f32, row_height: f32, title_size: f32) -> Layout {
    let width = (viewport_width - 2. * MARGIN).min(440.);
    let height = (viewport_height - row_height - GAP - 2. * MARGIN).min(266.);
    let title_height = (title_size * 1.3 + 18.).max(MIN_TITLE).ceil();
    if width < 240. || height < 150. || height - title_height < 100. {
        return Layout { row_top: (viewport_height - row_height) / 2., preview: None };
    }
    let top = (viewport_height - row_height - GAP - height) / 2.;
    Layout {
        row_top: top + height + GAP,
        preview: Some(Preview { left: (viewport_width - width) / 2., top, width, height, title_height }),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissedRelease {
    Commit,
    Cancel,
}

/// Consume only the matching gesture. Once Alt is up, loss of input ownership
/// still ends it, but must never activate the selected app.
pub fn take_missed_release(
    active: &AtomicU64,
    requested: u64,
    alt_down: bool,
    owns_input: impl FnOnce() -> bool,
) -> Option<MissedRelease> {
    if requested == 0 || alt_down || active.compare_exchange(requested, 0, SeqCst, SeqCst).is_err() {
        return None;
    }
    Some(if owns_input() { MissedRelease::Commit } else { MissedRelease::Cancel })
}

/// Only an unchanged, known source can justify an unconfirmed-switch notice.
/// A matching target root owner is success even if its WinEvent was delayed.
pub fn activation_unconfirmed(
    source: Option<(isize, u32)>,
    target: (isize, u32),
    foreground: Option<(isize, u32)>,
    foreground_changed: bool,
) -> bool {
    !foreground_changed && source.is_some() && foreground == source && foreground != Some(target)
}

pub fn should_animate_exit(commit: bool, displayed: bool, animations: bool) -> bool {
    !commit && displayed && animations
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn layout_is_centered_and_never_extends_beyond_usable_display() {
        for (w, h) in [(1920., 1080.), (1280., 720.), (853., 480.), (390., 420.)] {
            let result = layout(w, h, 100., 14.);
            let preview = result.preview.unwrap();
            assert!(preview.left >= MARGIN && preview.top >= MARGIN);
            assert!(preview.left + preview.width <= w - MARGIN);
            assert!(result.row_top + 100. <= h - MARGIN);
            assert!(result.row_top >= preview.top + preview.height + GAP);
            assert!(preview.image_height() > 0.);
        }
    }
    #[test]
    fn compact_displays_fall_back_to_row_without_clipped_preview() {
        assert_eq!(layout(250., 320., 100., 14.), Layout { row_top: 110., preview: None });
        assert!(layout(600., 290., 100., 14.).preview.is_none());
    }
    #[test]
    fn large_text_reserves_room_separately_from_native_thumbnail() {
        let preview = layout(1280., 720., 155., 55.).preview.unwrap();
        assert!(preview.title_height >= 55. * 1.3 + 18.);
        assert!(preview.image_height() >= 100.);
        assert!(layout(600., 380., 155., 55.).preview.is_none());
    }

    #[test]
    fn missed_release_ignores_stale_tokens_and_held_alt() {
        let active = AtomicU64::new(4);
        assert_eq!(take_missed_release(&active, 3, false, || panic!("stale gesture must not query ownership")), None);
        assert_eq!(take_missed_release(&active, 4, true, || panic!("held Alt must not query ownership")), None);
        assert_eq!(take_missed_release(&active, 0, false, || panic!("zero token must not query ownership")), None);
        assert_eq!(active.load(SeqCst), 4);
    }

    #[test]
    fn missed_release_consumes_the_current_gesture_once() {
        let active = AtomicU64::new(4);
        assert_eq!(
            take_missed_release(&active, 4, false, || {
                assert_eq!(active.load(SeqCst), 0);
                true
            }),
            Some(MissedRelease::Commit)
        );
        assert_eq!(active.load(SeqCst), 0);
        active.store(5, SeqCst);
        assert_eq!(
            take_missed_release(&active, 4, false, || panic!("replaced gesture must not query ownership")),
            None
        );
        assert_eq!(active.load(SeqCst), 5);
    }

    #[test]
    fn missed_release_cancels_when_input_ownership_is_lost() {
        let active = AtomicU64::new(4);
        assert_eq!(
            take_missed_release(&active, 4, false, || {
                assert_eq!(active.load(SeqCst), 0);
                false
            }),
            Some(MissedRelease::Cancel)
        );
        assert_eq!(active.load(SeqCst), 0);
        assert_eq!(
            take_missed_release(&active, 4, false, || panic!("consumed gesture must not query ownership")),
            None
        );
    }

    #[test]
    fn activation_notice_requires_the_unchanged_source_and_a_different_target() {
        let source = Some((10, 100));
        let target = (20, 200);
        assert!(activation_unconfirmed(source, target, source, false));
        // A live target, including an owned foreground dialog identified by its root owner, is success.
        assert!(!activation_unconfirmed(source, target, Some(target), false));
        // Other user focus, a recycled HWND, an unqueryable foreground, or an observed focus change is inconclusive.
        assert!(!activation_unconfirmed(source, target, Some((30, 200)), false));
        assert!(!activation_unconfirmed(source, target, Some((10, 999)), false));
        assert!(!activation_unconfirmed(source, target, None, false));
        assert!(!activation_unconfirmed(source, target, source, true));
        assert!(!activation_unconfirmed(None, target, None, false));
        assert!(!activation_unconfirmed(source, (10, 100), source, false));
    }

    #[test]
    fn rapid_selection_retargets_without_jumps_at_240hz() {
        use std::time::Instant;
        let now = Instant::now();
        let mut spring = crate::glide::SpringChannel::at(0.0, now);
        for n in 0..10 {
            let time = now + Duration::from_secs_f64(n as f64 / 240.);
            let before = spring.sample(time).0;
            spring.retarget(if n % 2 == 0 { SLOT } else { 0. }, SELECTION, true, time);
            assert!((spring.sample(time).0 - before).abs() < 0.001);
        }
        assert_eq!(spring.sample(now + Duration::from_secs(1)), (0., false));
    }

    #[test]
    fn committing_never_animates_over_the_new_foreground_window() {
        assert!(!should_animate_exit(true, true, true));
        assert!(should_animate_exit(false, true, true));
        assert!(!should_animate_exit(false, false, true));
        assert!(!should_animate_exit(false, true, false));
    }
}
