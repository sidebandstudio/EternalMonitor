//! How long the pictures wait on their way over Wi-Fi.
//!
//! Wi-Fi that carries less than the PC sends loses nothing at first: the
//! pictures wait in its queue, each longer than the one before. The iPad's
//! reports name the newest picture that has begun to arrive, and the PC knows
//! when it sent the one after it, so this needs no clock but the PC's own.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// More than two seconds at 120 pictures a second.
const PICTURES: usize = 256;

#[derive(Default)]
pub struct OnTheWay {
    epoch: u32,
    /// The number of each picture not known to have begun to arrive, and
    /// when its first fragment went out.
    sent: VecDeque<(u32, Instant)>,
    /// The shortest round trip the iPad measured in this session.
    round_trip: Option<Duration>,
}

impl OnTheWay {
    pub fn sent(&mut self, epoch: u32, seq: u32, now: Instant) {
        if epoch != self.epoch {
            self.epoch = epoch;
            self.sent.clear();
        }
        if self.sent.len() == PICTURES {
            self.sent.pop_front();
        }
        self.sent.push_back((seq, now));
    }

    /// How long the oldest picture that has not begun to arrive waits, beyond
    /// the way itself, by a report that came at `now`.
    pub fn reported(
        &mut self,
        epoch: u32,
        highest_seq: u32,
        round_trip: Duration,
        now: Instant,
    ) -> Duration {
        if epoch != self.epoch {
            return Duration::ZERO;
        }
        while self
            .sent
            .front()
            .is_some_and(|(seq, _)| highest_seq.wrapping_sub(*seq) < u32::MAX / 2)
        {
            self.sent.pop_front();
        }
        if !round_trip.is_zero() {
            self.round_trip = Some(self.round_trip.map_or(round_trip, |r| r.min(round_trip)));
        }
        self.sent.front().map_or(Duration::ZERO, |(_, sent)| {
            now.saturating_duration_since(*sent)
                .saturating_sub(self.round_trip.unwrap_or_default())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_picture_waits_from_when_it_was_sent_until_it_begins_to_arrive() {
        let (mut way, start) = (OnTheWay::default(), Instant::now());
        for seq in 1..=60 {
            way.sent(7, seq, start + MS * 16 * seq);
        }
        let now = start + MS * 16 * 60;
        // Everything has begun to arrive.
        assert_eq!(way.reported(7, 60, MS * 3, now), Duration::ZERO);
        for seq in 61..=90 {
            way.sent(7, seq, start + MS * 16 * seq);
        }
        // 71 went out 19 pictures ago, and the way takes 3 ms.
        let now = start + MS * 16 * 90;
        assert_eq!(way.reported(7, 70, MS * 3, now), MS * (19 * 16 - 3));
        // The shortest round trip counts: a full queue lengthens the others.
        assert_eq!(way.reported(7, 70, MS * 200, now), MS * (19 * 16 - 3));
        // A report about another stream says nothing about this one.
        assert_eq!(way.reported(6, 1, MS * 3, now), Duration::ZERO);
        way.sent(8, 1, now);
        assert_eq!(way.reported(8, 0, MS * 3, now + MS * 10), MS * 7);
    }

    #[test]
    fn an_ipad_far_away_waits_no_longer_than_its_round_trip() {
        let (mut way, start) = (OnTheWay::default(), Instant::now());
        for seq in 1..=600u32 {
            let now = start + MS * 16 * seq;
            way.sent(1, seq, now);
            // 150 ms there and back: about ten pictures are on their way.
            let waits = way.reported(1, seq.saturating_sub(10), MS * 150, now);
            assert!(waits <= MS * 16, "{seq}: {waits:?}");
        }
    }

    #[test]
    fn numbers_that_start_again_and_an_ipad_that_never_reports() {
        let (mut way, now) = (OnTheWay::default(), Instant::now());
        way.sent(1, u32::MAX, now);
        way.sent(1, 0, now);
        way.sent(1, 1, now);
        assert_eq!(way.reported(1, 0, Duration::ZERO, now + MS * 50), MS * 50);
        assert_eq!(way.reported(1, 1, Duration::ZERO, now), Duration::ZERO);
        for seq in 2..2000 {
            way.sent(1, seq, now);
        }
        assert_eq!(way.sent.len(), PICTURES);
    }
}
