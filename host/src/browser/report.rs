//! Turns what a browser reports into the session's receiver reports, so the
//! automatic bitrate hears of its losses as of any client's.

use std::time::Duration;

use eternal_wire::v2::control::ReceiverReport;

use super::video::CLOCK_HZ;

/// The latest RTCP receiver report for the video, with what this side knows
/// of the connection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RtcpReport {
    /// The highest packet number received, without wrapping.
    pub highest_packet: u64,
    /// Packets lost in all. Browsers count one here whether or not a repair
    /// brought it after all; other receivers may leave those out.
    pub lost: u64,
    /// In RTP clock ticks.
    pub jitter: u32,
    pub rtt: Option<Duration>,
    /// Requests for repairs, and the packets sent again for them.
    pub nacks: u64,
    pub repairs: u64,
}

/// Counts from the start of a stream epoch, as the host expects.
#[derive(Default)]
pub(super) struct Reports {
    epoch: u32,
    /// The browser's counts when the epoch began.
    base: Option<RtcpReport>,
    last: Option<RtcpReport>,
    /// The most packets lost and not repaired so far. A loss is reported
    /// before its repair is, so the count could otherwise go back.
    unrepaired: u32,
    /// Pictures decoded, by the page's count, and that count at the start.
    decoded: u32,
    decoded_base: u32,
    fps_x10: u16,
}

impl Reports {
    /// A picture of `epoch` went out: the counts start again with a new one.
    pub fn follow(&mut self, epoch: u32) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.base = self.last;
            self.unrepaired = 0;
            self.decoded_base = self.decoded;
        }
    }

    /// The page's count of decoded pictures, `since` its last.
    pub fn decoded(&mut self, decoded: u32, since: Duration) {
        let new = decoded.saturating_sub(self.decoded);
        self.decoded = decoded;
        if !since.is_zero() {
            self.fps_x10 = (f64::from(new) * 10.0 / since.as_secs_f64()) as u16;
        }
    }

    /// The report for the session, from one the browser just sent.
    pub fn receiver_report(&mut self, rtcp: RtcpReport) -> ReceiverReport {
        self.last = Some(rtcp);
        // Nothing says which packet was the first, so the first report only
        // says where to count from.
        let base = *self.base.get_or_insert(rtcp);
        let count =
            |now: u64, base: u64| u32::try_from(now.saturating_sub(base)).unwrap_or(u32::MAX);
        let expected = count(rtcp.highest_packet, base.highest_packet);
        let lost = count(rtcp.lost, base.lost);
        let repaired = count(rtcp.repairs, base.repairs);
        self.unrepaired = self.unrepaired.max(lost.saturating_sub(repaired));
        ReceiverReport {
            stream_epoch: self.epoch,
            highest_seq: expected,
            frames_complete: self.decoded.saturating_sub(self.decoded_base),
            frags_received: expected.saturating_sub(lost),
            frags_lost: self.unrepaired,
            frags_repaired: repaired,
            jitter_us: u32::try_from(u64::from(rtcp.jitter) * 1_000_000 / CLOCK_HZ)
                .unwrap_or(u32::MAX),
            decode_fps_x10: self.fps_x10,
            rtt_ms_x10: rtcp.rtt.map_or(0, |rtt| {
                u16::try_from(rtt.as_micros() / 100).unwrap_or(u16::MAX)
            }),
            nacks_sent: count(rtcp.nacks, base.nacks),
            ..ReceiverReport::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::abr::AbrController;
    use std::time::Instant;

    fn rtcp(highest_packet: u64, lost: u64) -> RtcpReport {
        RtcpReport {
            highest_packet,
            lost,
            ..RtcpReport::default()
        }
    }

    #[test]
    fn counts_start_with_the_first_report_and_with_each_epoch() {
        let mut reports = Reports::default();
        reports.follow(3);
        // The packet numbers start anywhere.
        let first = reports.receiver_report(rtcp(20_500, 2));
        assert_eq!((first.frags_received, first.frags_lost), (0, 0));
        reports.decoded(50, Duration::from_secs(1));
        let second = reports.receiver_report(RtcpReport {
            jitter: 900,
            rtt: Some(Duration::from_micros(4_250)),
            nacks: 6,
            repairs: 7,
            ..rtcp(21_500, 12)
        });
        assert_eq!(second.stream_epoch, 3);
        assert_eq!((second.frags_received, second.frags_lost), (990, 3));
        assert_eq!(second.frags_repaired, 7);
        assert_eq!((second.jitter_us, second.rtt_ms_x10), (10_000, 42));
        assert_eq!((second.frames_complete, second.decode_fps_x10), (50, 500));
        assert_eq!(second.nacks_sent, 6);

        // The pipeline restarted: a new epoch counts from here.
        reports.follow(4);
        reports.decoded(80, Duration::from_secs(1));
        let third = reports.receiver_report(RtcpReport {
            repairs: 7,
            ..rtcp(21_700, 12)
        });
        assert_eq!(third.stream_epoch, 4);
        assert_eq!((third.frags_received, third.frags_lost), (200, 0));
        assert_eq!((third.frames_complete, third.decode_fps_x10), (30, 300));
    }

    /// The bitrates the host's own controller picks, by second, from a
    /// minute of a browser's reports: `lost` in a thousand packets for the
    /// seconds 5 to 11, `repaired` of them sent again.
    fn bitrates(lost: u64, repaired: u64) -> Vec<(u64, u32)> {
        let start = Instant::now();
        let mut abr = AbrController::new(20_000_000, true);
        let mut reports = Reports::default();
        reports.follow(1);
        let mut rtcp = rtcp(30_000, 0);
        let mut picked = Vec::new();
        for second in 0..60 {
            rtcp.highest_packet += 1_000;
            if (5..12).contains(&second) {
                rtcp.lost += lost;
                rtcp.repairs += repaired;
            }
            let report = reports.receiver_report(rtcp);
            let decision = abr.on_report(&report, None, 60, start + Duration::from_secs(second));
            if decision.changed {
                picked.push((second, decision.target_bps / 1_000_000));
            }
        }
        picked
    }

    #[test]
    fn a_browsers_losses_lower_the_bitrate_and_a_clean_link_raises_it() {
        let unrepaired = bitrates(50, 0);
        assert_eq!(unrepaired[..3], [(5, 12), (8, 10), (11, 8)]);
        let (second, raised) = unrepaired[3];
        assert!(second >= 26 && raised == 10, "{unrepaired:?}");
        // Heavy loss steps two at a time.
        assert_eq!(bitrates(150, 0)[0], (5, 10));
        // Repairs in number lower it too, whether the browser counts the
        // packets they brought as lost or not.
        assert_eq!(bitrates(80, 80)[..3], [(5, 12), (8, 10), (11, 8)]);
        assert_eq!(bitrates(0, 80)[..3], [(5, 12), (8, 10), (11, 8)]);
        // A few repairs only keep it from rising, as on an iPad.
        let few = bitrates(30, 30);
        assert!(few[0].0 >= 26 && few[0].1 == 20, "{few:?}");
    }

    #[test]
    fn a_loss_reported_before_its_repair_is_counted_once() {
        let mut reports = Reports::default();
        reports.receiver_report(rtcp(1_000, 0));
        for (second, repairs) in [(1, 0), (2, 10), (3, 20), (4, 40)] {
            let report = reports.receiver_report(RtcpReport {
                repairs,
                ..rtcp(1_000 + second * 1_000, second * 10)
            });
            assert_eq!(report.frags_lost, 10);
        }
    }
}
