//! How long the pictures wait on their way over Wi-Fi.
//!
//! Wi-Fi that carries less than the PC sends loses nothing at first: the
//! pictures wait in its queue, each longer than the one before. The iPad's
//! reports name the newest picture that has begun to arrive, and the PC knows
//! when it sent the one after it, so this needs no clock but the PC's own.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use super::session::REPORT_INTERVAL_MS;

/// More than two seconds at 120 pictures a second.
const PICTURES: usize = 256;
const BEAT: Duration = Duration::from_millis(REPORT_INTERVAL_MS as u64);
/// A report that comes this much too soon for a beat still counts for it, so
/// one after a lost report is not taken for a late one.
const TOO_SOON: Duration = Duration::from_millis(100);
/// Without a report for this long the beat starts again.
const SILENCE: Duration = Duration::from_secs(2);
/// If so many reports, 20 seconds, are all late, the beat is: the way back got
/// longer, or the two clocks drift apart.
const ALL_LATE: usize = 40;

#[derive(Default)]
pub struct OnTheWay {
    epoch: u32,
    /// The number of each picture not known to have begun to arrive, and
    /// when its first fragment went out.
    sent: VecDeque<(u32, Instant)>,
    beat: Beat,
}

/// The iPad sends its reports on a beat, so one that comes off it was held
/// up itself: the pictures it doesn't know of may have arrived long ago.
#[derive(Default)]
struct Beat {
    last: Option<Instant>,
    /// How late the last report was.
    late: Duration,
    /// The least late of the last few, and how many (see [`ALL_LATE`]).
    least: Duration,
    reports: usize,
}

impl Beat {
    /// How late the report that came at `now` is.
    fn late(&mut self, now: Instant) -> Duration {
        let apart = self
            .last
            .replace(now)
            .map_or(SILENCE, |last| now.saturating_duration_since(last));
        if apart >= SILENCE {
            self.start_here();
            return self.late;
        }
        let since_beat = self.late + apart;
        let beats = (since_beat + TOO_SOON).as_millis() / BEAT.as_millis();
        self.late = since_beat.saturating_sub(BEAT * beats.max(1) as u32);
        self.least = self.least.min(self.late);
        self.reports += 1;
        if self.reports == ALL_LATE {
            self.late -= self.least;
            self.least = Duration::MAX;
            self.reports = 0;
        }
        self.late
    }

    /// The last report was in time.
    fn start_here(&mut self) {
        self.late = Duration::ZERO;
        self.least = Duration::MAX;
        self.reports = 0;
    }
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
    /// the round trip, by a report that came at `now`.
    pub fn reported(
        &mut self,
        epoch: u32,
        highest_seq: u32,
        round_trip: Duration,
        now: Instant,
    ) -> Duration {
        let late = self.beat.late(now);
        if epoch != self.epoch {
            return Duration::ZERO;
        }
        while let Some(&(seq, _)) = self.sent.front() {
            if highest_seq.wrapping_sub(seq) >= u32::MAX / 2 {
                break;
            }
            self.sent.pop_front();
        }
        self.sent.front().map_or(Duration::ZERO, |&(_, sent)| {
            now.saturating_duration_since(sent)
                .saturating_sub(late + round_trip)
        })
    }
}

#[cfg(test)]
mod tests {
    use eternal_wire::v2::control::ReceiverReport;

    use super::super::abr::AbrController;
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

    /// The iPad moved to another access point, or a VPN came between. Its round
    /// trip says so only after a minute.
    #[test]
    fn a_way_that_gets_longer_is_no_queue() {
        for longer in [30, 60, 90] {
            let (mut way, start, mut seq) = (OnTheWay::default(), Instant::now(), 0);
            let mut abr = AbrController::new(15_000_000, true);
            abr.datagrams_of(1200);
            let (mut rates, mut waits) = (vec![], vec![]);
            for beat in 1..=200u32 {
                // Longer from beat 21 on, and short again from beat 121.
                let one_way = if (21..=120).contains(&beat) {
                    longer
                } else {
                    1
                };
                let came = beat * 500 + one_way;
                while seq * 10 < came {
                    way.sent(1, seq, start + MS * 10 * seq);
                    seq += 1;
                }
                let (arrived, now) = ((beat * 500 - one_way) / 10, start + MS * came);
                let waiting = way.reported(1, arrived, MS * 3, now);
                waits.push(abr.pictures_wait(waiting, now));
                let report = ReceiverReport {
                    stream_epoch: 1,
                    highest_seq: arrived,
                    frags_received: beat * 700,
                    ..ReceiverReport::default()
                };
                abr.on_report(&report, None, 50, now);
                rates.push(abr.current_bps());
            }
            // Two times seven seconds at most: the reports got late as well, and
            // that shows after 20 s. Half of them with one step less.
            let long = waits.iter().filter(|&&wait| wait >= MS * 50).count();
            assert!(long <= 28, "{longer}: {waits:?}");
            assert!(rates.iter().all(|&bps| bps >= 12_000_000), "{rates:?}");
            let below = rates.iter().filter(|&&bps| bps < 15_000_000).count();
            assert!(below <= 14, "{longer}: {rates:?}");
        }
    }

    /// Reports 0 to 250 ms late, on the way back only.
    #[test]
    fn a_late_report_is_no_waiting_picture() {
        let (mut way, start) = (OnTheWay::default(), Instant::now());
        let mut abr = AbrController::new(15_000_000, true);
        abr.datagrams_of(1200);
        let (mut seq, mut random, mut rates) = (0u32, 1u32, Vec::new());
        for beat in 1..=240u32 {
            random = random.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            // The tenth is lost.
            if beat == 10 {
                continue;
            }
            let sent = MS * 500 * beat;
            let late = if beat == 1 { 0 } else { (random >> 16) % 250 };
            let came = sent + MS * late;
            while MS * 16 * (seq + 1) <= came {
                seq += 1;
                way.sent(1, seq, start + MS * 16 * seq);
            }
            // Pictures take 3 ms.
            let arrived = (sent.as_millis() as u32 - 3) / 16;
            let waits = way.reported(1, arrived, MS * 3, start + came);
            assert!(waits < MS * 80, "{beat}: {waits:?}");
            abr.pictures_wait(waits, start + came);
            let report = ReceiverReport {
                stream_epoch: 1,
                highest_seq: arrived,
                frags_received: beat * 700,
                frags_lost: if beat >= 4 { 100 } else { 0 },
                ..ReceiverReport::default()
            };
            abr.on_report(&report, None, 30, start + came);
            rates.push(abr.current_bps());
        }
        // Down for the loss, and up again in the usual time.
        assert_eq!(rates.iter().min(), Some(&10_000_000), "{rates:?}");
        assert_eq!(rates[70], 15_000_000, "{rates:?}");
        // Pictures that do wait are still seen, by reports in time.
        let mut way = OnTheWay::default();
        for beat in 0..20u32 {
            way.sent(1, beat, start + MS * 500 * beat);
            let now = start + MS * 500 * beat + MS * 200;
            let waits = way.reported(1, beat.wrapping_sub(1), Duration::ZERO, now);
            assert!(waits >= MS * 180 || beat >= 9, "{beat}: {waits:?}");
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
