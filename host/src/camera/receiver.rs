//! Puts a device's pictures together and decodes them.
//!
//! On the way a piece can get lost. It is asked for once more, as on the way
//! to the device. A picture that stays incomplete breaks all that build on it:
//! the last good one stays until the device has sent one that stands alone.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use eternal_wire::camera::wire::{read_piece, Missing, Report, MISSING, REPORT};
use eternal_wire::reassembly::Reassembler;
use ffmpeg_next::codec::{decoder, threading, Context, Flags, Id};
use ffmpeg_next::frame::Video;
use ffmpeg_next::Packet;
use tracing::{debug, warn};

const PICTURE_TIME: Duration = Duration::from_millis(33);
const REPORT_EVERY: Duration = Duration::from_millis(500);
/// Asks for a whole picture again after this long without one.
const ASK_AGAIN: Duration = Duration::from_millis(250);
/// How late a picture may come. A call notices this less than a gap.
const PATIENCE: Duration = Duration::from_millis(80);
/// The most pictures in a row asked for whole. With more gone, one that stands
/// alone is there sooner.
const MOST_GONE: u32 = 4;
/// Until the first repair shows how long one takes.
const USUAL_ROUND_TRIP: Duration = Duration::from_millis(20);
/// No camera of an iPad or iPhone gives us more.
const LONGEST_SIDE: u32 = 4096;

/// A message to the device: its type and body.
pub type Message = (u8, Vec<u8>);

pub struct Receiver {
    assembler: Reassembler,
    decoder: decoder::Video,
    next: Video,
    epoch: u32,
    /// The number of the picture decoded last.
    decoded: u32,
    /// Nothing can be shown until a picture that stands alone comes.
    broken: bool,
    asked_whole_at: Option<Instant>,
    report_at: Instant,
    round_trip: Duration,
    /// The picture whose pieces were asked for last, and when.
    asked: Option<(u32, Instant)>,
    /// The newest picture a piece came of.
    newest: u32,
    /// Pictures of which no piece came, and when each was asked for.
    gone: BTreeMap<u32, Instant>,
    outbox: Vec<Message>,
}

impl Receiver {
    /// Takes the pictures from this epoch on.
    pub fn new(epoch: u32, now: Instant) -> Result<Self, ffmpeg_next::Error> {
        Ok(Self {
            assembler: assembler(USUAL_ROUND_TRIP),
            decoder: open_decoder()?,
            next: Video::empty(),
            epoch,
            decoded: 0,
            broken: true,
            asked_whole_at: None,
            report_at: now + REPORT_EVERY,
            round_trip: USUAL_ROUND_TRIP,
            asked: None,
            newest: 0,
            gone: BTreeMap::new(),
            outbox: Vec::new(),
        })
    }

    /// A piece came. Decodes what it completes into `picture`; true when there
    /// is a new one to show.
    pub fn piece(&mut self, body: &[u8], now: Instant, picture: &mut Video) -> bool {
        let Ok((header, payload)) = read_piece(body) else {
            return false;
        };
        if header.stream_epoch < self.epoch {
            return false;
        }
        if header.stream_epoch > self.epoch {
            self.epoch = header.stream_epoch;
            self.assembler = assembler(self.round_trip);
            self.decoded = 0;
            self.broken = true;
            self.asked = None;
            self.newest = 0;
            self.gone.clear();
        }
        self.look_for_gone(header.frame_seq, now);
        if header.is_retransmit {
            self.learn_round_trip(header.frame_seq, now);
        }
        self.assembler.add_media(header, payload, now);
        self.take(now, picture)
    }

    /// Call every few milliseconds: waits run out without a new piece, too.
    pub fn tick(&mut self, now: Instant, picture: &mut Video) -> bool {
        self.assembler.tick(now);
        let shown = self.take(now, picture);
        self.ask_for_gone(now);
        if now >= self.report_at {
            self.report(now);
        }
        shown
    }

    /// What to tell the device.
    pub fn messages(&mut self) -> std::vec::Drain<'_, Message> {
        self.outbox.drain(..)
    }

    #[cfg(test)]
    pub fn round_trip(&self) -> Duration {
        self.round_trip
    }

    /// A piece of this picture came. One before it may be gone as a whole.
    fn look_for_gone(&mut self, picture: u32, now: Instant) {
        self.gone.remove(&picture);
        let between = picture.saturating_sub(self.newest).saturating_sub(1);
        if self.newest > 0 && (1..=MOST_GONE).contains(&between) {
            let gone = self.newest + 1..picture;
            self.gone.extend(gone.map(|picture| (picture, now)));
            for picture in self.newest + 1..picture {
                self.ask_for(picture);
            }
        }
        self.newest = self.newest.max(picture);
    }

    fn ask_for_gone(&mut self, now: Instant) {
        let decoded = self.decoded;
        self.gone.retain(|picture, _| *picture > decoded);
        let again = self.round_trip + Duration::from_millis(5);
        let due: Vec<u32> = self
            .gone
            .iter()
            .filter(|(_, asked)| now.duration_since(**asked) >= again)
            .map(|(picture, _)| *picture)
            .collect();
        for picture in due {
            self.gone.insert(picture, now);
            self.ask_for(picture);
        }
    }

    fn ask_for(&mut self, picture: u32) {
        let missing = Missing {
            epoch: self.epoch,
            picture,
            pieces: 0,
            missing: Vec::new(),
        };
        self.outbox.push((MISSING, missing.write()));
    }

    fn take(&mut self, now: Instant, picture: &mut Video) -> bool {
        let mut shown = false;
        for frame in self.assembler.take_ready() {
            let follows = frame.seq == self.decoded.wrapping_add(1);
            if !frame.is_keyframe && (self.broken || !follows) {
                self.broken = true;
                continue;
            }
            self.decoded = frame.seq;
            match self.decode(&frame.payload, picture) {
                Ok(new) => {
                    self.broken = false;
                    self.asked_whole_at = None;
                    shown |= new;
                }
                Err(error) => {
                    debug!(%error, "A picture of the camera could not be decoded");
                    self.broken = true;
                }
            }
        }
        for nack in self.assembler.take_nacks() {
            if self.asked.is_none_or(|(seq, _)| seq != nack.frame_seq) {
                self.asked = Some((nack.frame_seq, now));
            }
            let missing = Missing {
                epoch: nack.stream_epoch,
                picture: nack.frame_seq,
                pieces: nack.frag_count,
                missing: nack.missing,
            };
            self.outbox.push((MISSING, missing.write()));
        }
        let lost = self.assembler.take_keyframe_request().is_some();
        let again = self
            .asked_whole_at
            .is_none_or(|at| now.duration_since(at) >= ASK_AGAIN);
        if (lost || self.broken) && again {
            self.broken = true;
            self.asked_whole_at = Some(now);
            self.report(now);
        }
        shown
    }

    /// The newest picture this access unit gives.
    fn decode(&mut self, unit: &[u8], picture: &mut Video) -> Result<bool, ffmpeg_next::Error> {
        self.decoder.send_packet(&Packet::copy(unit))?;
        let mut shown = false;
        // Asking when there is none empties the place for the answer.
        while self.decoder.receive_frame(&mut self.next).is_ok() {
            std::mem::swap(picture, &mut self.next);
            let sides = [picture.width(), picture.height()];
            shown = sides.iter().all(|side| (16..=LONGEST_SIDE).contains(side));
        }
        Ok(shown)
    }

    fn report(&mut self, now: Instant) {
        self.report_at = now + REPORT_EVERY;
        let counters = self.assembler.counters();
        let report = Report {
            epoch: self.epoch,
            newest: self.assembler.latest_completed_seq(),
            received: counters.frags_received as u32,
            lost: counters.frags_lost as u32,
            needs_whole_picture: self.broken,
        };
        self.outbox.push((REPORT, report.write()));
    }

    fn learn_round_trip(&mut self, seq: u32, now: Instant) {
        if let Some((_, asked_at)) = self.asked.take_if(|(asked, _)| *asked == seq) {
            let took = now.duration_since(asked_at).min(Duration::from_millis(200));
            self.round_trip = (self.round_trip * 3 + took) / 4;
            self.assembler
                .configure_repair(true, PICTURE_TIME, self.round_trip);
        }
    }
}

fn assembler(round_trip: Duration) -> Reassembler {
    let mut assembler = Reassembler::new();
    assembler.configure_repair(true, PICTURE_TIME, round_trip);
    assembler.wait_for_repair(PATIENCE);
    assembler
}

/// FFmpeg's own decoder, on the processor: every PC has it, and one picture of
/// this size takes a few milliseconds.
fn open_decoder() -> Result<decoder::Video, ffmpeg_next::Error> {
    let codec = decoder::find(Id::H264).ok_or(ffmpeg_next::Error::DecoderNotFound)?;
    let mut context = Context::new_with_codec(codec);
    // Each picture comes out as soon as it is in.
    context.set_flags(Flags::LOW_DELAY);
    context.set_threading(threading::Config {
        kind: threading::Type::Slice,
        count: 2,
        ..Default::default()
    });
    context.decoder().video().inspect_err(|error| {
        warn!(%error, "The camera's decoder did not open");
    })
}
