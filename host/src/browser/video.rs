//! Which pictures a browser gets, when, and when to ask for a keyframe.

use std::time::{Duration, Instant};

use eternal_wire::h264::contains_nal_type;
use eternal_wire::v2::control::{KeyframeReason, KeyframeRequest};

use crate::transport::browser::AccessUnit;
use crate::transport::session::KEYFRAME_REQUEST_MIN_INTERVAL;

/// RTP's clock for video.
pub(super) const CLOCK_HZ: u64 = 90_000;
const NAL_SPS: u8 = 7;

/// The shortest time between two requests: just past the session's own
/// limit, so it grants each one.
const REQUEST_GAP: Duration =
    KEYFRAME_REQUEST_MIN_INTERVAL.saturating_add(Duration::from_millis(50));
/// How long to wait for the keyframe before asking again, doubled each time.
/// An encoder that reopens for a keyframe takes most of a second.
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(4);

/// Follows one session's pictures.
pub(super) struct VideoFeed {
    session_id: u32,
    /// The epoch and number of the last picture seen.
    position: Option<(u32, u32)>,
    awaiting_keyframe: bool,
    requests: KeyframeRequests,
    clock: RtpClock,
}

impl VideoFeed {
    /// The session has just asked for this browser's first keyframe itself.
    pub fn new(session_id: u32, now: Instant) -> Self {
        let mut requests = KeyframeRequests::default();
        requests.want(now);
        requests.ask(now);
        Self {
            session_id,
            position: None,
            awaiting_keyframe: true,
            requests,
            clock: RtpClock::default(),
        }
    }

    /// The RTP time to send `picture` at, or None to leave it out: a picture
    /// after a gap or from a new epoch shows nothing until a keyframe.
    pub fn take(&mut self, picture: &AccessUnit, now: Instant) -> Option<u64> {
        if picture.session_id != self.session_id {
            return None;
        }
        let at = (picture.stream_epoch, picture.frame_seq);
        let follows = self
            .position
            .is_some_and(|(epoch, seq)| at == (epoch, seq.wrapping_add(1)));
        self.position = Some(at);
        if !follows {
            self.awaiting_keyframe = true;
        }
        if self.awaiting_keyframe {
            if !starts_h264(picture) {
                self.requests.want(now);
                return None;
            }
            self.awaiting_keyframe = false;
        }
        if picture.is_keyframe {
            self.requests.arrived();
        }
        Some(self.clock.at(picture.captured))
    }

    /// The browser says it cannot decode without a keyframe. It still gets
    /// the pictures until then, which is no worse than none.
    pub fn browser_needs_keyframe(&mut self, now: Instant) {
        self.requests.want(now);
    }

    /// A picture [`Self::take`] let through did not go out.
    pub fn lost(&mut self, now: Instant) {
        self.awaiting_keyframe = true;
        self.requests.want(now);
    }

    /// When the next request is due, if a keyframe is needed.
    pub fn request_due(&self) -> Option<Instant> {
        self.requests.due()
    }

    pub fn request(&mut self, now: Instant) -> Option<KeyframeRequest> {
        self.requests.ask(now).then(|| KeyframeRequest {
            stream_epoch: self.position.map_or(0, |(epoch, _)| epoch),
            last_complete_seq: 0,
            reason: if self.awaiting_keyframe {
                KeyframeReason::GapLoss
            } else {
                KeyframeReason::DecodeError
            },
            max_media_dgram: 0,
        })
    }
}

/// Whether a decoder can start here: an H.264 keyframe with its parameter
/// sets. One an encoder made before it left HEVC for this browser is not.
fn starts_h264(picture: &AccessUnit) -> bool {
    picture.is_keyframe && contains_nal_type(&picture.data, NAL_SPS)
}

/// One keyframe request at a time, and never two within [`REQUEST_GAP`]:
/// some encoders reopen for each keyframe, which costs a stutter.
#[derive(Default)]
struct KeyframeRequests {
    /// Since when a keyframe is needed.
    wanted: Option<Instant>,
    asked: Option<Instant>,
    /// How long after `asked` the next request may go.
    wait: Duration,
}

impl KeyframeRequests {
    fn want(&mut self, now: Instant) {
        if self.wanted.is_none() {
            self.wanted = Some(now);
            self.wait = REQUEST_GAP;
        }
    }

    /// A keyframe went to the browser, whoever asked for it.
    fn arrived(&mut self) {
        self.wanted = None;
    }

    fn due(&self) -> Option<Instant> {
        let wanted = self.wanted?;
        Some(self.asked.map_or(wanted, |asked| asked + self.wait))
    }

    fn ask(&mut self, now: Instant) -> bool {
        if self.due().is_none_or(|due| now < due) {
            return false;
        }
        self.wait = if self.wait < RETRY_FIRST {
            RETRY_FIRST
        } else {
            (self.wait * 2).min(RETRY_LAST)
        };
        self.asked = Some(now);
        true
    }
}

/// RTP time from capture times. A desktop's pictures come irregularly, so
/// each carries its own time rather than the last one's plus a frame.
#[derive(Default)]
struct RtpClock {
    origin: Option<Instant>,
    last: u64,
}

impl RtpClock {
    fn at(&mut self, captured: Instant) -> u64 {
        let Some(origin) = self.origin else {
            self.origin = Some(captured);
            return 0;
        };
        let elapsed = captured.saturating_duration_since(origin);
        let ticks = (elapsed.as_nanos() * u128::from(CLOCK_HZ) + 500_000_000) / 1_000_000_000;
        self.last = (ticks as u64).max(self.last + 1);
        self.last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEYFRAME: &[u8] = &[
        0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 1, 0, 0, 0, 1, 0x65, 1,
    ];
    const HEVC_KEYFRAME: &[u8] = &[
        0, 0, 0, 1, 0x40, 1, 0, 0, 0, 1, 0x42, 1, 0, 0, 0, 1, 0x26, 1,
    ];

    fn picture(epoch: u32, seq: u32, data: &[u8], captured: Instant) -> AccessUnit {
        AccessUnit {
            session_id: 7,
            stream_epoch: epoch,
            frame_seq: seq,
            is_keyframe: data == KEYFRAME || data == HEVC_KEYFRAME,
            captured,
            data: data.to_vec(),
        }
    }

    fn delta() -> Vec<u8> {
        vec![0, 0, 0, 1, 0x41, 1]
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_picture_starts_at_an_h264_keyframe_and_restarts_after_a_gap() {
        let now = Instant::now();
        let mut feed = VideoFeed::new(7, now);
        let mut sent =
            |epoch, seq, data: &[u8]| feed.take(&picture(epoch, seq, data, now), now).is_some();
        assert!(!sent(1, 1, &delta()));
        assert!(!sent(1, 2, HEVC_KEYFRAME), "the last client's codec");
        assert!(!sent(1, 3, &delta()));
        assert!(sent(1, 4, KEYFRAME));
        assert!(sent(1, 5, &delta()));
        assert!(!sent(1, 7, &delta()), "picture 6 never came");
        assert!(!sent(1, 8, &delta()));
        assert!(sent(1, 9, KEYFRAME));
        assert!(!sent(2, 10, &delta()), "a new epoch");
        assert!(sent(2, 11, KEYFRAME));
        let mut other = picture(2, 12, KEYFRAME, now);
        other.session_id = 8;
        assert!(feed.take(&other, now).is_none());
    }

    /// Both what a slow encoder and what a browser that keeps asking get.
    #[test]
    fn one_keyframe_request_goes_at_a_time() {
        let start = Instant::now();
        let mut feed = VideoFeed::new(7, start);
        // The session asked already. While none comes, ask ever less often.
        let mut asked = Vec::new();
        for tick in 0..1200 {
            let now = start + ms(tick * 10);
            feed.browser_needs_keyframe(now);
            if feed.request(now).is_some() {
                asked.push(tick * 10);
            }
        }
        assert_eq!(asked, [1000, 3000, 7000, 11000]);

        // A keyframe answers every request made before it.
        let now = start + ms(12_000);
        assert!(feed.take(&picture(1, 1, KEYFRAME, now), now).is_some());
        assert_eq!(feed.request_due(), None);
        // The next need asks at once, the one after waits out the gap.
        assert!(feed.request(now).is_none());
        feed.browser_needs_keyframe(now);
        let request = feed.request(now).unwrap();
        assert_eq!(request.reason, KeyframeReason::DecodeError);
        assert_eq!(request.stream_epoch, 1);
        let later = now + ms(100);
        assert!(feed.take(&picture(1, 2, KEYFRAME, later), later).is_some());
        feed.browser_needs_keyframe(later);
        assert!(feed.request(later).is_none());
        assert_eq!(feed.request_due(), Some(now + REQUEST_GAP));
        assert!(feed.request(now + REQUEST_GAP).is_some());
        const { assert!(REQUEST_GAP.as_millis() > KEYFRAME_REQUEST_MIN_INTERVAL.as_millis()) };
    }

    #[test]
    fn a_picture_that_did_not_go_out_needs_a_keyframe() {
        let now = Instant::now();
        let mut feed = VideoFeed::new(7, now);
        assert!(feed.take(&picture(1, 1, KEYFRAME, now), now).is_some());
        feed.lost(now);
        assert!(feed.request_due().is_some());
        assert!(feed.take(&picture(1, 2, &delta(), now), now).is_none());
        assert!(feed.take(&picture(1, 3, KEYFRAME, now), now).is_some());
        assert_eq!(feed.request_due(), None);
    }

    #[test]
    fn rtp_time_follows_the_capture_time() {
        let mut clock = RtpClock::default();
        let start = Instant::now();
        let mut at = |micros| clock.at(start + Duration::from_micros(micros));
        assert_eq!(at(0), 0);
        // An idle desktop, then motion: no frame of lag, no drift.
        assert_eq!(at(750_000), 67_500);
        assert_eq!(at(766_667), 69_000);
        assert_eq!(at(3_600_000_000), 324_000_000);
        // Two pictures never share a time, whatever their captures say.
        assert_eq!(at(3_600_000_000), 324_000_001);
        assert_eq!(at(1_000), 324_000_002);
    }
}
