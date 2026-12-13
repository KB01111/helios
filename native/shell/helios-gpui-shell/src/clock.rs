//! Time-of-day rules for the hero clock and the Good night card. Pure, so they are tested without a clock.

/// Minutes since midnight, local time.
pub type Minute = u32;
pub const DAY: Minute = 24 * 60;

pub fn minute_of_day(hour: u32, minute: u32) -> Minute {
    (hour % 24) * 60 + minute % 60
}

/// Current month laid out Monday first, as seven equal columns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Month {
    pub year: u16,
    pub month: u16,
    pub today: u16,
    pub first: u16,
    pub days: u16,
}

impl Month {
    pub fn new(year: u16, month: u16, today: u16, sunday_based_weekday: u16) -> Self {
        let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let days = match month {
            2 if leap => 29,
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let first = (sunday_based_weekday + 35 - today) % 7;
        Self { year, month, today, first, days }
    }

    pub fn weeks(self) -> u16 {
        (self.first + self.days).div_ceil(7)
    }
}

/// The eyebrow above the hero clock.
pub fn eyebrow(now: Minute) -> &'static str {
    match now / 60 {
        0..=4 => "WORKING LATE",
        5..=11 => "GOOD MORNING",
        12..=16 => "GOOD AFTERNOON",
        17..=20 => "GOOD EVENING",
        _ => "WINDING DOWN",
    }
}

/// `2:01`, `14:05`, or `2:05` in 12-hour locales. No leading zero on the hour, as on a wall clock.
pub fn format_clock(now: Minute, twenty_four_hour: bool) -> String {
    let (hour, minute) = (now / 60, now % 60);
    let hour = if twenty_four_hour {
        hour
    } else {
        match hour % 12 {
            0 => 12,
            h => h,
        }
    };
    format!("{hour}:{minute:02}")
}

/// `HH:MM` for the timeline labels and the wake pill.
pub fn format_hhmm(time: Minute) -> String {
    format!("{:02}:{:02}", (time / 60) % 24, time % 60)
}

/// `4 h 58 min`, `45 min`, `7 h`.
pub fn format_duration(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

pub fn parse_hhmm(text: &str) -> Option<Minute> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then(|| h * 60 + m)
}

/// The night the Good night card covers: from bedtime, across midnight, to the wake time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleepWindow {
    pub bedtime: Minute,
    pub wake: Minute,
    /// The card stops showing at this time (it would only nag after the alarm).
    pub hide_after: Minute,
}

impl Default for SleepWindow {
    fn default() -> Self {
        Self { bedtime: 21 * 60, wake: 7 * 60, hide_after: 5 * 60 }
    }
}

impl SleepWindow {
    fn since_bedtime(&self, now: Minute) -> Minute {
        (now + DAY - self.bedtime) % DAY
    }

    fn span(&self) -> Minute {
        match (self.wake + DAY - self.bedtime) % DAY {
            0 => DAY,
            span => span,
        }
    }

    /// Whether the card shows now: from bedtime until `hide_after`.
    pub fn is_night(&self, now: Minute) -> bool {
        self.since_bedtime(now) < (self.hide_after + DAY - self.bedtime) % DAY
    }

    /// Minutes of sleep left if you go to bed now.
    pub fn remaining(&self, now: Minute) -> Minute {
        self.span().saturating_sub(self.since_bedtime(now))
    }

    /// Where `now` sits on the bedtime-to-wake timeline, 0–1.
    pub fn progress(&self, now: Minute) -> f32 {
        (self.since_bedtime(now) as f32 / self.span() as f32).clamp(0.0, 1.0)
    }

    pub fn headline(&self, now: Minute) -> &'static str {
        if now >= self.bedtime { "It's getting late" } else { "It's past midnight" }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eyebrows_follow_the_day() {
        assert_eq!(eyebrow(minute_of_day(2, 1)), "WORKING LATE");
        assert_eq!(eyebrow(minute_of_day(9, 0)), "GOOD MORNING");
        assert_eq!(eyebrow(minute_of_day(13, 0)), "GOOD AFTERNOON");
        assert_eq!(eyebrow(minute_of_day(18, 0)), "GOOD EVENING");
        assert_eq!(eyebrow(minute_of_day(22, 30)), "WINDING DOWN");
    }

    #[test]
    fn formats_the_wall_clock() {
        assert_eq!(format_clock(minute_of_day(2, 1), true), "2:01");
        assert_eq!(format_clock(minute_of_day(14, 5), true), "14:05");
        assert_eq!(format_clock(minute_of_day(14, 5), false), "2:05");
        assert_eq!(format_clock(minute_of_day(0, 0), false), "12:00");
        assert_eq!(format_hhmm(minute_of_day(7, 0)), "07:00");
    }

    #[test]
    fn matches_the_spec_example_at_2_02() {
        let night = SleepWindow::default();
        let now = minute_of_day(2, 2);
        assert!(night.is_night(now));
        assert_eq!(format_duration(night.remaining(now)), "4 h 58 min");
        assert_eq!(night.headline(now), "It's past midnight");
        assert!((night.progress(now) - (5.0 * 60.0 + 2.0) / 600.0).abs() < 1e-6);
    }

    #[test]
    fn the_card_shows_from_bedtime_to_five() {
        let night = SleepWindow::default();
        assert!(!night.is_night(minute_of_day(20, 59)));
        assert!(night.is_night(minute_of_day(21, 0)));
        assert!(night.is_night(minute_of_day(23, 0)));
        assert_eq!(night.headline(minute_of_day(23, 0)), "It's getting late");
        assert!(night.is_night(minute_of_day(4, 59)));
        assert!(!night.is_night(minute_of_day(5, 0)));
        assert!(!night.is_night(minute_of_day(12, 0)));
    }

    #[test]
    fn remaining_and_progress_stay_in_range() {
        let night = SleepWindow::default();
        assert_eq!(night.remaining(minute_of_day(21, 0)), 600);
        assert_eq!(night.progress(minute_of_day(21, 0)), 0.0);
        // After the wake time nothing is left, and the thumb parks at the end.
        assert_eq!(night.remaining(minute_of_day(8, 0)), 0);
        assert_eq!(night.progress(minute_of_day(8, 0)), 1.0);
    }

    #[test]
    fn formats_durations_and_parses_times() {
        assert_eq!(format_duration(45), "45 min");
        assert_eq!(format_duration(420), "7 h");
        assert_eq!(parse_hhmm("07:00"), Some(420));
        assert_eq!(parse_hhmm("24:00"), None);
        assert_eq!(parse_hhmm("65535:00"), None);
        assert_eq!(parse_hhmm("23:60"), None);
        assert_eq!(parse_hhmm("7"), None);
    }
}

#[cfg(test)]
mod calendar_tests {
    use super::Month;

    #[test]
    fn aligns_monday_first_and_handles_century_leap_years() {
        let dec = Month::new(2026, 12, 13, 0);
        assert_eq!((dec.first, dec.weeks()), (1, 5));
        assert_eq!(Month::new(2021, 2, 1, 1).weeks(), 4);
        assert_eq!(Month::new(2026, 3, 31, 2).weeks(), 6);
        assert_eq!(Month::new(2000, 2, 29, 2).days, 29);
        assert_eq!(Month::new(2100, 2, 1, 1).days, 28);
    }
}
