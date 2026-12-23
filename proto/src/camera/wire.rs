//! The messages about the camera, between the device and the host.
//!
//! They exist only as bodies of sealed records in a private connection, each
//! under an inner type of its own. There is no form of them for an open one.
//!
//! | Type | From | Body |
//! | --- | --- | --- |
//! | `0x60` [`PIECE`] | device | a piece of an encoded picture |
//! | `0x61` [`Wanted`] | host | whether a program wants the camera |
//! | `0x62` [`State`] | device | what the camera does |
//! | `0x63` [`Missing`] | host | pieces to send again |
//! | `0x64` [`Report`] | host | what arrived |
//! | `0x65` [`SPARE`] | device | a piece that stands in for a lost one ([`super::spare`]) |
//!
//! **Nothing here starts the camera.** The host says that it is wanted; the
//! person starts it on the device, each time. The host can end its wish, which
//! also stops the camera.
//!
//! Any message can get lost. [`Wanted`] is repeated while something is wanted
//! or the camera runs, and the device answers each with its [`State`].
//!
//! All integers are little-endian. A newer version may append to a body, and a
//! reader ignores what it doesn't know, except to [`PIECE`], [`Missing`] and
//! [`SPARE`], which end in a list.

use crate::name;
use crate::v2::media::{MediaHeader, MAX_FRAG_COUNT, MEDIA_FLAG_KEYFRAME, MEDIA_FLAG_RETRANSMIT};
use crate::v2::WireError;

pub const PIECE: u8 = 0x60;
pub const WANTED: u8 = 0x61;
pub const STATE: u8 = 0x62;
pub const MISSING: u8 = 0x63;
pub const REPORT: u8 = 0x64;
pub const SPARE: u8 = 0x65;

/// `flags u8, epoch u32, picture u32, piece u16, pieces u16, time u64`, then
/// H.264 with start codes. `flags` are v2 media's.
pub const PIECE_HEADER_SIZE: usize = 21;
/// Most pieces one [`Missing`] names.
pub const MAX_MISSING: usize = 64;
/// The longest name of a program, in bytes.
const MAX_PROGRAM: usize = 120;

/// One piece's header, as v2 media's, so that the same code puts pictures
/// together. A record names the session, so `session_id` is 1 here.
pub fn read_piece(body: &[u8]) -> Result<(MediaHeader, &[u8]), WireError> {
    let mut r = Reader(body);
    let flags = r.u8()?;
    let header = MediaHeader {
        session_id: 1,
        stream_epoch: r.u32()?,
        frame_seq: r.u32()?,
        frag_index: r.u16()?,
        frag_count: r.u16()?,
        is_keyframe: flags & MEDIA_FLAG_KEYFRAME != 0,
        is_retransmit: flags & MEDIA_FLAG_RETRANSMIT != 0,
        capture_ts_us: r.u64()?,
        payload_len: u16::try_from(r.0.len()).map_err(|_| WireError::LengthMismatch)?,
    };
    if header.stream_epoch == 0 {
        return Err(WireError::InvalidField("epoch"));
    }
    if header.frag_count == 0
        || header.frag_count > MAX_FRAG_COUNT
        || header.frag_index >= header.frag_count
    {
        return Err(WireError::InvalidField("piece"));
    }
    Ok((header, r.0))
}

pub fn write_piece(header: &MediaHeader, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(PIECE_HEADER_SIZE + payload.len());
    body.push(
        if header.is_keyframe {
            MEDIA_FLAG_KEYFRAME
        } else {
            0
        } | if header.is_retransmit {
            MEDIA_FLAG_RETRANSMIT
        } else {
            0
        },
    );
    body.extend_from_slice(&header.stream_epoch.to_le_bytes());
    body.extend_from_slice(&header.frame_seq.to_le_bytes());
    body.extend_from_slice(&header.frag_index.to_le_bytes());
    body.extend_from_slice(&header.frag_count.to_le_bytes());
    body.extend_from_slice(&header.capture_ts_us.to_le_bytes());
    body.extend_from_slice(payload);
    body
}

/// `wish u32, height u16, length u8`, then so many bytes of the program's name,
/// then `question u32, refused u8, length u8` and the other program's name.
/// Without another one, the question is 0.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wanted {
    /// Each time a program begins to want the camera has a number of its own,
    /// so that an answer holds for that time only. 0: nothing is wanted, and a
    /// camera that runs stops.
    pub wish: u32,
    /// The lines of the picture the program takes. More is never needed.
    pub height: u16,
    /// What the program calls itself, for the question. Any program can call
    /// itself anything. `None` when it isn't known.
    pub program: Option<String>,
    /// Another program that wants to see this camera. Until the person lets it
    /// or it is gone, no program sees it.
    pub other: Option<Other>,
}

/// A program that joined another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Other {
    /// Each question has a number of its own, which is not 0.
    pub question: u32,
    /// The person said no, and it is still there. The device says what helps.
    pub is_refused: bool,
    /// What it calls itself, as [`Wanted::program`].
    pub program: Option<String>,
}

impl Wanted {
    pub fn write(&self) -> Vec<u8> {
        let mut body = self.wish.to_le_bytes().to_vec();
        body.extend_from_slice(&self.height.to_le_bytes());
        write_name(&mut body, self.program.as_deref());
        let other = self.other.as_ref();
        body.extend_from_slice(&other.map_or(0, |other| other.question).to_le_bytes());
        body.push(other.is_some_and(|other| other.is_refused).into());
        write_name(&mut body, other.and_then(|other| other.program.as_deref()));
        body
    }

    pub fn read(body: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader(body);
        let (wish, height, program) = (r.u32()?, r.u16()?, r.name()?);
        let other = Other {
            question: r.u32()?,
            is_refused: r.u8()? == 1,
            program: r.name()?,
        };
        Ok(Self {
            wish,
            height,
            program,
            other: Some(other).filter(|other| other.question > 0),
        })
    }
}

fn write_name(body: &mut Vec<u8>, name: Option<&str>) {
    let name = name::clean(name.unwrap_or(""), Some(MAX_PROGRAM));
    body.push(name.len() as u8);
    body.extend_from_slice(name.as_bytes());
}

/// What the camera does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Doing {
    /// Off, and nobody was asked: nothing is wanted, or the person stopped it.
    Off = 0,
    /// The question is on the device's screen.
    Asking = 1,
    /// The person said not now.
    NotNow = 2,
    /// The camera sends pictures.
    On = 3,
    /// The device's settings don't let the app use the camera.
    NotAllowed = 4,
    /// It was on and gave no picture, so it is off again.
    NoPicture = 5,
    /// The person switched the camera off in the app's settings there, so
    /// nobody is asked.
    SwitchedOff = 6,
}

/// Which camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Side {
    Front = 0,
    Back = 1,
}

/// `wish u32, doing u8, side u8, epoch u32, question u32, may see u8`. The
/// question is 0 until the person answered about [`Wanted::other`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    /// The wish this answers.
    pub wish: u32,
    pub doing: Doing,
    pub side: Side,
    /// With [`Doing::On`]: the pictures that belong to it. Grows with each
    /// start and each change of the picture's shape.
    pub epoch: u32,
    /// Whether the program of the question with this number may see it, too.
    pub other: Option<(u32, bool)>,
}

impl State {
    pub fn write(self) -> Vec<u8> {
        let mut body = self.wish.to_le_bytes().to_vec();
        body.extend_from_slice(&[self.doing as u8, self.side as u8]);
        body.extend_from_slice(&self.epoch.to_le_bytes());
        let (question, may_see) = self.other.unwrap_or_default();
        body.extend_from_slice(&question.to_le_bytes());
        body.push(u8::from(may_see));
        body
    }

    pub fn read(body: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader(body);
        Ok(Self {
            wish: r.u32()?,
            doing: match r.u8()? {
                0 => Doing::Off,
                1 => Doing::Asking,
                2 => Doing::NotNow,
                3 => Doing::On,
                4 => Doing::NotAllowed,
                5 => Doing::NoPicture,
                6 => Doing::SwitchedOff,
                _ => return Err(WireError::InvalidField("doing")),
            },
            side: match r.u8()? {
                0 => Side::Front,
                1 => Side::Back,
                _ => return Err(WireError::InvalidField("side")),
            },
            epoch: r.u32()?,
            other: Some((r.u32()?, r.u8()? == 1)).filter(|(question, _)| *question > 0),
        })
    }
}

/// `epoch u32, picture u32, pieces u16`, then one u16 for each missing piece,
/// 1 to [`MAX_MISSING`] of them. When nothing of the picture arrived, so that
/// nobody here knows how many pieces it has: 0, and no list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missing {
    pub epoch: u32,
    pub picture: u32,
    /// How many the picture has, or 0: all of it is missing.
    pub pieces: u16,
    pub missing: Vec<u16>,
}

impl Missing {
    pub fn write(&self) -> Vec<u8> {
        let mut body = self.epoch.to_le_bytes().to_vec();
        body.extend_from_slice(&self.picture.to_le_bytes());
        body.extend_from_slice(&self.pieces.to_le_bytes());
        for piece in self.missing.iter().take(MAX_MISSING) {
            body.extend_from_slice(&piece.to_le_bytes());
        }
        body
    }

    pub fn read(body: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader(body);
        let (epoch, picture, pieces) = (r.u32()?, r.u32()?, r.u16()?);
        let missing: Vec<u16> =
            r.0.as_chunks()
                .0
                .iter()
                .map(|two| u16::from_le_bytes(*two))
                .collect();
        if missing.is_empty() != (pieces == 0)
            || missing.len() > MAX_MISSING
            || missing.iter().any(|piece| *piece >= pieces)
        {
            return Err(WireError::InvalidField("missing"));
        }
        Ok(Self {
            epoch,
            picture,
            pieces,
            missing,
        })
    }
}

/// `epoch u32, newest u32, received u32, missed u32, flags u8`. Sent twice a
/// second, and at once when a whole picture is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    pub epoch: u32,
    /// The newest picture that arrived whole.
    pub newest: u32,
    /// Pieces that came at the first try, and that didn't, since the epoch
    /// began. One that came when it was sent again is still missed: this says
    /// how good the network is.
    pub received: u32,
    pub missed: u32,
    /// Bit 0: nothing can be shown until a picture that stands alone comes.
    pub needs_whole_picture: bool,
}

impl Report {
    pub fn write(self) -> Vec<u8> {
        let mut body = Vec::with_capacity(17);
        for value in [self.epoch, self.newest, self.received, self.missed] {
            body.extend_from_slice(&value.to_le_bytes());
        }
        body.push(u8::from(self.needs_whole_picture));
        body
    }

    pub fn read(body: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader(body);
        Ok(Self {
            epoch: r.u32()?,
            newest: r.u32()?,
            received: r.u32()?,
            missed: r.u32()?,
            needs_whole_picture: r.u8()? & 1 != 0,
        })
    }
}

/// What is left of a body.
struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let (bytes, rest) = self.0.split_first_chunk().ok_or(WireError::Truncated)?;
        self.0 = rest;
        Ok(*bytes)
    }

    fn u8(&mut self) -> Result<u8, WireError> {
        self.take().map(u8::from_le_bytes)
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        self.take().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, WireError> {
        self.take().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, WireError> {
        self.take().map(u64::from_le_bytes)
    }

    /// Its length, then so many bytes. `None` when nothing of it could be read.
    fn name(&mut self) -> Result<Option<String>, WireError> {
        let length = usize::from(self.u8()?);
        let (name, rest) = self
            .0
            .split_at_checked(length)
            .ok_or(WireError::Truncated)?;
        self.0 = rest;
        let name = name::clean(&String::from_utf8_lossy(name), Some(MAX_PROGRAM));
        Ok(Some(name).filter(|name| !name.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::super::spare::spares;
    use super::*;

    fn samples() -> [(u8, Vec<u8>); 6] {
        let header = MediaHeader {
            session_id: 1,
            stream_epoch: 3,
            frame_seq: 0x0102_0304,
            frag_index: 2,
            frag_count: 9,
            is_keyframe: true,
            is_retransmit: true,
            capture_ts_us: 0x1122_3344_5566,
            payload_len: 3,
        };
        [
            (PIECE, write_piece(&header, &[7, 8, 9])),
            (
                WANTED,
                Wanted {
                    wish: 258,
                    height: 720,
                    program: Some("Größer".into()),
                    other: Some(Other {
                        question: 259,
                        is_refused: true,
                        program: Some("Más".into()),
                    }),
                }
                .write(),
            ),
            (
                STATE,
                State {
                    wish: 258,
                    doing: Doing::On,
                    side: Side::Back,
                    epoch: 3,
                    other: Some((259, true)),
                }
                .write(),
            ),
            (
                MISSING,
                Missing {
                    epoch: 3,
                    picture: 515,
                    pieces: 9,
                    missing: vec![0, 4, 8],
                }
                .write(),
            ),
            (
                REPORT,
                Report {
                    epoch: 3,
                    newest: 515,
                    received: 70_000,
                    missed: 300,
                    needs_whole_picture: true,
                }
                .write(),
            ),
            (SPARE, spare()),
        ]
    }

    /// The one for a picture of three pieces.
    fn spare() -> Vec<u8> {
        let header = |index| MediaHeader {
            session_id: 1,
            stream_epoch: 3,
            frame_seq: 0x0102_0304,
            frag_index: index,
            frag_count: 3,
            is_keyframe: true,
            is_retransmit: false,
            capture_ts_us: 0x1122_3344_5566,
            payload_len: 0,
        };
        let pieces: Vec<_> = [&[1, 2, 3, 4][..], &[5, 6, 7, 8], &[9]]
            .iter()
            .zip(0..)
            .map(|(payload, index)| write_piece(&header(index), payload))
            .collect();
        spares(&pieces).remove(0)
    }

    fn read(kind: u8, body: &[u8]) -> Result<Vec<u8>, WireError> {
        Ok(match kind {
            PIECE | SPARE => {
                let (header, payload) = read_piece(body)?;
                write_piece(&header, payload)
            }
            WANTED => Wanted::read(body)?.write(),
            STATE => State::read(body)?.write(),
            MISSING => Missing::read(body)?.write(),
            _ => Report::read(body)?.write(),
        })
    }

    /// `testdata/camera_vectors.txt` holds the same bodies for the iPad's
    /// tests. `UPDATE_GOLDEN=1` writes it.
    #[test]
    fn bodies_are_the_ones_the_device_knows() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/camera_vectors.txt");
        let lines: String = samples()
            .iter()
            .map(|(kind, body)| {
                let hex: String = body.iter().map(|b| format!("{b:02x}")).collect();
                format!("{kind:02x} {hex}\n")
            })
            .collect();
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, &lines).unwrap();
        }
        let known = std::fs::read_to_string(&path).unwrap();
        assert_eq!(known.replace("\r\n", "\n"), lines);
    }

    #[test]
    fn a_body_reads_back_and_a_short_one_is_refused() {
        for (kind, body) in samples() {
            assert_eq!(read(kind, &body).as_ref(), Ok(&body), "{kind:#x}");
            let fixed = match kind {
                PIECE | SPARE => PIECE_HEADER_SIZE,
                MISSING => 12,
                _ => body.len(),
            };
            for length in 0..fixed {
                assert!(read(kind, &body[..length]).is_err(), "{kind:#x} {length}");
            }
            // A newer version may append to any but a picture's piece.
            if !matches!(kind, PIECE | MISSING | SPARE) {
                let longer = [&body[..], &[1, 2]].concat();
                assert_eq!(read(kind, &longer), Ok(body));
            }
        }
    }

    /// The device shows it to the person in a sentence.
    #[test]
    fn a_programs_name_is_one_line_of_words() {
        let wanted = |program: &str| Wanted {
            program: Some(program.into()),
            ..Wanted::default()
        };
        let read = |body: &[u8]| Wanted::read(body).unwrap().program;
        for (called, shown) in [
            ("Video\n\u{202E}Call ", Some("Video Call")),
            ("\u{200B}", None),
        ] {
            assert_eq!(read(&wanted(called).write()).as_deref(), shown);
            // Also from a PC that sends it as it is.
            let mut body = Wanted::default().write();
            body[6] = called.len() as u8;
            body.splice(7..7, called.bytes());
            assert_eq!(read(&body).as_deref(), shown);
        }
        let long = read(&wanted(&"界".repeat(90)).write()).unwrap();
        assert!(long.ends_with('…') && long.len() <= MAX_PROGRAM);
    }

    #[test]
    fn pieces_outside_their_picture_are_refused() {
        let (header, payload) = (read_piece(&samples()[0].1).unwrap().0, [7, 8, 9].as_slice());
        for wrong in [
            MediaHeader {
                frag_index: 9,
                ..header
            },
            MediaHeader {
                frag_count: 0,
                frag_index: 0,
                ..header
            },
            MediaHeader {
                frag_count: MAX_FRAG_COUNT + 1,
                ..header
            },
            MediaHeader {
                stream_epoch: 0,
                ..header
            },
        ] {
            assert!(read_piece(&write_piece(&wrong, payload)).is_err());
        }
        let missing = |pieces, missing| Missing {
            epoch: 1,
            picture: 1,
            pieces,
            missing,
        };
        assert!(Missing::read(&missing(3, vec![3]).write()).is_err());
        assert!(Missing::read(&missing(3, vec![]).write()).is_err());
        assert!(Missing::read(&missing(0, vec![]).write()).is_ok());
    }
}
