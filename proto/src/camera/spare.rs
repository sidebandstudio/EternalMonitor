//! A spare piece for every eight of a picture, so that one that gets lost is
//! there again without asking the device, which takes a whole way and back.
//!
//! A picture's pieces are dealt to groups like cards, so that several lost in
//! a row are in different groups. A group's spare piece is all its pieces
//! exclusive-ored: with all but one of them that gives the last. Shorter ones
//! count as if zeros followed.
//!
//! Its body is a piece's, with the group's number for the piece's. What
//! follows the header is the pieces' lengths, `u16`, and then their bytes,
//! each exclusive-ored.

use std::collections::BTreeMap;

use super::wire::{read_piece, write_piece};
use crate::v2::media::MediaHeader;

/// The most pieces in a group.
const GROUP: u16 = 8;
/// How many pictures to keep the groups of. A spare piece follows its
/// picture's pieces at once.
const PICTURES: usize = 6;

/// How many groups, and spare pieces, a picture of so many pieces has. Piece
/// `n` is in group `n % groups`.
fn groups(pieces: u16) -> u16 {
    pieces.div_ceil(GROUP)
}

/// The spare pieces' bodies for a picture whose pieces have these bodies.
pub fn spares(pieces: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let pieces: Vec<_> = pieces
        .iter()
        .map(|body| read_piece(body).unwrap())
        .collect();
    let mut spares = vec![Group::default(); groups(pieces.len() as u16).into()];
    let count = spares.len();
    for (index, (_, payload)) in pieces.iter().enumerate() {
        spares[index % count].add(payload.len() as u16, payload);
    }
    let body = |(group, spare): (usize, &Group)| {
        let header = MediaHeader {
            frag_index: group as u16,
            ..pieces[0].0
        };
        let payload = [&spare.lengths.to_le_bytes(), &spare.bytes[..]].concat();
        write_piece(&header, &payload)
    };
    spares.iter().enumerate().map(body).collect()
}

/// Makes the pieces that are missing, from those that came and the spare ones.
#[derive(Default)]
pub struct Rebuilder {
    /// The newest pictures': how many pieces each has, and its groups.
    pictures: BTreeMap<u32, (u16, Vec<Group>)>,
}

/// What came of a group, exclusive-ored.
#[derive(Clone, Default)]
struct Group {
    lengths: u16,
    bytes: Vec<u8>,
    /// A bit for each piece that came, and whether the spare one did.
    came: u8,
    has_spare: bool,
}

impl Group {
    fn add(&mut self, lengths: u16, bytes: &[u8]) {
        self.lengths ^= lengths;
        if self.bytes.len() < bytes.len() {
            self.bytes.resize(bytes.len(), 0);
        }
        for (sum, byte) in self.bytes.iter_mut().zip(bytes) {
            *sum ^= byte;
        }
    }
}

impl Rebuilder {
    /// A piece came, or a spare one. Gives the one that is there with it.
    pub fn add(
        &mut self,
        header: &MediaHeader,
        payload: &[u8],
        is_spare: bool,
    ) -> Option<(MediaHeader, Vec<u8>)> {
        let (picture, pieces) = (header.frame_seq, header.frag_count);
        let groups = groups(pieces);
        if self.pictures.len() == PICTURES && !self.pictures.contains_key(&picture) {
            if self.pictures.first_key_value()?.0 > &picture {
                return None;
            }
            self.pictures.pop_first();
        }
        let (known, all) = self
            .pictures
            .entry(picture)
            .or_insert_with(|| (pieces, vec![Group::default(); groups.into()]));
        if *known != pieces {
            return None;
        }
        let number = header.frag_index % groups;
        let group = &mut all[usize::from(number)];
        if is_spare {
            let (lengths, bytes) = payload.split_first_chunk()?;
            if std::mem::replace(&mut group.has_spare, true) {
                return None;
            }
            group.add(u16::from_le_bytes(*lengths), bytes);
        } else {
            let bit = 1 << (header.frag_index / groups);
            if group.came & bit != 0 {
                return None;
            }
            group.came |= bit;
            group.add(payload.len() as u16, payload);
        }
        // The group's pieces, as bits.
        let size = (pieces - number).div_ceil(groups);
        let missing = !group.came & (u8::MAX >> (GROUP - size));
        if !group.has_spare || missing.count_ones() != 1 {
            return None;
        }
        group.came |= missing;
        let bytes = group.bytes.get(..group.lengths.into())?.to_vec();
        let header = MediaHeader {
            frag_index: number + missing.trailing_zeros() as u16 * groups,
            payload_len: group.lengths,
            // It didn't come at the first try.
            is_retransmit: true,
            ..*header
        };
        Some((header, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of so many pieces. The last one is shorter.
    fn picture(number: u32, pieces: u16) -> Vec<Vec<u8>> {
        let piece = |index: u16| {
            let header = MediaHeader {
                session_id: 1,
                stream_epoch: 1,
                frame_seq: number,
                frag_index: index,
                frag_count: pieces,
                is_keyframe: number == 1,
                is_retransmit: false,
                capture_ts_us: u64::from(number) * 33_333,
                payload_len: 0,
            };
            let length = if index + 1 == pieces { 7 } else { 40 };
            let bytes: Vec<_> = (0..length).map(|at| (index * 41 + at * 3) as u8).collect();
            write_piece(&header, &bytes)
        };
        (0..pieces).map(piece).collect()
    }

    /// What is there of the picture when these don't come.
    fn there(rebuilder: &mut Rebuilder, pieces: &[Vec<u8>], lost: &[usize]) -> Vec<Vec<u8>> {
        let mut there = vec![Vec::new(); pieces.len()];
        let spares = spares(pieces);
        let all = pieces.iter().map(|p| (p, false));
        let all = all.chain(spares.iter().map(|spare| (spare, true)));
        for (at, (body, is_spare)) in all.enumerate() {
            if lost.contains(&at) {
                continue;
            }
            let (header, payload) = read_piece(body).unwrap();
            if !is_spare {
                there[at] = body.clone();
            }
            // Twice is as good as once.
            for _ in 0..2 {
                if let Some((header, payload)) = rebuilder.add(&header, payload, is_spare) {
                    assert!(header.is_retransmit);
                    let header = MediaHeader {
                        is_retransmit: false,
                        ..header
                    };
                    there[usize::from(header.frag_index)] = write_piece(&header, &payload);
                }
            }
        }
        there
    }

    #[test]
    fn any_lost_piece_is_made_from_the_others() {
        let mut rebuilder = Rebuilder::default();
        let mut number = 0;
        for count in [1, 2, 7, 8, 9, 16, 17, 30] {
            for lost in 0..usize::from(count) {
                number += 1;
                let pieces = picture(number, count);
                assert_eq!(there(&mut rebuilder, &pieces, &[lost]), pieces, "{count}");
            }
        }
    }

    #[test]
    fn several_in_a_row_are_in_different_groups() {
        let pieces = picture(1, 30);
        assert_eq!(spares(&pieces).len(), 4);
        for first in 0..27 {
            let lost: Vec<_> = (first..first + 4).collect();
            assert_eq!(there(&mut Rebuilder::default(), &pieces, &lost), pieces);
        }
    }

    #[test]
    fn two_of_a_group_are_not_made_up() {
        let pieces = picture(1, 8);
        let there = there(&mut Rebuilder::default(), &pieces, &[2, 5]);
        assert!(there[2].is_empty() && there[5].is_empty());
    }

    #[test]
    fn a_spare_piece_that_fits_nothing_makes_nothing() {
        let mut rebuilder = Rebuilder::default();
        let pieces = picture(1, 2);
        let (first, payload) = read_piece(&pieces[0]).unwrap();
        assert!(rebuilder.add(&first, payload, false).is_none());
        // Shorter than it says, or of a picture with more pieces.
        for (count, spare) in [(2, &[200, 1, 9][..]), (2, &[]), (9, &[1, 0, 9])] {
            let header = MediaHeader {
                frag_index: 0,
                frag_count: count,
                ..first
            };
            assert!(rebuilder.add(&header, spare, true).is_none());
        }
    }
}
