//! Messages that have to arrive whole and in order, inside a session.
//!
//! Everything else in v2 repeats or replaces itself. The device's buttons
//! can't: their pages and pictures are larger than a datagram, and a press
//! counts once. So each side numbers the pieces of its messages from 0, says
//! in every [`Talk`] how many of the other side's it has without a gap, and
//! sends a piece again until that covers it.
//!
//! ```text
//! [16..20] got     u32  pieces received without a gap
//! [20]     flags   u8   bit 0: a piece follows; bit 1: it ends its message
//! [21..25] number  u32  only with a piece
//! [25..]   data         only with a piece, at most TALK_PIECE_MAX bytes
//! ```
//!
//! What a message says is not this module's business. It ends with its
//! session: nothing of it is sent again in the next one, so a press can't
//! happen late.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use super::control::CONTROL_HEADER_SIZE;
use super::MAX_DGRAM_SIZE;

/// Data bytes in one piece. It leaves room for a sealed connection, which
/// wraps the same body in 21 bytes more.
pub const TALK_PIECE_MAX: usize = MAX_DGRAM_SIZE - CONTROL_HEADER_SIZE - 9 - 21;
/// The largest message a side takes. More, and it stops listening.
pub const TALK_MESSAGE_MAX: usize = 256 * 1024;
/// Pieces on their way at once.
pub const TALK_WINDOW: u32 = 16;
/// The least time between two pieces, so that a page of pictures never holds
/// up the video: about 5 Mbps.
const PACE: Duration = Duration::from_millis(2);
/// A timer that wakes late, as on Windows, may catch up by this much.
const CATCH_UP: Duration = Duration::from_millis(16);
/// When a piece without an answer is sent again, twice as long each time.
const AGAIN: Duration = Duration::from_millis(250);
const AGAIN_MOST: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalkPiece {
    pub number: u32,
    /// The message ends here.
    pub last: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Talk {
    /// The other side's pieces received without a gap.
    pub got: u32,
    pub piece: Option<TalkPiece>,
}

struct Waiting {
    piece: TalkPiece,
    /// When it is sent (again), and how often it was.
    due: Instant,
    sent: u32,
}

/// One side of the talk in one session.
#[derive(Default)]
pub struct TalkEnd {
    /// Not yet acknowledged, oldest first.
    waiting: VecDeque<Waiting>,
    next_number: u32,
    got: u32,
    /// Pieces after a gap.
    early: BTreeMap<u32, TalkPiece>,
    message: Vec<u8>,
    /// The other side should hear how far its pieces arrived.
    owes: Option<Instant>,
    paced: Option<Instant>,
    deaf: bool,
}

impl TalkEnd {
    pub fn say(&mut self, message: &[u8], now: Instant) {
        let mut rest = message;
        loop {
            let (data, more) = rest.split_at(rest.len().min(TALK_PIECE_MAX));
            self.waiting.push_back(Waiting {
                piece: TalkPiece {
                    number: self.next_number,
                    last: more.is_empty(),
                    data: data.to_vec(),
                },
                due: now,
                sent: 0,
            });
            self.next_number += 1;
            if more.is_empty() {
                return;
            }
            rest = more;
        }
    }

    /// How many pieces have not arrived yet, as far as this side knows.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }

    /// Takes in what the other side sent and returns the messages it
    /// completes.
    pub fn hear(&mut self, talk: Talk, now: Instant) -> Vec<Vec<u8>> {
        while self
            .waiting
            .front()
            .is_some_and(|w| w.sent > 0 && w.piece.number < talk.got)
        {
            self.waiting.pop_front();
        }
        let mut messages = Vec::new();
        let Some(piece) = talk.piece.filter(|_| !self.deaf) else {
            return messages;
        };
        self.owes.get_or_insert(now);
        if (self.got..self.got.saturating_add(TALK_WINDOW)).contains(&piece.number) {
            self.early.insert(piece.number, piece);
        }
        while let Some(piece) = self.early.remove(&self.got) {
            self.got += 1;
            if self.message.len() + piece.data.len() > TALK_MESSAGE_MAX {
                self.deaf = true;
                self.owes = None;
                self.early.clear();
                self.message = Vec::new();
                return messages;
            }
            self.message.extend_from_slice(&piece.data);
            if piece.last {
                messages.push(std::mem::take(&mut self.message));
            }
        }
        messages
    }

    /// When [`Self::next`] has something to send.
    pub fn due(&self) -> Option<Instant> {
        let piece = self
            .waiting
            .iter()
            .take(TALK_WINDOW as usize)
            .map(|waiting| self.paced.map_or(waiting.due, |at| at.max(waiting.due)))
            .min();
        self.owes.into_iter().chain(piece).min()
    }

    /// The next datagram's body, if one is due.
    pub fn next(&mut self, now: Instant) -> Option<Talk> {
        let paced = self.paced.is_none_or(|at| now >= at);
        let piece = self
            .waiting
            .iter_mut()
            .take(TALK_WINDOW as usize)
            .find(|waiting| paced && now >= waiting.due)
            .map(|waiting| {
                let wait = AGAIN * 2u32.pow(waiting.sent.min(4));
                waiting.due = now + wait.min(AGAIN_MOST);
                waiting.sent += 1;
                waiting.piece.clone()
            });
        if piece.is_some() {
            let on_time = now.checked_sub(CATCH_UP).unwrap_or(now);
            self.paced = Some(self.paced.map_or(on_time, |at| at.max(on_time)) + PACE);
        } else {
            self.owes?;
        }
        self.owes = None;
        Some(Talk {
            got: self.got,
            piece,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::control::{encode_control, parse_control, ControlMessage};

    const MS: Duration = Duration::from_millis(1);

    /// Lets both sides talk until neither has anything to say. `lost` says
    /// which datagrams don't arrive. Returns what each heard, in order, and
    /// how long it took.
    fn converse(
        ends: &mut [TalkEnd; 2],
        from: Instant,
        mut lost: impl FnMut(usize) -> bool,
    ) -> ([Vec<Vec<u8>>; 2], Duration) {
        let mut heard = [Vec::new(), Vec::new()];
        let (mut now, mut sent) = (from, 0);
        while let Some(due) = ends.iter().filter_map(TalkEnd::due).min() {
            now = now.max(due);
            assert!(now < from + 60_000 * MS, "it never ends");
            for from in 0..2 {
                while let Some(talk) = ends[from].next(now) {
                    let datagram = encode_control(7, 1, &ControlMessage::Talk(talk));
                    assert!(datagram.len() <= MAX_DGRAM_SIZE - 21);
                    sent += 1;
                    if lost(sent) {
                        continue;
                    }
                    let Ok((_, ControlMessage::Talk(talk))) = parse_control(&datagram) else {
                        panic!("not a talk");
                    };
                    heard[1 - from].extend(ends[1 - from].hear(talk, now));
                }
            }
        }
        (heard, now - from)
    }

    fn message(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[test]
    fn messages_arrive_whole_once_and_in_order_whatever_gets_lost() {
        let said = [
            message(3),
            message(0),
            message(40_000),
            message(TALK_PIECE_MAX),
        ];
        for percent in [0, 5, 30, 60] {
            let mut ends = [TalkEnd::default(), TalkEnd::default()];
            let now = Instant::now();
            for message in &said {
                ends[0].say(message, now);
            }
            ends[1].say(b"both ways", now);
            // Scattered, but the same in every run.
            let lost = |n: usize| (n as u32).wrapping_mul(2_654_435_761) >> 16 & 0xFFFF;
            let (heard, _) = converse(&mut ends, now, |n| lost(n) % 100 < percent);
            assert_eq!(heard[1], said, "{percent}% lost");
            assert_eq!(heard[0], [b"both ways"]);
            assert!(ends.iter().all(|end| end.waiting() == 0));
        }
    }

    /// A page of pictures leaves room for the video, and is still quick.
    #[test]
    fn a_large_message_is_spread_out() {
        let mut ends = [TalkEnd::default(), TalkEnd::default()];
        let now = Instant::now();
        ends[0].say(&message(100_000), now);
        let (heard, took) = converse(&mut ends, now, |_| false);
        assert_eq!(heard[1].len(), 1);
        assert!((100 * MS..1000 * MS).contains(&took), "{took:?}");

        // Nobody answers: it stops at the window.
        let mut alone = TalkEnd::default();
        alone.say(&message(100_000), now);
        let sent = (0..100).filter(|i| alone.next(now + i * 2 * MS).is_some());
        assert_eq!(sent.count() as u32, TALK_WINDOW);
    }

    #[test]
    fn doubled_and_late_pieces_change_nothing() {
        let (mut from, mut to) = (TalkEnd::default(), TalkEnd::default());
        let now = Instant::now();
        from.say(b"one", now);
        from.say(b"two", now);
        let one = from.next(now).unwrap();
        let two = from.next(now + 2 * MS).unwrap();
        assert!(to.hear(two.clone(), now).is_empty());
        assert_eq!(to.hear(one.clone(), now), [b"one", b"two"]);
        assert!(to.hear(one, now).is_empty());
        assert!(to.hear(two, now).is_empty());
        assert_eq!(
            to.next(now),
            Some(Talk {
                got: 2,
                piece: None
            })
        );
        assert_eq!(to.next(now), None);
    }

    #[test]
    fn a_message_past_the_limit_ends_the_listening() {
        let mut to = TalkEnd::default();
        let now = Instant::now();
        let piece = |number| Talk {
            got: 0,
            piece: Some(TalkPiece {
                number,
                last: false,
                data: vec![0; TALK_PIECE_MAX],
            }),
        };
        for number in 0..1_000 {
            assert!(to.hear(piece(number), now).is_empty());
        }
        assert_eq!(to.message.len(), 0);
        assert!(to.early.is_empty());
        assert_eq!(to.next(now), None);
    }
}
