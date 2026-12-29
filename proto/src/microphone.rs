//! Microphone extension for a paired v3 screen with RIGHT_CAMERA.
//! An offer advertises support, never consent. The iPad decides whether to
//! send audio and stops if the Windows offer expires. One frame is 10 ms.
pub const OFFER: u8 = 0x66;
pub const PCM: u8 = 0x67;
pub const STOP: u8 = 0x68;
pub const SAMPLES: usize = 441;

pub fn offer(available: bool) -> [u8; 2] {
    [1, u8::from(available)]
}

#[derive(Debug, PartialEq)]
pub enum Message<'a> {
    Samples(u32, &'a [u8]),
    Stop,
}

pub fn parse(kind: u8, data: &[u8]) -> Option<Message<'_>> {
    match kind {
        PCM if data.len() == 4 + SAMPLES * 2 => {
            let seq = u32::from_le_bytes(data[..4].try_into().ok()?);
            Some(Message::Samples(seq, &data[4..]))
        }
        STOP if data == [1] => Some(Message::Stop),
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
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0], (OFFER, offer(true).to_vec()));
        assert_eq!(rows[1], (OFFER, offer(false).to_vec()));
        assert_eq!(parse(rows[2].0, &rows[2].1), Some(Message::Stop));
        let (kind, frame) = &rows[3];
        assert_eq!(
            parse(*kind, frame),
            Some(Message::Samples(0x12345678, &[0; 882]))
        );
        assert_eq!(parse(*kind, &frame[1..]), None);
        assert_eq!(parse(STOP, &[0]), None);
        assert_eq!(parse(OFFER, &offer(true)), None);
    }
}
