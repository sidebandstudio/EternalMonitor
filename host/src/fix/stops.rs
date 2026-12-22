//! When the iPad's picture stops though the PC goes on sending it.

use std::collections::VecDeque;
use std::time::Duration;

use super::Motion;

/// A shorter gap says nothing.
const STOPPED: Duration = Duration::from_millis(1500);
/// Fewer pictures than this may still be on their way.
const UNSHOWN: u64 = 10;
/// The iPad reports twice a second. One that takes longer than this for each
/// report is in the background or out of reach: that says nothing about the
/// picture.
const QUIET: Duration = Duration::from_secs(1);
/// So many pictures since the last report, and none of them decoded.
const DARK: u32 = 5;
const MINUTE: Duration = Duration::from_secs(60);

/// Counts them. A screen on which nothing moves sends no pictures, so it is
/// never taken for one that stopped.
#[derive(Debug, Default)]
pub struct Stops {
    /// The last report, and when it was first seen.
    heard: Option<(Duration, Motion)>,
    /// The last progress on the iPad.
    shown: Option<Motion>,
    /// More than a few pictures have been on their way since.
    behind: Option<Duration>,
    /// The stop since the last progress is counted.
    counted: bool,
    /// The iPad has shown new pictures.
    moved: bool,
    /// See [`Stops::dark`].
    dark: bool,
    at: VecDeque<Duration>,
}

impl Stops {
    /// `motion`: None while no iPad is there to show anything.
    pub fn note(&mut self, now: Duration, motion: Option<Motion>) {
        let Some(motion) = motion else {
            self.heard = None;
            self.shown = None;
            self.behind = None;
            return;
        };
        let before = self.heard;
        if before.is_some_and(|(_, last)| last.ipad != motion.ipad) {
            *self = Self::default();
        } else if before.is_some_and(|(_, last)| last.reports == motion.reports) {
            // Nothing new was heard.
            return;
        }
        self.heard = Some((now, motion));
        let quiet = before.is_none_or(|(at, last)| {
            now.saturating_sub(at) > QUIET * motion.reports.wrapping_sub(last.reports)
        });
        let last = self
            .shown
            .filter(|last| !quiet && last.stream == motion.stream && motion.sent >= last.sent);
        let Some(last) = last else {
            // It starts, or starts over.
            self.shown = Some(motion);
            self.behind = None;
            self.counted = false;
            return;
        };
        let came = before.map_or(0, |(_, last)| motion.arrived.saturating_sub(last.arrived));
        let dark = !motion.decoding && came >= DARK;
        if motion.arrived != last.arrived && !dark {
            self.moved |= motion.decoding;
            self.shown = Some(motion);
            self.behind = None;
            self.counted = false;
            self.dark = false;
            return;
        }
        if motion.sent - last.sent < UNSHOWN {
            return;
        }
        let since = *self.behind.get_or_insert(now);
        if now.saturating_sub(since) >= STOPPED && !self.counted {
            self.counted = true;
            self.dark = dark;
            self.at.push_back(now);
        }
    }

    pub fn last_minute(&mut self, now: Duration) -> usize {
        while self
            .at
            .front()
            .is_some_and(|at| now.saturating_sub(*at) > MINUTE)
        {
            self.at.pop_front();
        }
        self.at.len()
    }

    /// Whether the iPad showed anything new since the first
    /// [`Stops::note`].
    pub fn moved(&self) -> bool {
        self.moved
    }

    /// The picture is stopped now because the iPad shows none of those that
    /// reach it.
    pub fn dark(&self) -> bool {
        self.dark
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PC that sends 60 pictures a second, and an iPad that reports twice a
    /// second.
    #[derive(Default)]
    struct Watched {
        stops: Stops,
        ms: u64,
        motion: Motion,
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Does {
        Shows,
        Stands,
        /// Every picture arrives and none is decoded.
        Dark,
        /// Nothing comes from it.
        Silent,
        Gone,
    }

    impl Watched {
        fn for_ms(&mut self, ms: u64, does: Does) {
            for _ in 0..ms / 100 {
                self.ms += 100;
                self.motion.sent += 6;
                if self.ms.is_multiple_of(500) && !matches!(does, Does::Silent | Does::Gone) {
                    self.motion.reports += 1;
                    self.motion.decoding = does == Does::Shows;
                    if does != Does::Stands {
                        self.motion.arrived = self.motion.sent as u32;
                    }
                }
                let there = (does != Does::Gone).then_some(self.motion);
                self.stops.note(Duration::from_millis(self.ms), there);
            }
        }

        fn stops(&mut self) -> usize {
            self.stops.last_minute(Duration::from_millis(self.ms))
        }
    }

    #[test]
    fn a_picture_that_stops_counts_once_until_it_moves_again() {
        let mut ipad = Watched::default();
        ipad.for_ms(2000, Does::Shows);
        assert!(ipad.stops.moved());
        ipad.for_ms(6000, Does::Stands);
        assert_eq!(ipad.stops(), 1);
        assert!(!ipad.stops.dark());
        ipad.for_ms(1000, Does::Shows);
        ipad.for_ms(3000, Does::Stands);
        assert_eq!(ipad.stops(), 2);
        ipad.for_ms(80_000, Does::Shows);
        assert_eq!(ipad.stops(), 0, "a minute later");
    }

    #[test]
    fn a_still_screen_a_new_stream_or_no_ipad_is_no_stop() {
        let mut stops = Stops::default();
        let mut reports = 0;
        let mut note = |ms: u64, stream, sent, arrived| {
            reports += 1;
            let motion = Motion {
                stream,
                start: Some(1),
                sent,
                arrived,
                reports,
                decoding: true,
                ipad: 1,
            };
            stops.note(Duration::from_millis(ms), Some(motion));
        };
        // Nothing moves on the PC.
        for ms in (0..60_000).step_by(500) {
            note(ms, 1, 40, 40);
        }
        // Then something does, and the iPad hasn't counted it yet.
        note(60_500, 1, 60, 40);
        note(61_000, 1, 80, 75);
        // The stream starts over, with counts of its own.
        note(61_500, 2, 3, 0);
        note(62_000, 2, 33, 10);
        assert_eq!(stops.last_minute(Duration::from_millis(62_000)), 0);

        let mut ipad = Watched::default();
        ipad.for_ms(2000, Does::Shows);
        ipad.for_ms(7000, Does::Gone);
        ipad.for_ms(500, Does::Stands);
        assert_eq!(ipad.stops(), 0);
    }

    /// An iPad in the background, or on Wi-Fi with a gap: the PC goes on
    /// sending for a while.
    #[test]
    fn an_ipad_that_goes_quiet_is_no_stop() {
        let mut ipad = Watched::default();
        for _ in 0..3 {
            ipad.for_ms(5000, Does::Shows);
            ipad.for_ms(3000, Does::Silent);
            ipad.for_ms(3000, Does::Gone);
            ipad.for_ms(5000, Does::Shows);
            ipad.for_ms(2800, Does::Silent);
        }
        ipad.for_ms(1000, Does::Shows);
        assert_eq!(ipad.stops(), 0);
    }

    /// Every picture arrives, and the iPad stays black.
    #[test]
    fn pictures_that_arrive_and_are_not_shown_are_a_stop() {
        let mut ipad = Watched::default();
        ipad.for_ms(4000, Does::Dark);
        assert_eq!(ipad.stops(), 1);
        assert!(ipad.stops.dark() && !ipad.stops.moved());
        ipad.for_ms(1000, Does::Shows);
        assert!(!ipad.stops.dark() && ipad.stops.moved());
    }

    #[test]
    fn another_ipad_starts_at_zero() {
        let mut ipad = Watched::default();
        ipad.for_ms(2000, Does::Shows);
        ipad.for_ms(3000, Does::Stands);
        assert_eq!(ipad.stops(), 1);
        ipad.motion.ipad += 1;
        ipad.for_ms(500, Does::Shows);
        assert_eq!(ipad.stops(), 0);
    }

    /// The window may look less often than the iPad reports.
    #[test]
    fn a_stop_is_seen_by_who_looks_seldom() {
        let mut stops = Stops::default();
        for second in 0..8u32 {
            let motion = Motion {
                ipad: 1,
                stream: 1,
                start: Some(1),
                reports: second * 2,
                sent: u64::from(second) * 60,
                arrived: 100,
                decoding: false,
            };
            stops.note(Duration::from_secs(second.into()), Some(motion));
        }
        assert_eq!(stops.last_minute(Duration::from_secs(8)), 1);
    }
}
