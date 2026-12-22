//! When the iPad's picture stops though the PC goes on sending it.

use std::collections::VecDeque;
use std::time::Duration;

use super::Motion;

/// The iPad reports twice a second, so a shorter gap says nothing.
const STOPPED: Duration = Duration::from_millis(1500);
/// Fewer pictures than this may still be on their way.
const UNSHOWN: u64 = 10;
const MINUTE: Duration = Duration::from_secs(60);

/// Counts them. A screen on which nothing moves sends no pictures, so it is
/// never taken for one that stopped.
#[derive(Debug, Default)]
pub struct Stops {
    /// The last progress on the iPad.
    shown: Option<Motion>,
    /// More than a few pictures have been on their way since.
    behind: Option<Duration>,
    /// The stop since the last progress is counted.
    counted: bool,
    /// The iPad has shown new pictures.
    moved: bool,
    at: VecDeque<Duration>,
}

impl Stops {
    /// `motion`: None while no iPad is there to show anything.
    pub fn note(&mut self, now: Duration, motion: Option<Motion>) {
        let Some(motion) = motion else {
            self.shown = None;
            self.behind = None;
            return;
        };
        let last = self
            .shown
            .filter(|last| last.stream == motion.stream && motion.sent >= last.sent);
        if let Some(last) = last.filter(|last| last.shown == motion.shown) {
            if motion.sent - last.sent < UNSHOWN {
                return;
            }
            let since = *self.behind.get_or_insert(now);
            if now.saturating_sub(since) >= STOPPED && !self.counted {
                self.counted = true;
                self.at.push_back(now);
            }
            return;
        }
        self.moved |= last.is_some();
        self.shown = Some(motion);
        self.behind = None;
        self.counted = false;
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn motion(stream: u32, sent: u64, shown: u32) -> Option<Motion> {
        Some(Motion {
            stream,
            sent,
            shown,
        })
    }

    #[test]
    fn a_picture_that_stops_counts_once_until_it_moves_again() {
        let mut stops = Stops::default();
        stops.note(at(0), motion(1, 0, 0));
        stops.note(at(500), motion(1, 30, 30));
        assert!(stops.moved());
        for ms in (1000..6000).step_by(500) {
            stops.note(at(ms), motion(1, ms / 16, 30));
        }
        assert_eq!(stops.last_minute(at(6000)), 1);
        stops.note(at(6000), motion(1, 400, 390));
        for ms in (6500..9000).step_by(500) {
            stops.note(at(ms), motion(1, ms / 10, 390));
        }
        assert_eq!(stops.last_minute(at(9000)), 2);
        assert_eq!(stops.last_minute(at(80_000)), 0, "a minute later");
    }

    #[test]
    fn a_still_screen_a_new_stream_or_no_ipad_is_no_stop() {
        let mut stops = Stops::default();
        // Nothing moves on the PC.
        for ms in (0..5000).step_by(500) {
            stops.note(at(ms), motion(1, 40, 40));
        }
        // Then something does, and the iPad hasn't reported yet.
        stops.note(at(60_000), motion(1, 41, 40));
        stops.note(at(90_000), motion(1, 60, 40));
        stops.note(at(90_500), motion(1, 80, 75));
        assert_eq!(stops.last_minute(at(90_500)), 0);
        // The stream starts over, with counts of its own.
        stops.note(at(91_000), motion(2, 3, 0));
        stops.note(at(91_500), motion(2, 33, 10));
        // The iPad leaves and comes back.
        stops.note(at(92_000), None);
        stops.note(at(99_000), motion(2, 900, 10));
        assert_eq!(stops.last_minute(at(99_000)), 0);
    }
}
