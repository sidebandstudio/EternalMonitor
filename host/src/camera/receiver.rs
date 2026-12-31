//! Puts a device's pictures together and decodes them.
//!
//! On the way a piece can get lost. Mostly the spare ones stand in for it
//! ([`eternal_wire::camera::spare`]). Else it is asked for once more, as on
//! the way to the device. A picture that stays incomplete breaks all that
//! build on it: the last good one stays until the device has sent one that
//! stands alone.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use eternal_wire::camera::spare::Rebuilder;
use eternal_wire::camera::wire::{read_piece, Missing, Report, MISSING, REPORT, SPARE};
use eternal_wire::reassembly::Reassembler;
use eternal_wire::v2::media::MediaHeader;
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
/// Never later than this, however long the way is: in a call it is worse to
/// come late than to miss a picture.
const MOST_PATIENCE: Duration = Duration::from_millis(200);
/// The most pictures in a row asked for whole. With more gone, one that stands
/// alone is there sooner.
const MOST_GONE: u32 = 4;
/// Until the first repair shows how long one takes.
const USUAL_ROUND_TRIP: Duration = Duration::from_millis(20);
/// The most requests for pieces in a tenth of a second. A bad network needs a
/// third of them.
const MOST_REQUESTS: u32 = 60;
/// A picture is counted when this many newer ones began: its last pieces may
/// come out of order.
const SETTLED: u32 = 3;
/// No camera of an iPad or iPhone gives us more.
const LONGEST_SIDE: u32 = 4096;

/// A message to the device: its type and body.
pub type Message = (u8, Vec<u8>);

/// What came of a camera, for the log.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// Pieces of pictures, with the spare ones.
    pub pieces: u64,
    /// Pictures of which every piece was there.
    pub complete: u64,
    pub decoded: u64,
    /// Those the decoder refused.
    pub failed: u64,
}

pub struct Receiver {
    counts: Counts,
    rebuilder: Rebuilder,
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
    /// Pictures of which no piece came: since when, and when each was asked
    /// for last.
    gone: BTreeMap<u32, (Instant, Instant)>,
    arrivals: Arrivals,
    /// Requests since then.
    requests: (Instant, u32),
    outbox: Vec<Message>,
}

/// Which pieces came at the first try. Those that had to be sent again or made
/// from others say how good the network is, not those that never came.
#[derive(Default)]
struct Arrivals {
    /// For each of the newest pictures, how many came, and how many it has.
    pictures: BTreeMap<u32, (u32, u32)>,
    /// The last picture in the sums.
    counted: u32,
    came: u32,
    missed: u32,
}

impl Arrivals {
    fn piece(&mut self, header: &MediaHeader, is_spare: bool) {
        let picture = header.frame_seq;
        if picture <= self.counted {
            return;
        }
        let entry = self.pictures.entry(picture);
        let (came, _) = entry.or_insert((0, header.frag_count.into()));
        *came += u32::from(!header.is_retransmit && !is_spare);
        while let Some((&oldest, &(came, pieces))) = self.pictures.first_key_value() {
            if picture < oldest.saturating_add(SETTLED) {
                break;
            }
            // Of those in between nothing came at all. They were about as
            // large.
            let gone = match self.counted {
                0 => 0,
                last => oldest - last - 1,
            };
            self.came = self.came.wrapping_add(came);
            self.miss(pieces.saturating_sub(came));
            self.miss(pieces.saturating_mul(gone));
            self.counted = oldest;
            self.pictures.pop_first();
        }
    }

    fn miss(&mut self, pieces: u32) {
        self.missed = self.missed.saturating_add(pieces);
    }
}

impl Receiver {
    /// Takes the pictures from this epoch on.
    pub fn new(epoch: u32, now: Instant) -> Result<Self, ffmpeg_next::Error> {
        Ok(Self {
            counts: Counts::default(),
            rebuilder: Rebuilder::default(),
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
            arrivals: Arrivals::default(),
            requests: (now, 0),
            outbox: Vec::new(),
        })
    }

    /// Waits for a picture that stands alone. This PC threw pieces away,
    /// because it is too slow for them: to the device that is like losing them.
    pub fn start_over(&mut self, thrown_away: u32) {
        self.rebuilder = Rebuilder::default();
        self.assembler = assembler(self.round_trip);
        self.decoded = 0;
        self.broken = true;
        self.asked = None;
        self.newest = 0;
        self.gone.clear();
        self.arrivals.miss(thrown_away);
    }

    /// A piece came, or a spare one. Decodes what it completes into `picture`;
    /// true when there is a new one to show.
    pub fn piece(&mut self, kind: u8, body: &[u8], now: Instant, picture: &mut Video) -> bool {
        let Ok((header, payload)) = read_piece(body) else {
            return false;
        };
        if header.stream_epoch < self.epoch {
            return false;
        }
        if header.stream_epoch > self.epoch {
            self.epoch = header.stream_epoch;
            self.arrivals = Arrivals::default();
            self.start_over(0);
        }
        self.counts.pieces += 1;
        let is_spare = kind == SPARE;
        self.arrivals.piece(&header, is_spare);
        self.look_for_gone(header.frame_seq, now);
        if header.is_retransmit {
            self.learn_round_trip(header.frame_seq, now);
        }
        let rebuilt = self.rebuilder.add(&header, payload, is_spare);
        if !is_spare {
            self.assembler.add_media(header, payload, now);
        }
        if let Some((header, payload)) = rebuilt {
            self.assembler.add_media(header, &payload, now);
        }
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

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// The epoch of the newest pictures.
    pub fn epoch(&self) -> u32 {
        self.epoch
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
            self.gone.extend(gone.map(|picture| (picture, (now, now))));
            for picture in self.newest + 1..picture {
                self.ask_for(picture, now);
            }
        }
        self.newest = self.newest.max(picture);
    }

    fn ask_for_gone(&mut self, now: Instant) {
        let (decoded, patience) = (self.decoded, patience(self.round_trip));
        self.gone.retain(|picture, (since, _)| {
            *picture > decoded && now.duration_since(*since) < patience
        });
        let again = self.round_trip + Duration::from_millis(5);
        let due: Vec<u32> = self
            .gone
            .iter()
            .filter(|(_, (_, asked))| now.duration_since(*asked) >= again)
            .map(|(picture, _)| *picture)
            .collect();
        for picture in due {
            if let Some((_, asked)) = self.gone.get_mut(&picture) {
                *asked = now;
            }
            self.ask_for(picture, now);
        }
    }

    fn ask_for(&mut self, picture: u32, now: Instant) {
        let missing = Missing {
            epoch: self.epoch,
            picture,
            pieces: 0,
            missing: Vec::new(),
        };
        self.request(&missing, now);
    }

    /// A device that sends nothing but broken pictures isn't asked without
    /// end.
    fn request(&mut self, missing: &Missing, now: Instant) {
        let (since, count) = &mut self.requests;
        if now.duration_since(*since) >= Duration::from_millis(100) {
            (*since, *count) = (now, 0);
        }
        *count += 1;
        if *count <= MOST_REQUESTS {
            self.outbox.push((MISSING, missing.write()));
        }
    }

    fn take(&mut self, now: Instant, picture: &mut Video) -> bool {
        let mut shown = false;
        for frame in self.assembler.take_ready() {
            self.counts.complete += 1;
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
                    self.counts.decoded += u64::from(new);
                    shown |= new;
                }
                Err(error) => {
                    debug!(%error, "A picture of the camera could not be decoded");
                    self.counts.failed += 1;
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
            self.request(&missing, now);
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
        let report = Report {
            epoch: self.epoch,
            newest: self.assembler.latest_completed_seq(),
            received: self.arrivals.came,
            missed: self.arrivals.missed,
            needs_whole_picture: self.broken,
        };
        self.outbox.push((REPORT, report.write()));
    }

    fn learn_round_trip(&mut self, seq: u32, now: Instant) {
        if let Some((_, asked_at)) = self.asked.take_if(|(asked, _)| *asked == seq) {
            let took = now.duration_since(asked_at).min(Duration::from_millis(200));
            self.round_trip = (self.round_trip * 3 + took) / 4;
            tune(&mut self.assembler, self.round_trip);
        }
    }
}

fn assembler(round_trip: Duration) -> Reassembler {
    let mut assembler = Reassembler::new();
    tune(&mut assembler, round_trip);
    assembler
}

fn tune(assembler: &mut Reassembler, round_trip: Duration) {
    assembler.configure_repair(true, PICTURE_TIME, round_trip);
    assembler.wait_for_repair(patience(round_trip));
}

/// Long enough to see that a piece is missing and to ask for it twice.
fn patience(round_trip: Duration) -> Duration {
    (Duration::from_millis(60) + 2 * round_trip).clamp(PATIENCE, MOST_PATIENCE)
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
    });
    context.decoder().video().inspect_err(|error| {
        warn!(%error, "The camera's decoder did not open");
    })
}
