//! Turns what a browser's own statistics say into the session's receiver
//! reports, so the automatic bitrate hears of its losses as of any client's.

use eternal_wire::v2::control::ReceiverReport;
use serde::Deserialize;

/// The browser's counts for the video since it connected, as the page reads
/// them every half second. The same counts twice are news too: nothing
/// arrived in between.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    /// Packets received, those sent again among them.
    pub received: u64,
    /// Packets that did not come when they should have, sent again or not.
    pub lost: i64,
    /// Those that came after all. Not every browser says; then none did.
    #[serde(default)]
    pub repaired: u64,
    #[serde(default)]
    pub nacks: u64,
    pub decoded: u32,
    #[serde(default)]
    pub jitter_us: u32,
    #[serde(default)]
    pub rtt_us: u32,
    #[serde(default)]
    pub fps_x10: u16,
}

impl Counts {
    /// How far into what it was sent the browser has come, in packets.
    fn reached(&self) -> u64 {
        self.received.saturating_sub(self.repaired) + self.lost()
    }

    fn lost(&self) -> u64 {
        u64::try_from(self.lost).unwrap_or(0)
    }
}

/// Counts from the start of a stream epoch, as the host expects.
#[derive(Default)]
pub(super) struct Reports {
    epoch: u32,
    /// Packets sent before the epoch's first.
    before: u64,
    /// The browser's counts when it reached the epoch. None until it has.
    base: Option<Counts>,
    /// Packets lost by the last report. Those not repaired by the next one
    /// stay lost.
    lost: u64,
    unrepaired: u64,
}

impl Reports {
    /// A picture of `epoch` goes out next, after `sent` packets in all.
    pub fn follow(&mut self, epoch: u32, sent: u64) {
        if self.epoch != epoch {
            *self = Self {
                epoch,
                before: sent,
                base: (sent == 0).then(Counts::default),
                ..Self::default()
            };
        }
    }

    /// The report for the session. None while the browser is still at what
    /// was sent before this epoch.
    pub fn receiver_report(&mut self, counts: Counts) -> Option<ReceiverReport> {
        let base = match self.base {
            Some(base) => base,
            None if counts.reached() > self.before => *self.base.insert(counts),
            None => return None,
        };
        let count = |now: u64, base: u64| now.saturating_sub(base);
        let reached = count(counts.reached(), base.reached());
        let lost = count(counts.lost(), base.lost());
        let repaired = count(counts.repaired, base.repaired).min(lost);
        self.unrepaired = self.unrepaired.max(self.lost.saturating_sub(repaired));
        self.lost = lost;
        let wire = |count: u64| u32::try_from(count).unwrap_or(u32::MAX);
        Some(ReceiverReport {
            stream_epoch: self.epoch,
            highest_seq: wire(reached),
            frames_complete: counts.decoded.saturating_sub(base.decoded),
            frags_received: wire(reached.saturating_sub(lost)),
            frags_lost: wire(self.unrepaired),
            frags_repaired: wire(repaired),
            jitter_us: counts.jitter_us,
            decode_fps_x10: counts.fps_x10,
            rtt_ms_x10: u16::try_from(counts.rtt_us / 100).unwrap_or(u16::MAX),
            nacks_sent: wire(count(counts.nacks, base.nacks)),
            ..ReceiverReport::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::abr::AbrController;
    use std::time::{Duration, Instant};

    fn counts(received: u64, lost: i64, repaired: u64) -> Counts {
        Counts {
            received,
            lost,
            repaired,
            ..Counts::default()
        }
    }

    #[test]
    fn only_what_came_after_a_restart_counts_after_it() {
        let mut reports = Reports::default();
        reports.follow(3, 0);
        let first = reports
            .receiver_report(Counts {
                decoded: 50,
                nacks: 6,
                jitter_us: 900,
                rtt_us: 4_250,
                fps_x10: 598,
                ..counts(990, 20, 10)
            })
            .unwrap();
        assert_eq!((first.stream_epoch, first.highest_seq), (3, 1_000));
        assert_eq!((first.frags_received, first.frags_repaired), (980, 10));
        assert_eq!((first.frames_complete, first.nacks_sent), (50, 6));
        assert_eq!((first.jitter_us, first.rtt_ms_x10), (900, 42));
        assert_eq!(first.decode_fps_x10, 598);

        // 1,500 packets went out before the pipeline restarted. The browser
        // tells of the last of them, and what it lost, after that.
        reports.follow(4, 1_500);
        assert_eq!(reports.receiver_report(counts(1_190, 220, 10)), None);
        assert_eq!(reports.receiver_report(counts(1_210, 300, 10)), None);
        let reached = reports.receiver_report(counts(1_220, 300, 10)).unwrap();
        assert_eq!((reached.stream_epoch, reached.highest_seq), (4, 0));
        assert_eq!((reached.frags_received, reached.frags_lost), (0, 0));
        let then = reports
            .receiver_report(Counts {
                decoded: 80,
                ..counts(1_420, 300, 10)
            })
            .unwrap();
        assert_eq!((then.frags_received, then.frags_lost), (200, 0));
        assert_eq!(then.frames_complete, 80);
    }

    #[test]
    fn a_loss_is_given_until_the_next_report_to_be_repaired() {
        let mut reports = Reports::default();
        reports.follow(1, 0);
        let mut told = |received, lost, repaired| {
            let report = reports
                .receiver_report(counts(received, lost, repaired))
                .unwrap();
            assert_eq!(
                u64::from(report.highest_seq),
                received - repaired + lost.unsigned_abs()
            );
            (report.frags_lost, report.frags_repaired)
        };
        assert_eq!(told(500, 10, 0), (0, 0), "just now");
        assert_eq!(told(1_010, 10, 10), (0, 10), "and there it is");
        assert_eq!(told(1_500, 30, 10), (0, 10));
        assert_eq!(told(2_000, 30, 15), (15, 15), "five of twenty came");
        assert_eq!(told(2_600, 30, 30), (15, 30), "too late");
        // More repairs than losses, as when one came twice, are no credit.
        assert_eq!(told(3_000, 30, 90), (15, 30));
    }

    /// The bitrates the host's own controller picks, in order with their
    /// time in half seconds, for a minute at 60 pictures a second. Between
    /// seconds 5 and 12, of a thousand packets in each half second `lost`
    /// are, `repaired` of them only for a while; `cut` stops everything.
    fn bitrates(lost: i64, repaired: u64, cut: bool) -> Vec<(u64, u32)> {
        let start = Instant::now();
        let mut abr = AbrController::new(20_000_000, true);
        let mut reports = Reports::default();
        reports.follow(1, 0);
        let mut counts = Counts::default();
        let mut picked = Vec::new();
        for half in 0..120 {
            for frame in 0..30 {
                let at = half * 500_000 + frame * 16_667;
                let seq = (half * 30 + frame) as u32 + 1;
                abr.note_udp_fragment_sent(1, seq, at, at, 1, Duration::ZERO);
            }
            let bad = (10..24).contains(&half);
            if !(bad && cut) {
                counts.received += 1_000;
            }
            if bad && !cut {
                counts.lost += lost;
                counts.received -= lost as u64;
                counts.received += repaired;
                counts.repaired += repaired;
            }
            let report = reports.receiver_report(counts).unwrap();
            let decision = abr.on_report(
                &report,
                None,
                30,
                start + Duration::from_millis(500) * half as u32,
            );
            if decision.changed {
                picked.push((half, decision.target_bps / 1_000_000));
            }
        }
        picked
    }

    #[test]
    fn a_browsers_losses_lower_the_bitrate_and_a_clean_link_raises_it() {
        // Not repaired: one rung for one in twenty, two for one in seven.
        let some = bitrates(50, 0, false);
        assert_eq!(some[..3], [(11, 12), (17, 10), (23, 8)]);
        let (half, raised) = some[3];
        assert!(half >= 53 && raised == 10, "{some:?}");
        assert_eq!(bitrates(150, 0, false)[0], (11, 10));
        // Repaired: only in number.
        assert_eq!(bitrates(80, 80, false)[..3], [(10, 12), (16, 10), (22, 8)]);
        let few = bitrates(30, 30, false);
        assert!(few[0].0 >= 53 && few[0].1 == 20, "{few:?}");
        // A browser that does not say what was repaired gets no credit.
        assert_eq!(bitrates(80, 0, false)[..2], [(11, 12), (17, 10)]);
    }

    /// The browser keeps reporting, and nothing arrives.
    #[test]
    fn no_progress_lowers_the_bitrate() {
        let cut = bitrates(0, 0, true);
        assert_eq!(cut[..3], [(11, 12), (17, 10), (23, 8)]);
        assert!(cut[3].0 >= 53, "{cut:?}");
    }
}
