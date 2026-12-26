//! Bounded, per-session storage of the exact first-transmission datagrams.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::ReceiverReport;
use eternal_wire::v2::media::{MEDIA_FLAG_KEYFRAME, MEDIA_FLAG_RETRANSMIT};

const FRAME_LIMIT: usize = 96;
const BYTE_LIMIT: usize = 12 * 1024 * 1024;
// The iPad retries after a round trip plus 5 ms. Keep the initial
// interval shorter so a lost resend can be replaced.
const RESEND_INTERVAL: Duration = Duration::from_millis(5);
// The most fragments one request names.
const REQUEST_LIMIT: usize = 64;
// Wi-Fi rarely loses more than this many fragments in a row at the end of a
// frame: a longer end that is missing is still arriving.
const LONG_END: usize = 16;
// How old a frame whose end is still arriving can be. The iPad asks for the
// end one frame period after the first fragment, 33 ms at 30 fps.
const ARRIVES_WITHIN: Duration = Duration::from_millis(50);
// How long after a loss the network counts as one that loses fragments.
const LOSES_FOR: Duration = Duration::from_secs(1);
// Discard evidence of early requests after two missed reports.
const RECENT: Duration = Duration::from_millis(2 * super::session::REPORT_INTERVAL_MS as u64);
// The iPad's second request comes a round trip and 5 ms after the first. From
// this round trip on the answer to it is too late for the picture.
const SECOND_IN_TIME: Duration = Duration::from_millis(8);

// Pictures that wait this long on their way: what is sent again waits behind
// them, and the iPad gives a frame up after 25 ms.
const TOO_LATE: Duration = Duration::from_millis(100);

/// The end of a frame the iPad asked for last, in one or more requests.
#[derive(Clone, Copy)]
struct AskedEnd {
    from: usize,
    through: usize,
    still_arriving: bool,
}

struct StoredFrame {
    epoch: u32,
    seq: u32,
    stored_at: Instant,
    datagrams: Vec<Vec<u8>>,
    /// When each fragment was sent again last, and how long that one counts.
    last_resend: Vec<Option<(Instant, Duration)>>,
    /// Only the first gap is sure of a retry. A later gap in the same
    /// picture can be reported after the receiver has used it.
    asked: bool,
    asked_end: Option<AskedEnd>,
    bytes: usize,
}

impl StoredFrame {
    /// The fragment from which on `missing` is the end of a frame that is
    /// still arriving. One frame period after its first fragment the iPad asks
    /// for all the rest, however large the frame and slow the Wi-Fi, and asks
    /// again a little later. That rest is on its way, and sending it again
    /// doubles the traffic just where Wi-Fi is at its limit. It is one
    /// unbroken row, in requests of [`REQUEST_LIMIT`]. While it is arriving it
    /// begins later in every request; if it was lost it begins where it did.
    /// The first request says neither, and waits if `patient`.
    fn still_arriving(&mut self, missing: &[u16], patient: bool, now: Instant) -> Option<usize> {
        let last = usize::from(*missing.last()?);
        let row = 1 + missing
            .windows(2)
            .rev()
            .take_while(|pair| pair[0] + 1 == pair[1])
            .count();
        let from = last + 1 - row;
        let before = self.asked_end;
        // The next request of the same row.
        let goes_on = row == missing.len() && before.is_some_and(|end| end.through + 1 == from);
        let ends = last + 1 == self.datagrams.len() || missing.len() >= REQUEST_LIMIT;
        if !goes_on && !(ends && row > LONG_END) {
            return None;
        }
        let still_arriving = match before {
            Some(end) if goes_on => end.still_arriving,
            Some(end) => from > end.from,
            None => patient && now.saturating_duration_since(self.stored_at) < ARRIVES_WITHIN,
        };
        self.asked_end = Some(AskedEnd {
            from: before.filter(|_| goes_on).map_or(from, |end| end.from),
            through: last,
            still_arriving,
        });
        still_arriving.then_some(from)
    }

    fn is_keyframe(&self) -> bool {
        self.datagrams[0]
            .get(4)
            .is_some_and(|flags| flags & MEDIA_FLAG_KEYFRAME != 0)
    }

    /// Whether `missing` has a hole: fragments after it have arrived.
    fn has_hole(&self, missing: &[u16]) -> bool {
        missing.windows(2).any(|pair| pair[0] + 1 != pair[1])
            || missing.len() < REQUEST_LIMIT
                && missing
                    .last()
                    .is_some_and(|last| usize::from(*last) + 1 < self.datagrams.len())
    }
}

pub struct RetransmitRing {
    frames: VecDeque<StoredFrame>,
    /// The frame being sent now and its first fragment not sent yet.
    sending: Option<(u32, u32, usize)>,
    /// When a request last named fragments that later ones had overtaken.
    lost_at: Option<Instant>,
    /// The receiver counts repairs used in completed pictures separately
    /// from fragments still missing when a picture is dropped.
    last_report: Option<(ReceiverReport, Instant)>,
    early_requests: bool,
    /// The round trip the iPad measured.
    rtt: Duration,
    /// How long pictures wait on their way (see [`super::on_the_way`]).
    waiting: Duration,
    bytes: usize,
    frame_limit: usize,
    byte_limit: usize,
}

impl Default for RetransmitRing {
    fn default() -> Self {
        Self {
            frames: VecDeque::new(),
            sending: None,
            lost_at: None,
            last_report: None,
            early_requests: false,
            rtt: Duration::ZERO,
            waiting: Duration::ZERO,
            bytes: 0,
            frame_limit: FRAME_LIMIT,
            byte_limit: BYTE_LIMIT,
        }
    }
}

impl RetransmitRing {
    pub fn clear(&mut self) {
        self.frames.clear();
        self.sending = None;
        self.lost_at = None;
        self.last_report = None;
        self.early_requests = false;
        self.rtt = Duration::ZERO;
        self.bytes = 0;
        self.waiting = Duration::ZERO;
    }

    /// Takes fragments in their original index order, before fault injection.
    pub fn insert(&mut self, epoch: u32, seq: u32, datagrams: Vec<Vec<u8>>) {
        let bytes = datagrams.iter().map(Vec::len).sum::<usize>();
        if datagrams.is_empty() || bytes > self.byte_limit {
            return;
        }
        if let Some(index) = self
            .frames
            .iter()
            .position(|f| f.epoch == epoch && f.seq == seq)
        {
            self.bytes -= self.frames.remove(index).unwrap().bytes;
        }
        while self.frames.len() >= self.frame_limit || self.bytes + bytes > self.byte_limit {
            let Some(frame) = self.frames.pop_front() else {
                break;
            };
            self.bytes -= frame.bytes;
        }
        self.bytes += bytes;
        self.frames.push_back(StoredFrame {
            epoch,
            seq,
            stored_at: Instant::now(),
            last_resend: vec![None; datagrams.len()],
            asked: false,
            asked_end: None,
            datagrams,
            bytes,
        });
    }

    /// The round trip in the iPad's last report, and how long pictures
    /// waited by it.
    pub fn on_its_way(&mut self, rtt: Duration, waiting: Duration) {
        self.rtt = rtt;
        self.waiting = waiting;
    }

    /// Several requests, with pictures completing without using any
    /// repairs, suggest the original packets are winning the race. Lost
    /// fragments alone can't tell us this: a successful repair hides a loss.
    pub fn reported(
        &mut self,
        report: &ReceiverReport,
        rtt: Duration,
        waiting: Duration,
        now: Instant,
    ) {
        self.on_its_way(rtt, waiting);
        self.early_requests = self
            .last_report
            .replace((*report, now))
            .is_some_and(|(last, at)| {
                now.saturating_duration_since(at) < RECENT
                    && report.stream_epoch == last.stream_epoch
                    && report.frames_complete.saturating_sub(last.frames_complete) >= 2
                    && report.nacks_sent.saturating_sub(last.nacks_sent) >= 2
                    && report.frags_repaired == last.frags_repaired
                    && report.frags_lost == last.frags_lost
                    && report.frames_dropped == last.frames_dropped
            });
    }

    /// Fragment `next` of this frame is the next to go out. A request for it
    /// or a later one is not answered: it is sent in a moment anyway.
    pub fn sending(&mut self, epoch: u32, seq: u32, next: usize) {
        self.sending = Some((epoch, seq, next));
    }

    /// Every fragment has been sent, or given up for repair.
    pub fn sent(&mut self) {
        self.sending = None;
    }

    /// Ignores expired frames, conflicting fragment counts, rate-limited
    /// indices, fragments not sent yet and those
    /// [still arriving](StoredFrame::still_arriving). On a network that loses
    /// fragments, or with a long round trip, the first request counts: the
    /// iPad may ask only twice, and a request or its answer can be lost as
    /// well. While pictures wait long on their way, only a keyframe's lost
    /// fragments are sent again: the iPad waits for those, and any other would
    /// come too late and make the rest wait longer. Only byte 4 changes; the
    /// saved originals are never modified.
    pub fn resend(
        &mut self,
        epoch: u32,
        seq: u32,
        frag_count: u16,
        missing: &[u16],
        now: Instant,
    ) -> Vec<Vec<u8>> {
        let Some(frame) = self
            .frames
            .iter_mut()
            .find(|f| f.epoch == epoch && f.seq == seq)
        else {
            return Vec::new();
        };
        if frame.datagrams.len() != usize::from(frag_count) {
            return Vec::new();
        }
        let hole = frame.has_hole(missing);
        let keeps_waiting = frame.is_keyframe() && hole;
        if self.waiting >= TOO_LATE && !keeps_waiting {
            return Vec::new();
        }
        let sent = match self.sending {
            Some((sending_epoch, sending_seq, next))
                if (sending_epoch, sending_seq) == (epoch, seq) =>
            {
                next
            }
            _ => frame.datagrams.len(),
        };
        // A short burst can turn up just after the request, even out of
        // order. Give it until the receiver's retry only on a fast link
        // with recent evidence of this. Repair a single loss or a second
        // request at once, including one for a different gap.
        let first = !std::mem::replace(&mut frame.asked, true);
        if first
            && self.early_requests
            && self.last_report.as_ref().is_some_and(|(report, at)| {
                report.stream_epoch == epoch && now.saturating_duration_since(*at) < RECENT
            })
            && !self.rtt.is_zero()
            && self.rtt <= SECOND_IN_TIME
            && now.saturating_duration_since(frame.stored_at) < ARRIVES_WITHIN
            && (2..=LONG_END).contains(&missing.len())
            && missing
                .windows(2)
                .all(|pair| pair[0].checked_add(1) == Some(pair[1]))
        {
            return Vec::new();
        }
        if !first || hole {
            // A repeat or a hole outside that pattern can mean a real
            // loss. Wait for fresh evidence before easing off again.
            self.early_requests = false;
        }
        if hole {
            self.lost_at = Some(now);
        }
        let loses = self
            .lost_at
            .is_some_and(|at| now.saturating_duration_since(at) < LOSES_FOR);
        let patient = !loses && self.rtt <= SECOND_IN_TIME;
        let arriving_from = frame.still_arriving(missing, patient, now);
        let mut result = Vec::with_capacity(missing.len().min(REQUEST_LIMIT));
        for &index in missing.iter().take(REQUEST_LIMIT) {
            let index = usize::from(index);
            if index >= sent || arriving_from.is_some_and(|from| index >= from) {
                continue;
            }
            let Some(original) = frame.datagrams.get(index) else {
                continue;
            };
            let wait = match frame.last_resend[index] {
                // Don't send a second copy while the first one can still
                // be on its way back. Leave room for the scheduled retry.
                Some((last, wait))
                    if now.saturating_duration_since(last)
                        < wait.max(self.rtt.min(SECOND_IN_TIME)) =>
                {
                    continue
                }
                // The last one may still be queued as well.
                Some((_, wait)) => wait * 2,
                None => RESEND_INTERVAL,
            };
            let mut datagram = original.clone();
            if let Some(flags) = datagram.get_mut(4) {
                *flags |= MEDIA_FLAG_RETRANSMIT;
                frame.last_resend[index] = Some((now, wait));
                result.push(datagram);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::reassembly::Reassembler;
    use eternal_wire::v2::media::{MediaHeader, MEDIA_HEADER_SIZE};

    fn frame(epoch: u32, seq: u32, count: u16) -> Vec<Vec<u8>> {
        (0..count)
            .map(|index| {
                let mut bytes = vec![0xAA; MEDIA_HEADER_SIZE + 4];
                MediaHeader {
                    session_id: 7,
                    stream_epoch: epoch,
                    frame_seq: seq,
                    frag_index: index,
                    frag_count: count,
                    is_keyframe: true,
                    is_retransmit: false,
                    capture_ts_us: 1234,
                    payload_len: 4,
                }
                .encode_into(&mut bytes);
                bytes
            })
            .collect()
    }

    #[test]
    fn lookup_changes_only_the_retransmit_flag_and_preserves_saved_bytes() {
        let original = frame(3, 42, 3);
        let mut ring = RetransmitRing::default();
        ring.insert(3, 42, original.clone());
        let resent = ring.resend(3, 42, 3, &[0, 2], Instant::now());
        assert_eq!(resent.len(), 2);
        for (mut bytes, index) in resent.into_iter().zip([0, 2]) {
            assert!(MediaHeader::decode(&bytes).unwrap().0.is_retransmit);
            bytes[4] &= !MEDIA_FLAG_RETRANSMIT;
            assert_eq!(bytes, original[index]);
        }
        assert_eq!(ring.frames[0].datagrams, original);
    }

    #[test]
    fn evicts_by_count_and_bytes() {
        let now = Instant::now();
        let mut ring = RetransmitRing::default();
        for seq in 1..=97 {
            ring.insert(1, seq, frame(1, seq, 1));
        }
        assert_eq!(ring.frames.len(), 96);
        assert!(ring.resend(1, 1, 1, &[0], now).is_empty());
        assert_eq!(ring.resend(1, 2, 1, &[0], now).len(), 1);

        let mut small = RetransmitRing {
            byte_limit: 3 * (MEDIA_HEADER_SIZE + 4),
            ..Default::default()
        };
        small.insert(1, 1, frame(1, 1, 2));
        small.insert(1, 2, frame(1, 2, 2));
        assert_eq!(small.frames.len(), 1);
        assert_eq!(small.bytes, 2 * (MEDIA_HEADER_SIZE + 4));
        assert!(small.resend(1, 1, 2, &[0], now).is_empty());
        small.insert(1, 3, frame(1, 3, 4));
        assert_eq!(
            small.frames.len(),
            1,
            "oversized frame must not displace useful history"
        );
    }

    #[test]
    fn enforces_count_epoch_and_per_fragment_five_ms_limit() {
        let mut ring = RetransmitRing::default();
        ring.insert(1, 7, frame(1, 7, 2));
        let now = Instant::now();
        assert!(ring.resend(2, 7, 2, &[0], now).is_empty());
        assert!(ring.resend(1, 7, 3, &[0], now).is_empty());
        assert!(ring.resend(1, 7, 2, &[2], now).is_empty());
        assert_eq!(ring.resend(1, 7, 2, &[0, 0], now).len(), 1);
        assert!(ring
            .resend(1, 7, 2, &[0], now + Duration::from_millis(4))
            .is_empty());
        assert_eq!(ring.resend(1, 7, 2, &[1], now).len(), 1);
        // Twice as long after each: the last one may still be on its way.
        let sent: Vec<u64> = (5..100)
            .filter(|ms| {
                let at = now + Duration::from_millis(*ms);
                !ring.resend(1, 7, 2, &[0], at).is_empty()
            })
            .collect();
        assert_eq!(sent, [5, 15, 35, 75]);
        ring.clear();
        assert_eq!(ring.bytes, 0);
        assert!(ring.resend(1, 7, 2, &[0], now).is_empty());
    }

    #[test]
    fn a_fragment_not_sent_yet_is_not_sent_twice() {
        let mut ring = RetransmitRing::default();
        ring.insert(1, 7, frame(1, 7, 100));
        let now = Instant::now();
        ring.sending(1, 7, 32);
        assert_eq!(ring.resend(1, 7, 100, &[3, 31, 32, 90], now).len(), 2);
        // Another frame's are all sent.
        ring.insert(1, 6, frame(1, 6, 4));
        assert_eq!(ring.resend(1, 6, 4, &[3], now).len(), 1);
        ring.sent();
        assert_eq!(ring.resend(1, 7, 100, &[32, 90], now).len(), 2);
    }

    #[test]
    fn the_end_of_a_frame_is_repaired_at_the_second_request_and_a_hole_at_the_first() {
        let mut ring = RetransmitRing::default();
        ring.insert(1, 7, frame(1, 7, 200));
        let now = Instant::now();
        let row = |from: u16, to: u16| (from..to).collect::<Vec<_>>();
        assert_eq!(
            ring.resend(1, 7, 200, &row(10, 40), now).len(),
            30,
            "a hole"
        );
        assert_eq!(ring.resend(1, 7, 200, &[60, 80, 90], now).len(), 3);
        assert_eq!(
            ring.resend(1, 7, 200, &row(190, 200), now).len(),
            10,
            "a short end"
        );
        // The rest of a frame, in the requests the iPad makes of it.
        let rest = [(110, 174), (174, 200)];
        let mut ring = RetransmitRing::default();
        ring.insert(1, 7, frame(1, 7, 200));
        for (from, to) in rest {
            assert!(
                ring.resend(1, 7, 200, &row(from, to), now).is_empty(),
                "{from}"
            );
        }
        let again = now + Duration::from_millis(10);
        for (from, to) in rest {
            assert_eq!(
                ring.resend(1, 7, 200, &row(from, to), again).len(),
                usize::from(to - from),
                "asked for again"
            );
        }
        // A lost end begins where it did. One still arriving begins later
        // each time, however long that takes.
        ring.insert(1, 9, frame(1, 9, 200));
        for (ms, from) in [(0, 40), (10, 70), (70, 90), (100, 110)] {
            let at = now + Duration::from_millis(ms);
            for part in row(from, 200).chunks(REQUEST_LIMIT) {
                assert!(ring.resend(1, 9, 200, part, at).is_empty(), "{ms} ms");
            }
        }
        // A hole in it is repaired meanwhile.
        let at = now + Duration::from_millis(110);
        let missing = [vec![105], row(130, 193)].concat();
        assert_eq!(ring.resend(1, 9, 200, &missing, at).len(), 1);
        assert!(ring.resend(1, 9, 200, &row(193, 200), at).is_empty());
        let at = now + Duration::from_millis(120);
        assert_eq!(ring.resend(1, 9, 200, &row(130, 194), at).len(), 64);
        assert_eq!(ring.resend(1, 9, 200, &row(194, 200), at).len(), 6);
        // A frame this old isn't arriving any more.
        ring.insert(1, 8, frame(1, 8, 200));
        let late = now + 2 * ARRIVES_WITHIN;
        assert_eq!(ring.resend(1, 8, 200, &row(100, 164), late).len(), 64);
    }

    #[test]
    fn the_end_is_repaired_at_once_when_the_second_request_would_be_too_late() {
        let mut ring = RetransmitRing::default();
        let end: Vec<u16> = (60..80).collect();
        let now = Instant::now();
        for (seq, rtt_ms, answered) in [(1, 8, 0), (2, 9, end.len())] {
            ring.on_its_way(Duration::from_millis(rtt_ms), Duration::ZERO);
            ring.insert(1, seq, frame(1, seq, 80));
            assert_eq!(ring.resend(1, seq, 80, &end, now).len(), answered);
        }
    }

    #[test]
    fn while_pictures_wait_only_a_keyframes_lost_fragments_are_sent_again() {
        let mut ring = RetransmitRing::default();
        let now = Instant::now();
        let picture = |seq| {
            let mut datagrams = frame(1, seq, 80);
            for datagram in &mut datagrams {
                datagram[4] &= !MEDIA_FLAG_KEYFRAME;
            }
            datagrams
        };
        ring.insert(1, 1, frame(1, 1, 80));
        ring.insert(1, 2, picture(2));
        let end: Vec<u16> = (60..80).collect();
        let rtt = Duration::from_millis(3);
        ring.on_its_way(rtt, TOO_LATE);
        assert_eq!(ring.resend(1, 1, 80, &[20], now).len(), 1);
        // The end is on its way, however often the iPad asks for it.
        assert!(ring.resend(1, 1, 80, &end, now).is_empty());
        assert!(ring.resend(1, 1, 80, &end, now + TOO_LATE).is_empty());
        assert!(ring.resend(1, 2, 80, &[20], now).is_empty());
        // They no longer wait.
        ring.on_its_way(rtt, TOO_LATE / 2);
        assert_eq!(ring.resend(1, 2, 80, &[20], now).len(), 1);
        // Nor do they for the next iPad.
        ring.on_its_way(rtt, TOO_LATE);
        ring.clear();
        ring.insert(1, 3, picture(3));
        assert_eq!(ring.resend(1, 3, 80, &[20], now).len(), 1);
    }

    #[test]
    fn a_request_for_an_end_not_sent_yet_is_remembered() {
        let mut ring = RetransmitRing::default();
        let end: Vec<u16> = (60..80).collect();
        let now = Instant::now();
        ring.insert(1, 7, frame(1, 7, 80));
        ring.sending(1, 7, 60);
        assert!(ring.resend(1, 7, 80, &end, now).is_empty());
        ring.sent();
        let again = now + Duration::from_millis(10);
        assert_eq!(ring.resend(1, 7, 80, &end, again).len(), end.len());
    }

    #[test]
    fn on_a_network_that_loses_fragments_the_end_is_repaired_at_once() {
        let mut ring = RetransmitRing::default();
        let end: Vec<u16> = (110..174).collect();
        let now = Instant::now();
        ring.insert(1, 7, frame(1, 7, 200));
        assert_eq!(ring.resend(1, 7, 200, &[20], now).len(), 1);
        assert_eq!(ring.resend(1, 7, 200, &end, now).len(), end.len());
        // Nothing was lost for a while.
        let later = now + LOSES_FOR;
        ring.insert(1, 8, frame(1, 8, 200));
        ring.frames.back_mut().unwrap().stored_at = later;
        assert!(ring.resend(1, 8, 200, &end, later).is_empty());
    }

    #[test]
    fn a_repeat_on_the_return_trip_does_not_send_the_same_repair_again() {
        let mut ring = RetransmitRing::default();
        let ms = Duration::from_millis;
        ring.on_its_way(ms(8), Duration::ZERO);
        ring.insert(1, 7, frame(1, 7, 3));
        let now = Instant::now();
        assert_eq!(ring.resend(1, 7, 3, &[0], now).len(), 1);
        assert_eq!(ring.resend(1, 7, 3, &[0, 1], now + ms(6)).len(), 1);
        assert_eq!(ring.resend(1, 7, 3, &[0], now + ms(13)).len(), 1);
    }

    /// Two reports with several early requests and no repairs used.
    fn after_early_requests(now: Instant, rtt: Duration) -> RetransmitRing {
        let mut ring = RetransmitRing::default();
        let mut report = ReceiverReport {
            stream_epoch: 1,
            ..Default::default()
        };
        ring.reported(&report, rtt, Duration::ZERO, now);
        report.frames_complete = 8;
        report.nacks_sent = 4;
        ring.reported(&report, rtt, Duration::ZERO, now);
        ring
    }

    #[test]
    fn the_first_real_loss_after_early_requests_is_repaired_before_the_deadline() {
        let ms = Duration::from_millis;
        let now = Instant::now();
        let rtt = ms(8);
        let mut ring = after_early_requests(now, rtt);
        let mut device = Reassembler::new();
        device.configure_repair(true, ms(16), rtt);
        let mut packets = frame(1, 1, 8);
        for packet in &mut packets {
            packet[4] &= !MEDIA_FLAG_KEYFRAME;
        }
        ring.insert(1, 1, packets.clone());
        for (index, packet) in packets.iter().enumerate() {
            if (2..6).contains(&index) {
                continue;
            }
            let (header, bytes) = MediaHeader::decode(packet).unwrap();
            device.add_media(header, bytes, now);
        }
        let first = device.take_nacks().pop().unwrap();
        assert!(ring
            .resend(1, 1, 8, &first.missing, now + rtt / 2)
            .is_empty());
        let retry = now + rtt + ms(5);
        device.tick(retry);
        let again = device.take_nacks().pop().unwrap();
        // A complete dependent picture is already waiting. The receiver
        // will drop the first one at the deadline rather than extend it.
        let mut next = frame(1, 2, 1).pop().unwrap();
        next[4] &= !MEDIA_FLAG_KEYFRAME;
        let (header, bytes) = MediaHeader::decode(&next).unwrap();
        device.add_media(header, bytes, now + ms(16));
        assert!(device.take_ready().is_empty());
        for repair in ring.resend(1, 1, 8, &again.missing, retry + rtt / 2) {
            let (header, bytes) = MediaHeader::decode(&repair).unwrap();
            device.add_media(header, bytes, retry + rtt);
        }
        let ready = device.take_ready();
        assert_eq!(ready.iter().map(|f| f.seq).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(device.counters().frags_repaired, 4);
        assert_eq!(device.counters().frames_dropped, 0);
        ring.insert(1, 2, frame(1, 2, 8));
        assert_eq!(ring.resend(1, 2, 8, &first.missing, retry + rtt).len(), 4);
    }

    #[test]
    fn early_requests_need_a_fast_link_and_fresh_evidence_in_this_session() {
        let ms = Duration::from_millis;
        let now = Instant::now();
        let mut fast = after_early_requests(now, ms(5));
        let ask = |ring: &mut RetransmitRing, at, missing: &[u16]| {
            ring.insert(1, 1, frame(1, 1, 8));
            ring.frames.back_mut().unwrap().stored_at = at;
            ring.resend(1, 1, 8, missing, at).len()
        };
        let end = &[5, 6, 7];
        assert_eq!(ask(&mut fast, now, end), 0);
        assert_eq!(ask(&mut fast, now, &[7]), 1);
        assert_eq!(ask(&mut fast, now, &[2, 6, 7]), 3);
        assert_eq!(ask(&mut fast, now, end), 3);
        assert_eq!(ask(&mut after_early_requests(now, ms(9)), now, end), 3);
        assert_eq!(ask(&mut after_early_requests(now, ms(0)), now, end), 3);
        assert_eq!(
            ask(&mut after_early_requests(now, ms(4)), now + ms(1500), end),
            3
        );
        let mut previous = after_early_requests(now, ms(4));
        previous.insert(2, 1, frame(2, 1, 8));
        assert_eq!(previous.resend(2, 1, 8, end, now).len(), 3);
        let mut fresh = after_early_requests(now, ms(4));
        fresh.clear();
        fresh.on_its_way(ms(4), Duration::ZERO);
        assert_eq!(ask(&mut fresh, now, end), 3);
        let mut used = after_early_requests(now, ms(4));
        used.reported(
            &ReceiverReport {
                stream_epoch: 1,
                frames_complete: 16,
                nacks_sent: 8,
                frags_repaired: 1,
                ..Default::default()
            },
            ms(4),
            Duration::ZERO,
            now,
        );
        assert_eq!(ask(&mut used, now, end), 3);
    }

    /// The originals all arrive, either as two bursts a frame period
    /// apart or with the last fragment overtaking part of its burst.
    /// Deliver the replies too, and count the ones the receiver discards.
    #[test]
    fn requests_that_keep_losing_the_race_to_the_originals_ease_off() {
        use eternal_wire::reassembly::{AddOutcome, DropReason};
        const PERIOD: Duration = Duration::from_millis(20);
        const RTT: Duration = Duration::from_millis(6);
        for reordered in [false, true] {
            let mut ring = RetransmitRing::default();
            let mut device = Reassembler::new();
            device.configure_repair(true, PERIOD, RTT);
            let start = Instant::now();
            let mut duplicates = 0;
            let mut first = 0;
            for seq in 1..=80 {
                let now = start + Duration::from_millis(32) * seq;
                if (seq - 1) % 16 == 0 {
                    let c = device.counters();
                    let report = ReceiverReport {
                        stream_epoch: 1,
                        frames_complete: c.frames_complete as u32,
                        nacks_sent: c.nacks_sent as u32,
                        frags_repaired: c.frags_repaired as u32,
                        frags_lost: c.frags_lost as u32,
                        frames_dropped: c.frames_dropped as u32,
                        rtt_ms_x10: 60,
                        ..Default::default()
                    };
                    ring.reported(&report, RTT, Duration::ZERO, now);
                }
                let mut packets = frame(1, seq, 32);
                ring.insert(1, seq, packets.clone());
                ring.frames.back_mut().unwrap().stored_at = now;
                if reordered {
                    packets[17..].rotate_right(1);
                }
                let late = if reordered { now } else { now + PERIOD };
                for (index, packet) in packets.iter().enumerate() {
                    let (header, bytes) = MediaHeader::decode(packet).unwrap();
                    device.add_media(header, bytes, if index < 18 { now } else { late });
                }
                assert_eq!(device.take_ready().len(), 1);
                for request in device.take_nacks() {
                    for repair in ring.resend(1, seq, 32, &request.missing, late + RTT / 2) {
                        let (header, bytes) = MediaHeader::decode(&repair).unwrap();
                        assert_eq!(
                            device.add_media(header, bytes, late + RTT),
                            AddOutcome::Dropped(DropReason::DuplicateCompleted)
                        );
                        duplicates += 1;
                    }
                }
                if seq == 16 {
                    first = duplicates;
                }
            }
            let c = device.counters();
            assert_eq!(
                (c.frames_complete, c.frames_dropped, c.frags_repaired),
                (80, 0, 0)
            );
            assert_eq!(c.nacks_sent, 80);
            assert_eq!(c.frags_received, 80 * 32);
            assert_eq!(first, 16 * 14);
            assert_eq!(duplicates, first, "reordered={reordered}");
        }
    }

    /// Sends one keyframe over Wi-Fi that takes `per_ms` fragments a
    /// millisecond and loses those in `lost`, to a device that asks for
    /// repairs. Returns how long it took and how many were sent twice.
    fn deliver(count: u16, per_ms: usize, lost: &[u16]) -> (Duration, usize) {
        const TICK: Duration = Duration::from_millis(1);
        const ONE_WAY: Duration = Duration::from_millis(3);
        let mut ring = RetransmitRing::default();
        ring.insert(1, 1, frame(1, 1, count));
        let mut device = Reassembler::new();
        device.configure_repair(true, Duration::from_micros(16_667), 2 * ONE_WAY);
        let start = Instant::now();
        let mut air: VecDeque<Vec<u8>> = frame(1, 1, count).into();
        let mut lost = lost.to_vec();
        let mut arriving = VecDeque::new();
        let mut asked = VecDeque::new();
        let mut twice = 0;
        for tick in 1..1_000 {
            let now = start + TICK * tick;
            for datagram in air.drain(..per_ms.min(air.len())) {
                arriving.push_back((now + ONE_WAY, datagram));
            }
            while arriving.front().is_some_and(|(at, _)| *at <= now) {
                let (_, datagram) = arriving.pop_front().unwrap();
                let (header, payload) = MediaHeader::decode(&datagram).unwrap();
                if let Some(at) = lost.iter().position(|index| *index == header.frag_index) {
                    lost.remove(at);
                    continue;
                }
                device.add_media(header, payload, now);
            }
            device.tick(now);
            if !device.take_ready().is_empty() {
                return (now - start, twice);
            }
            asked.extend(
                device
                    .take_nacks()
                    .into_iter()
                    .map(|nack| (now + ONE_WAY, nack)),
            );
            while asked.front().is_some_and(|(at, _)| *at <= now) {
                let (_, nack) = asked.pop_front().unwrap();
                let again = ring.resend(1, 1, count, &nack.missing, now);
                twice += again.len();
                air.extend(again);
            }
        }
        panic!("it never arrived");
    }

    /// Measured on 6 GHz Wi-Fi: a frame of 687 fragments took about 40 ms,
    /// and up to 830 of them went out again although none was lost.
    #[test]
    fn a_large_frame_over_slow_wifi_is_not_sent_twice() {
        for (count, per_ms) in [
            (687, 17),
            (290, 17),
            (170, 17),
            (170, 8),
            (170, 5),
            (280, 2),
            (280, 1),
        ] {
            let (took, twice) = deliver(count, per_ms, &[]);
            eprintln!("{count} fragments at {per_ms} per ms: {took:?}, {twice} sent twice");
            assert!(
                twice <= usize::from(count) / 2,
                "{count} at {per_ms}: {twice}"
            );
        }
    }

    #[test]
    fn a_large_frame_with_losses_is_still_repaired() {
        let end: Vec<u16> = (100..170).collect();
        for (lost, within) in [(&[0][..], 20), (&[5, 60, 61, 169], 40), (&end, 60)] {
            let (took, twice) = deliver(170, 17, lost);
            eprintln!("lost {}: {took:?}, {twice} sent twice", lost.len());
            assert!(took < Duration::from_millis(within), "{took:?}");
        }
    }
}
