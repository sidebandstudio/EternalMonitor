//! Microphone extension for a paired v3 screen with RIGHT_CAMERA, which stands
//! for pictures and sound. The sealed messages have types that a peer without
//! the extension drops. The device says first that it can send one ([`CAPABLE`]);
//! only then does the host offer to take it. An offer advertises support, never
//! consent. The iPad decides whether to send audio and stops if the Windows
//! offer expires. One frame is 10 ms.
//!
//! Records can arrive out of order. The order of [`PCM`] and [`STOP`] is their
//! record counters': a STOP ends what was sent before it, and nothing else.
pub const OFFER: u8 = 0x66;
pub const PCM: u8 = 0x67;
pub const STOP: u8 = 0x68;
/// Repeated until the first offer, at most a few times.
pub const CAPABLE: u8 = 0x69;
pub const SAMPLES: usize = 441;

/// Version 2 offers carry the PC's stop count. A cable takeover can lose
/// the unavailable offer from the old session, but a saved preference must
/// still wait for a tap when the count changes. The count grants no rights.
pub const OFFER_VERSION: u8 = 2;

pub fn offer(available: bool, stops: u32) -> [u8; 6] {
    let [a, b, c, d] = stops.to_le_bytes();
    [OFFER_VERSION, u8::from(available), a, b, c, d]
}

#[derive(Debug, PartialEq)]
pub enum Message<'a> {
    /// The device's count of its frames, and the frame.
    Samples(u32, &'a [u8]),
    Stop,
    Capable,
}

pub fn parse(kind: u8, data: &[u8]) -> Option<Message<'_>> {
    match kind {
        PCM if data.len() == 4 + SAMPLES * 2 => {
            let seq = u32::from_le_bytes(data[..4].try_into().ok()?);
            Some(Message::Samples(seq, &data[4..]))
        }
        STOP if data == [1] => Some(Message::Stop),
        CAPABLE if data == [OFFER_VERSION] => Some(Message::Capable),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microphone_vectors() {
        let rows: Vec<_> = include_str!("../testdata/mic_vectors.txt")
            .lines()
            .map(|line| {
                let (kind, body) = line.split_once(' ').unwrap();
                let data: Vec<u8> = (0..body.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&body[i..i + 2], 16).unwrap())
                    .collect();
                (u8::from_str_radix(kind, 16).unwrap(), data)
            })
            .collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0], (OFFER, offer(true, 0x12345678).to_vec()));
        assert_eq!(rows[1], (OFFER, offer(false, 0x12345679).to_vec()));
        assert_eq!(parse(rows[2].0, &rows[2].1), Some(Message::Stop));
        let (kind, frame) = &rows[3];
        let pcm: Vec<u8> = (0..SAMPLES as i16)
            .flat_map(|i| ((i - 220) * 148).to_le_bytes())
            .collect();
        assert_eq!(
            parse(*kind, frame),
            Some(Message::Samples(0x12345678, &pcm))
        );
        assert_eq!(parse(rows[4].0, &rows[4].1), Some(Message::Capable));
        assert_eq!(parse(*kind, &frame[1..]), None);
        for kind in [STOP, CAPABLE] {
            for bad in [&[][..], &[0], &[3], &[1, 1], &[2, 0]] {
                assert_eq!(parse(kind, bad), None);
            }
        }
        assert_eq!(parse(STOP, &[2]), None);
        assert_eq!(parse(CAPABLE, &[1]), None);
        assert_eq!(parse(OFFER, &offer(true, 0)), None);
    }
    /// Every type goes to a device with the right to it, and no older peer
    /// takes one for a message it knows.
    #[test]
    fn older_peers_drop_the_microphones_messages() {
        for kind in [OFFER, PCM, STOP, CAPABLE] {
            assert!(crate::v3::wire::CAMERA_INNER_TYPES.contains(&kind));
            assert!(!(crate::camera::wire::PIECE..=crate::camera::wire::SPARE).contains(&kind));
            assert_eq!(crate::v2::PacketType::from_u8(kind), None);
        }
    }
}
