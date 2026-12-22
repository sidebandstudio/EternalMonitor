//! PC audio for a browser: the Opus packets every client gets, on RTP time.

use eternal_wire::v2::audio::AudioHeader;

use crate::audio::{FRAME_SAMPLES, SAMPLE_RATE};

/// RTP times for a run of packets. Within a run each packet is one frame
/// after the last by its number, so a lost one leaves its own gap and
/// capture jitter none; a new run starts at its capture time.
#[derive(Default)]
pub(super) struct AudioClock {
    /// The number and time of the run's latest packet.
    last: Option<(u32, u64)>,
}

impl AudioClock {
    pub fn at(&mut self, header: &AudioHeader) -> u64 {
        let frame = FRAME_SAMPLES as u64;
        let at = match self.last {
            // Numbers only go back when a new capture starts counting.
            Some((seq, at)) if !header.discontinuity && header.audio_seq > seq => {
                at + u64::from(header.audio_seq - seq) * frame
            }
            last => {
                let captured = header.capture_ts_us * u64::from(SAMPLE_RATE) / 1_000_000;
                last.map_or(captured, |(_, at)| captured.max(at + frame))
            }
        };
        self.last = Some((header.audio_seq, at));
        at
    }
}

/// The packet in an audio datagram of `session_id`.
pub(super) fn packet(datagram: &[u8], session_id: u32) -> Option<(AudioHeader, &[u8])> {
    AudioHeader::decode(datagram)
        .ok()
        .filter(|(header, _)| header.session_id == session_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(audio_seq: u32, capture_ts_us: u64, discontinuity: bool) -> AudioHeader {
        AudioHeader {
            session_id: 7,
            stream_epoch: 1,
            audio_seq,
            capture_ts_us,
            discontinuity,
        }
    }

    #[test]
    fn packets_are_a_frame_apart_and_a_new_run_starts_at_its_capture_time() {
        let mut clock = AudioClock::default();
        assert_eq!(clock.at(&header(0, 1_000_000, true)), 48_000);
        assert_eq!(clock.at(&header(1, 1_023_000, false)), 48_960);
        assert_eq!(
            clock.at(&header(4, 1_080_000, false)),
            51_840,
            "2 and 3 lost"
        );
        // Audio stopped for a second, then a new capture numbers from 0.
        assert_eq!(clock.at(&header(0, 2_000_000, false)), 96_000);
        assert_eq!(clock.at(&header(1, 2_020_000, false)), 96_960);
        // A run never starts inside the last one.
        assert_eq!(clock.at(&header(2, 2_020_000, true)), 97_920);
    }

    #[test]
    fn only_this_sessions_audio_is_a_packet() {
        let datagram = header(3, 0, false).encode(&[0xf8, 0xff, 0xfe]).unwrap();
        let (decoded, opus) = packet(&datagram, 7).unwrap();
        assert_eq!((decoded.audio_seq, opus), (3, &[0xf8, 0xff, 0xfe][..]));
        assert!(packet(&datagram, 8).is_none());
        assert!(packet(&[1, 2, 3], 7).is_none());
    }
}
