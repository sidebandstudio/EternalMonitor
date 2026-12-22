//! Bounded, per-session storage of the exact first-transmission datagrams.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eternal_wire::v2::media::MEDIA_FLAG_RETRANSMIT;

const FRAME_LIMIT: usize = 96;
const BYTE_LIMIT: usize = 12 * 1024 * 1024;
// The iPad requests each fragment once, retries once after its RTT plus 5 ms,
// and once more after a WiFi stall. A longer interval would swallow the retry
// that replaces a lost resend.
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

struct StoredFrame {
    epoch: u32,
    seq: u32,
    stored_at: Instant,
    datagrams: Vec<Vec<u8>>,
    last_resend: Vec<Option<Instant>>,
    /// The fragments whose first request came while they were on their way.
    awaited: Vec<bool>,
    bytes: usize,
}

impl StoredFrame {
    /// Whether `missing` is the end of a frame that is still arriving. One
    /// frame period after its first fragment the iPad asks for all the rest,
    /// however large the frame and slow the Wi-Fi. That rest is on its way,
    /// and sending it again doubles the traffic just where Wi-Fi is at its
    /// limit. It is one unbroken row, in requests of [`REQUEST_LIMIT`]. If
    /// it was lost after all, the iPad asks again after its RTT plus 5 ms.
    fn still_arriving(&self, missing: &[u16], now: Instant) -> bool {
        let (Some(&first), Some(&last)) = (missing.first(), missing.last()) else {
            return false;
        };
        let (first, last) = (usize::from(first), usize::from(last));
        let goes_on = first > 0 && self.awaited.get(first - 1) == Some(&true);
        let ends = last + 1 == self.datagrams.len() && missing.len() > LONG_END;
        now.saturating_duration_since(self.stored_at) < ARRIVES_WITHIN
            && missing.windows(2).all(|pair| pair[0] + 1 == pair[1])
            && (missing.len() >= REQUEST_LIMIT || ends || goes_on)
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
            bytes: 0,
            frame_limit: FRAME_LIMIT,
            byte_limit: BYTE_LIMIT,
        }
    }
}

impl RetransmitRing {
    pub fn clear(&mut self) {
        self.frames.clear();
        self.bytes = 0;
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
            awaited: vec![false; datagrams.len()],
            datagrams,
            bytes,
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
    /// indices, fragments not sent yet and the first request for those
    /// [still arriving](StoredFrame::still_arriving). On a network that loses
    /// fragments the first request counts too: the iPad may ask only twice,
    /// and a request or its answer can be lost as well. Only byte 4 changes;
    /// the saved originals are never modified.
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
        let sent = match self.sending {
            Some((sending_epoch, sending_seq, next))
                if (sending_epoch, sending_seq) == (epoch, seq) =>
            {
                next
            }
            _ => frame.datagrams.len(),
        };
        if frame.has_hole(missing) {
            self.lost_at = Some(now);
        }
        let loses = self
            .lost_at
            .is_some_and(|at| now.saturating_duration_since(at) < LOSES_FOR);
        let still_arriving = !loses && frame.still_arriving(missing, now);
        let mut result = Vec::with_capacity(missing.len().min(REQUEST_LIMIT));
        for &index in missing.iter().take(REQUEST_LIMIT) {
            let index = usize::from(index);
            if index >= sent {
                continue;
            }
            let Some(original) = frame.datagrams.get(index) else {
                continue;
            };
            if frame.last_resend[index]
                .is_some_and(|last| now.saturating_duration_since(last) < RESEND_INTERVAL)
            {
                continue;
            }
            if still_arriving && !std::mem::replace(&mut frame.awaited[index], true) {
                continue;
            }
            let mut datagram = original.clone();
            if let Some(flags) = datagram.get_mut(4) {
                *flags |= MEDIA_FLAG_RETRANSMIT;
                frame.last_resend[index] = Some(now);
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
        assert_eq!(
            ring.resend(1, 7, 2, &[0], now + Duration::from_millis(5))
                .len(),
            1
        );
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
        // A frame this old isn't arriving any more.
        ring.insert(1, 8, frame(1, 8, 200));
        let late = now + 2 * ARRIVES_WITHIN;
        assert_eq!(ring.resend(1, 8, 200, &row(100, 164), late).len(), 64);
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
        for (count, per_ms) in [(687, 17), (290, 17), (170, 17), (170, 8), (170, 5)] {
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
