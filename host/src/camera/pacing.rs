//! Present early frames on a 30 Hz clock rather than in network bursts.
//! The service keeps only its latest complete picture. No synthetic repeats.
use eternal_wire::camera::feed::FRAMES_PER_SECOND;
use std::time::{Duration, Instant};

const PERIOD: Duration = Duration::from_nanos(1_000_000_000 / FRAMES_PER_SECOND as u64);
// Aim for 12 ms of slack. Never hold even a very early arrival a full frame.
const SLACK: Duration = Duration::from_millis(12);
const MAX_HOLD: Duration = Duration::from_millis(24);

#[derive(Default)]
pub(super) struct Pacer {
    last: Option<Instant>,
    pub(super) due: Option<Instant>,
}

impl Pacer {
    pub(super) fn ready(&mut self, now: Instant) {
        // A newer picture replaces a waiting picture without moving the
        // deadline. Otherwise a burst could indefinitely postpone delivery.
        if self.due.is_some() {
            return;
        }
        let Some(last) = self.last else {
            self.due = Some(now);
            return;
        };
        let expected = last + PERIOD;
        // Follow slow clock drift without following each packet's jitter.
        // Late arrivals (including a slower camera in low light) go straight
        // through and anchor a fresh schedule instead of racing to catch up.
        let hold = expected.saturating_duration_since(now);
        self.due = Some(if hold.is_zero() {
            now
        } else {
            now + ((hold * 15 + SLACK) / 16).min(MAX_HOLD)
        });
    }

    pub(super) fn take(&mut self, now: Instant) -> bool {
        let Some(due) = self.due.take_if(|due| *due <= now) else {
            return false;
        };
        // Don't accumulate timer rounding, or make up a missed deadline
        // with two pictures almost at once after the worker was stalled.
        self.last = Some(due.max(now - (PERIOD - MAX_HOLD)));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smooths_alternating_arrivals_without_drifting_or_repeating() {
        let mut pace = Pacer::default();
        let start = Instant::now();
        let mut last = start;
        for i in 0..300 {
            let extra = if i % 2 == 0 { 0 } else { 10 };
            let at = start + PERIOD * i + Duration::from_millis(extra);
            pace.ready(at);
            let due = pace.due.unwrap();
            assert!((at..=at + MAX_HOLD).contains(&due));
            if i > 50 {
                assert!((due - last).abs_diff(PERIOD) < Duration::from_millis(1));
            }
            assert!(!pace.take(due - Duration::from_micros(1)));
            assert!(pace.take(due));
            assert!(!pace.take(due));
            last = due;
        }
    }

    #[test]
    fn first_frame_and_low_light_frames_are_immediate() {
        let start = Instant::now();
        let mut pace = Pacer::default();
        for ms in [0, 67, 134, 234, 501] {
            let now = start + Duration::from_millis(ms);
            pace.ready(now);
            assert!(pace.take(now));
        }
    }

    #[test]
    fn a_burst_cannot_postpone_delivery_or_build_up_a_queue() {
        let now = Instant::now();
        let mut pace = Pacer::default();
        pace.ready(now);
        assert!(pace.take(now));
        for ms in [1, 2, 6, 12, 20] {
            pace.ready(now + Duration::from_millis(ms));
            assert_eq!(pace.due, Some(now + Duration::from_millis(1) + MAX_HOLD));
        }
        let resumed = now + Duration::from_millis(85);
        assert!(pace.take(resumed));
        pace.ready(resumed);
        assert!(!pace.take(resumed));
        assert!(pace.take(resumed + MAX_HOLD));
    }
}
