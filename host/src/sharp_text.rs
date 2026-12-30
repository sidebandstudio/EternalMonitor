//! Whether this PC draws the second screen's three text sizes at the iPad's
//! own pixels, with Windows' scale for the size of the text. They need more
//! work than the smaller pictures an iPad enlarges, so a PC that has only its
//! processor to encode, or that falls behind with them, keeps those.
//!
//! A game, a battery or a PC that just woke up can hold a fast one back for a
//! while. So it takes [`TIMES`] slow stretches, [`APART`] from each other and
//! [`WITHIN`] of the first. Smoother rests at Automatic's frame rate after
//! the first bad moment, as it does without this, and only one more soon
//! after the rest gives up the iPad's own pixels ([`SharpText::gives_way`]).
//!
//! A PC that needs most of the time between two pictures to convert and
//! encode one, even at its best ([`TAKES_LONG`]), is held back by nothing but
//! itself. Its slow stretches may follow each other at once, and it has the
//! smaller size at the next connection too, and for another text size. The
//! rate stays: 120 is only there where someone chose it.
//!
//! They come back after [`SMALLER_FOR`], twice as long each time, once
//! nothing moves and nobody touches the iPad. The next connection tries them
//! at once, and so does someone who picks a text size, unless the PC is slow
//! by itself. Restart tries them on any PC, as a change of the encoder needs
//! it. A PC that was too slow before has them only until its first slow
//! stretch, unless it keeps up for [`KEPT_UP`].

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::control::SharedControl;
use crate::picture::{Few, MANY};

/// A stream that was just rebuilt, for a new size, encoder or capture, is
/// short of pictures for up to 3 s on a PC that is fast enough. This long
/// after that it is judged.
const SETTLES: Duration = Duration::from_secs(5);
/// Looked at once a second. After a longer break, such as a game at a size of
/// its own, it is judged anew.
const LOOKED_AWAY: Duration = Duration::from_millis(2500);
/// Movement this long without a break tells whether the PC keeps up.
const JUDGED_OVER: Duration = Duration::from_secs(3);
/// The least of the pictures that has to leave the encoder meanwhile.
const KEEPS_UP: f64 = 0.9;
/// Fewer pictures than this part of the frame rate are not judged: a film,
/// or someone who types.
const MOVES: f64 = 0.5;
/// So many slow stretches make a PC too slow.
const TIMES: usize = 3;
/// At least this long after each other, or they are the same one.
const APART: Duration = Duration::from_secs(60);
/// All of them this close together. A game that starts now and then is not
/// a slow PC.
const WITHIN: Duration = Duration::from_secs(10 * 60);
/// So much of the time between two pictures goes into converting and encoding
/// one. Some take longer than others, so pictures are lost long before it is
/// all of it: 6.8 of the 8.3 ms at 120 lost more than one in ten. A fast
/// card with BGRA needs 4.6 to 4.9 at that size, which is well below.
const TAKES_LONG: f64 = 0.7;
/// It is measured over a second with at least so many pictures.
const MEASURED: u32 = 30;
/// How long a PC that was too slow has the smaller size. Twice as long each
/// further time, up to 2^[`DOUBLED_MOST`] times.
const SMALLER_FOR: Duration = Duration::from_secs(10 * 60);
const DOUBLED_MOST: u32 = 5;
/// Nothing changed on the screen and nobody touched the iPad for this long:
/// a moment to change the size.
const STILL: Duration = Duration::from_secs(3);
/// The change to the smaller size, and until the stream runs well again.
const CHANGES: Duration = Duration::from_secs(10);
/// With so much movement at the full frame rate without a slow stretch, what
/// the PC was too slow for before is forgotten.
const KEPT_UP: Duration = Duration::from_secs(3 * 60);
/// A bad moment for Smoother so soon after the rest for the one before is no
/// coincidence.
const SOON: Duration = Duration::from_secs(5 * 60);
/// While the desktop is away Windows can refuse any scale. So many times in a
/// row, it is no reason any more.
const AWAY_MOST: u32 = 3;
/// The processor stands in for a graphics card that failed. It comes back
/// within 40 s if it does (`encoder::STALL_RETRY_WAITS`).
const STANDS_IN: Duration = Duration::from_secs(45);

/// An encoder, a size with the long side first, and a frame rate.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Work {
    encoder: String,
    size: (u32, u32),
    fps: u32,
}

/// What the PC turned out too slow for.
#[derive(Debug)]
struct TooSlow {
    work: Work,
    times: u32,
    /// The smaller size at least until then. None: tried again.
    until: Option<Instant>,
    /// The change to the smaller size is over by then.
    changed_by: Option<Instant>,
    /// How much movement it kept up with since.
    kept_up: Duration,
    /// How long Smoother went without a rest at the iPad's own pixels.
    lasted: Duration,
    /// It didn't at the smaller size either, so it rests at the iPad's own.
    no_help: bool,
    /// See [`TAKES_LONG`].
    by_itself: bool,
}

/// A size where Windows didn't say which scales it has, or didn't take one.
#[derive(Debug)]
struct Refused {
    size: (u32, u32),
    times: u32,
    /// The desktop was away, as Windows can refuse any then.
    away: bool,
    /// Not tried again yet.
    stands: bool,
}

#[derive(Debug, Default)]
struct State {
    too_slow: Vec<TooSlow>,
    /// What the PC was slow at, and when.
    slow: Option<(Work, Vec<Instant>)>,
    /// The least that converting and encoding a picture took, on average over
    /// a second.
    least: Option<(Work, Duration)>,
    /// What Smoother rested for.
    rested: Option<Work>,
    /// Since when it goes without a rest, at the size it has.
    full_since: Option<Instant>,
    /// The sizes where Windows has too few scales.
    too_few: Vec<(u32, u32)>,
    refused: Vec<Refused>,
    /// Empty until the first one opened.
    encoder: String,
    /// What the pipeline starts with, before one opened.
    starts_with: String,
    /// The frame rate the open encoder was opened for.
    encoder_fps: u32,
    /// The display has the iPad's own pixels, these, with a scale for a text
    /// size.
    at_own_pixels: Option<(u32, u32)>,
    /// When the encoder last had to wait for the connection.
    sending_waited: Option<Instant>,
    /// The screen's count, and since when it is that.
    still: Option<(u32, Instant)>,
    /// When the iPad was last touched.
    touched: Option<Instant>,
    /// The processor encodes in place of a graphics card, since then.
    stands_in: Option<Instant>,
    judge: Judge,
    judged_fps: u32,
}

impl State {
    fn work(&self, size: (u32, u32), fps: u32) -> Work {
        Work {
            encoder: self.encoder.clone(),
            size: long_side_first(size),
            fps,
        }
    }

    fn was_too_slow(&mut self, work: &Work) -> Option<&mut TooSlow> {
        self.too_slow.iter_mut().find(|slow| slow.work == *work)
    }

    /// What the open encoder has the smaller size for, at `fps`.
    fn given_up(&mut self, fps: u32) -> Option<&mut TooSlow> {
        let encoder = &self.encoder;
        self.too_slow.iter_mut().find(|slow| {
            slow.until.is_some() && slow.work.fps == fps && slow.work.encoder == *encoder
        })
    }

    /// See [`TAKES_LONG`].
    fn takes_long(&self, work: &Work) -> bool {
        self.least.as_ref().is_some_and(|(of, least)| {
            of == work && least.as_secs_f64() * f64::from(work.fps) > TAKES_LONG
        })
    }

    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    fn took(&mut self, work: &Work, took: Duration) {
        match &mut self.least {
            Some((of, least)) if of == work => *least = took.min(*least),
            least => *least = Some((work.clone(), took)),
        }
    }

    /// The iPad's own pixels again after [`SMALLER_FOR`], in a quiet moment.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    fn try_again(&mut self, now: Instant) {
        let quiet = |since: Instant| now >= since + STILL;
        if !self.still.is_some_and(|(_, since)| quiet(since)) || !self.touched.is_none_or(quiet) {
            return;
        }
        for slow in &mut self.too_slow {
            if slow.until.is_some_and(|until| now >= until) {
                slow.until = None;
                self.full_since = None;
                tracing::info!(?slow, "Trying the iPad's own pixels for the text again");
            }
        }
    }

    /// The PC is too slow for `work`: the smaller size.
    fn give_up(&mut self, work: Work, now: Instant) {
        self.slow = None;
        self.rested = None;
        self.full_since = None;
        let by_itself = self.takes_long(&work);
        if self.was_too_slow(&work).is_none() {
            self.too_slow.push(TooSlow {
                work: work.clone(),
                times: 0,
                until: None,
                changed_by: None,
                kept_up: Duration::ZERO,
                lasted: Duration::ZERO,
                no_help: false,
                by_itself,
            });
        }
        if let Some(slow) = self.was_too_slow(&work) {
            let lasts = SMALLER_FOR * 2u32.pow(slow.times.min(DOUBLED_MOST));
            slow.times += 1;
            slow.until = Some(now + lasts);
            slow.changed_by = Some(now + CHANGES);
            slow.kept_up = Duration::ZERO;
            slow.by_itself = by_itself;
        }
    }
}

#[derive(Debug, Default)]
pub struct SharpText {
    /// On Windows, once [`Self::turn_on`] ran.
    on: AtomicBool,
    /// How many pictures the second screen showed that the stream had room
    /// for, and how many left the encoder.
    shown: AtomicU32,
    encoded: AtomicU32,
    /// What converting and encoding took, in microseconds.
    worked: AtomicU64,
    state: Mutex<State>,
}

/// What was counted up to a look.
#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    shown: u32,
    encoded: u32,
    worked: u64,
}

/// Counts over the movement so far.
#[derive(Debug, Default)]
struct Judge {
    /// The first look.
    since: Option<Instant>,
    last: Option<(Instant, Counts)>,
    /// What a picture took since the look before (see [`MEASURED`]).
    took: Option<Duration>,
    moving: Duration,
    due: f64,
    done: u32,
}

impl Judge {
    /// Counts the movement anew.
    fn again(&mut self) {
        (self.moving, self.due, self.done) = Default::default();
    }

    /// Whether it is judged by `now`: not right after the stream was rebuilt.
    fn settled(&self, now: Instant) -> bool {
        self.since.is_some_and(|since| now >= since + SETTLES)
    }

    /// The counts at `now`. After [`JUDGED_OVER`] of movement: whether the PC
    /// fell behind.
    fn behind(&mut self, now: Instant, counts: Counts, fps: u32) -> Option<bool> {
        self.took = None;
        let last = self.last.replace((now, counts));
        let last = last.filter(|(at, ..)| now.saturating_duration_since(*at) < LOOKED_AWAY);
        let Some((at, then)) = last else {
            self.since = Some(now);
            self.again();
            return None;
        };
        if !self.settled(at) {
            return None;
        }
        let encoded = counts.encoded.wrapping_sub(then.encoded);
        if encoded >= MEASURED {
            let worked = counts.worked.wrapping_sub(then.worked);
            self.took = Some(Duration::from_micros(worked / u64::from(encoded)));
        }
        let passed = now.saturating_duration_since(at);
        let most = f64::from(fps) * passed.as_secs_f64();
        let due = f64::from(counts.shown.wrapping_sub(then.shown)).min(most);
        if due < MOVES * most {
            self.again();
            return None;
        }
        self.moving += passed;
        self.due += due;
        self.done += encoded;
        if self.moving < JUDGED_OVER {
            return None;
        }
        let behind = f64::from(self.done) < KEEPS_UP * self.due;
        self.again();
        Some(behind)
    }
}

fn long_side_first((a, b): (u32, u32)) -> (u32, u32) {
    (a.max(b), a.min(b))
}

impl SharpText {
    pub fn turn_on(&self) {
        self.on.store(true, Ordering::SeqCst);
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Windows has too few scales at these pixels, and always will.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn too_few(&self, size: (u32, u32)) {
        self.state.lock().too_few.push(long_side_first(size));
    }

    /// Windows didn't say which scales it has at these pixels, or didn't take
    /// one. Tried again once at the next connection, always when someone picks
    /// a text size, and after an `away` desktop as soon as it is back.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn refused(&self, size: (u32, u32), away: bool) {
        let mut state = self.state.lock();
        let size = long_side_first(size);
        let before = state
            .refused
            .iter()
            .position(|refused| refused.size == size);
        let times = before.map_or(0, |at| state.refused.remove(at).times) + 1;
        state.refused.push(Refused {
            size,
            times,
            away: away && times <= AWAY_MOST,
            stands: true,
        });
    }

    /// Windows took a scale at these pixels.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn taken(&self, size: (u32, u32)) {
        let size = long_side_first(size);
        let mut state = self.state.lock();
        state.refused.retain(|refused| refused.size != size);
    }

    /// The desktop is there. Whether something Windows refused while it was
    /// away can be tried again.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn desktop_is_back(&self) -> bool {
        let mut again = false;
        for refused in &mut self.state.lock().refused {
            again |= refused.away && refused.stands;
            refused.stands &= !refused.away;
        }
        again
    }

    /// An iPad connected. The PC is judged anew: before, nothing was encoded.
    pub(crate) fn connected(&self) {
        let mut state = self.state.lock();
        state.judge = Judge::default();
        for refused in &mut state.refused {
            refused.stands &= refused.away || refused.times > 1;
        }
    }

    /// Someone touches the iPad, or draws on it.
    pub(crate) fn touched(&self, now: Instant) {
        self.state.lock().touched = Some(now);
    }

    /// The display was brought to its size and scale.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn stands(&self, at_own_pixels: Option<(u32, u32)>) {
        self.state.lock().at_own_pixels = at_own_pixels.map(long_side_first);
    }

    /// The second screen showed `pictures` more in the time since capture
    /// last looked. The stream has room for one each `frame_time`. While
    /// someone draws in short strokes, a screen at 120 shows twice as many as
    /// a stream of 60 takes, and in the pauses none: over a second that looks
    /// like a PC that misses half of them.
    #[cfg(any(windows, target_os = "linux", test))]
    pub(crate) fn shown(&self, pictures: u32, since: Duration, frame_time: Duration) {
        let room = (since.as_secs_f64() / frame_time.as_secs_f64()).round();
        let pictures = pictures.min((room as u32).max(1));
        self.shown.fetch_add(pictures, Ordering::Relaxed);
    }

    /// How many of those so far, wrapping around.
    pub(crate) fn shown_so_far(&self) -> u32 {
        self.shown.load(Ordering::Relaxed)
    }

    pub(crate) fn encoded(&self) {
        self.encoded.fetch_add(1, Ordering::Relaxed);
    }

    /// Converting and encoding a picture took this long, without the wait for
    /// the connection.
    pub(crate) fn worked(&self, took: Duration) {
        self.worked
            .fetch_add(took.as_micros() as u64, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn worked_so_far(&self) -> Duration {
        Duration::from_micros(self.worked.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn encoded_so_far(&self) -> u32 {
        self.encoded.load(Ordering::Relaxed)
    }

    /// Whether someone touched it since this was last asked.
    #[cfg(all(test, not(windows)))]
    pub(crate) fn was_touched(&self) -> bool {
        self.state.lock().touched.take().is_some()
    }

    #[cfg(test)]
    pub(crate) fn gave_up(&self, size: (u32, u32)) -> bool {
        let state = self.state.lock();
        let mut slow = state.too_slow.iter();
        slow.any(|slow| slow.until.is_some() && slow.work.size == size)
    }

    /// The encoder has to wait until the connection took more: the PC isn't
    /// the slow part.
    pub(crate) fn sending_waits(&self, now: Instant) {
        self.state.lock().sending_waited = Some(now);
    }

    /// A pipeline starts with `encoder`, which opens with its first picture.
    pub(crate) fn encoder_chosen(&self, encoder: &str) {
        self.state.lock().starts_with = encoder.to_string();
    }

    /// The stream goes on with `encoder`, opened for `fps`. `stands_in`: in
    /// place of the graphics card's, which failed.
    pub(crate) fn encoder_opened(&self, encoder: &str, fps: u32, stands_in: bool, now: Instant) {
        let mut state = self.state.lock();
        state.encoder_fps = fps;
        if stands_in {
            state.stands_in.get_or_insert(now);
        } else {
            state.stands_in = None;
        }
        // What it does while it stands in says nothing about the card.
        if !stands_in {
            state.encoder = encoder.to_string();
        }
        state.judge = Judge::default();
    }

    /// Whether the text sizes of an iPad with these pixels are drawn at
    /// them, for a stream of `fps`.
    pub(crate) fn fits(&self, size: (u32, u32), fps: u32, now: Instant) -> bool {
        if !self.is_on() {
            return false;
        }
        let state = self.state.lock();
        let without_card = state
            .stands_in
            .is_some_and(|since| now.saturating_duration_since(since) >= STANDS_IN);
        let size = long_side_first(size);
        let encoder = match &*state.encoder {
            "" => &state.starts_with,
            _ => &state.encoder,
        };
        !without_card
            && !state.too_few.contains(&size)
            && !(state.refused.iter()).any(|refused| refused.stands && refused.size == size)
            && !encoder.starts_with("lib")
            && !(state.too_slow.iter())
                .any(|slow| slow.until.is_some() && slow.work == state.work(size, fps))
    }

    /// Someone picked a text size for an iPad with these pixels: try again
    /// what the PC was too slow for, if not by itself, and what Windows
    /// refused.
    pub(crate) fn picked(&self, size: (u32, u32)) {
        let mut state = self.state.lock();
        let size = long_side_first(size);
        (state.too_slow).retain(|slow| slow.by_itself || slow.work.size != size);
        state.slow = None;
        state.rested = None;
        state.full_since = None;
        state.refused.retain(|refused| refused.size != size);
    }

    /// Someone clicked Restart, maybe for another encoder or a new driver.
    pub(crate) fn restarted(&self) {
        let mut state = self.state.lock();
        state.too_slow.clear();
        state.slow = None;
        state.least = None;
    }

    /// The display was turned off: the next connection tries again, unless
    /// the PC is slow by itself.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn forget(&self) {
        let mut state = self.state.lock();
        for slow in state.too_slow.iter_mut().filter(|slow| !slow.by_itself) {
            slow.until = None;
        }
        state.slow = None;
        state.rested = None;
        state.full_since = None;
        state.at_own_pixels = None;
    }

    /// The second screen was set anew, or its capture: judged anew.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn begin(&self) {
        self.state.lock().judge = Judge::default();
    }

    /// About once a second while the second screen shows something. `fps`: the
    /// stream's rate now, `planned`: without the moments it rests. True when
    /// the PC turned out too slow for the iPad's own pixels.
    #[cfg(any(windows, target_os = "linux", test, debug_assertions))]
    pub(crate) fn look(&self, fps: u32, planned: u32, now: Instant) -> bool {
        let shown = self.shown.load(Ordering::Relaxed);
        let counts = Counts {
            shown,
            encoded: self.encoded.load(Ordering::Relaxed),
            worked: self.worked.load(Ordering::Relaxed),
        };
        let mut state = self.state.lock();
        if state.still.is_none_or(|(count, _)| count != shown) {
            state.still = Some((shown, now));
        }
        if fps < planned {
            state.full_since = None;
        }
        // A rest began or ended.
        if state.judged_fps != fps {
            state.judged_fps = fps;
            state.judge = Judge::default();
        }
        // Not while the encoder still has the lower rate of a rest.
        if state.stands_in.is_some() || state.encoder.is_empty() || state.encoder_fps < fps {
            state.judge = Judge::default();
            return false;
        }
        let last = state.judge.last.map(|(at, ..)| at);
        let behind = state.judge.behind(now, counts, fps);
        if fps == planned {
            state.full_since.get_or_insert(now);
        }
        let Some(size) = state.at_own_pixels else {
            state.try_again(now);
            return false;
        };
        if state.sending_waited.is_some() && state.sending_waited >= last {
            state.judge.again();
            return false;
        }
        let work = state.work(size, planned);
        if let Some(took) = state.judge.took {
            state.took(&work, took);
        }
        let by_itself = state.takes_long(&work);
        let slow = state.was_too_slow(&work);
        if slow.is_some_and(|slow| slow.until.is_some() || slow.no_help && fps == planned) {
            return false;
        }
        match behind {
            None => return false,
            Some(true) => {}
            Some(false) => {
                if let Some(slow) = state.was_too_slow(&work).filter(|_| fps == planned) {
                    slow.kept_up += JUDGED_OVER;
                    if slow.kept_up >= KEPT_UP {
                        state.too_slow.retain(|slow| slow.work != work);
                    }
                }
                return false;
            }
        }
        let mut stretches = match state.slow.take() {
            Some((before, stretches)) if before == work => stretches,
            _ => Vec::new(),
        };
        stretches.retain(|at| now < *at + WITHIN);
        if !by_itself && stretches.last().is_some_and(|at| now < *at + APART) {
            state.slow = Some((work, stretches));
            return false;
        }
        stretches.push(now);
        let again = (state.was_too_slow(&work)).is_some_and(|slow| !slow.no_help);
        tracing::info!(
            ?work,
            times = stretches.len(),
            again,
            by_itself,
            least = ?state.least.as_ref().map(|(_, least)| least),
            "This PC falls behind with the second screen's text at the iPad's own pixels"
        );
        if stretches.len() < TIMES && !again {
            state.slow = Some((work, stretches));
            return false;
        }
        state.give_up(work, now);
        true
    }

    /// Too few pictures for Smoother came to an encoder that then rests at
    /// Automatic's frame rate. True when it doesn't have to: it rested for
    /// that a moment ago, or was too slow before, so the second screen gets
    /// the smaller size at the worker's next look. Also while the stream was
    /// just rebuilt, which says nothing yet. `fps`: offered, `planned`:
    /// without the moments Smoother rests.
    pub(crate) fn gives_way(&self, few: Few, fps: u32, planned: u32, now: Instant) -> bool {
        let mut state = self.state.lock();
        if state.stands_in.is_some() || state.encoder.is_empty() {
            return false;
        }
        let given_up = state.given_up(planned);
        if given_up.is_some_and(|slow| slow.changed_by.is_some_and(|by| now < by)) {
            return true;
        }
        if !state.judge.settled(now) || state.encoder_fps < fps {
            return state.at_own_pixels.is_some();
        }
        // A film, a game that shows fewer than Smoother needs, and a slow
        // connection: less work for the PC wouldn't help.
        let waited = |at: Instant| now.saturating_duration_since(at) <= few.moving;
        let due = f64::from(fps) * few.moving.as_secs_f64();
        let shown = f64::from(few.shown);
        if state.sending_waited.is_some_and(waited)
            || shown < MANY * due
            || f64::from(few.pictures) >= KEEPS_UP * shown.min(due)
        {
            return false;
        }
        let lasted = (state.full_since).map(|since| now.saturating_duration_since(since));
        let Some(size) = state.at_own_pixels else {
            // No better than at the iPad's own pixels: then rather those.
            if let Some(slow) = state.given_up(planned) {
                if lasted.is_some_and(|lasted| lasted <= slow.lasted * 2 + CHANGES) {
                    (slow.until, slow.no_help) = (None, true);
                    state.full_since = None;
                }
            }
            return false;
        };
        let work = state.work(size, planned);
        let rested = state.rested.take();
        let soon = rested.as_ref() == Some(&work) && lasted.is_none_or(|lasted| lasted < SOON);
        match state.was_too_slow(&work) {
            Some(slow) if slow.no_help || slow.until.is_some() => return false,
            Some(_) => {}
            None if !soon => {
                state.rested = Some(work);
                return false;
            }
            None => {}
        }
        tracing::info!(
            ?work,
            ?few,
            "This PC is too slow for Smoother with the second screen's text at the iPad's own pixels"
        );
        let before = state.was_too_slow(&work).map(|slow| slow.lasted);
        state.give_up(work.clone(), now);
        if let Some(slow) = state.was_too_slow(&work) {
            slow.lasted = before.or(lasted).unwrap_or_default();
        }
        true
    }
}

/// [`SharpText::fits`] for an iPad with these pixels, connected now.
pub(crate) fn fits(shared: &SharedControl, size: (u32, u32)) -> bool {
    shared.sharp_text.is_on()
        && shared
            .sharp_text
            .fits(size, shared.planned_fps(), Instant::now())
}

/// Tests: as on Windows, with nothing remembered.
#[cfg(test)]
pub(crate) fn turn_on(shared: &SharedControl) {
    shared.sharp_text.turn_on();
}

/// Tests: `shown` pictures more on the second screen, `encoded` of them.
#[cfg(test)]
pub(crate) fn count(shared: &SharedControl, shown: u32, encoded: u32) {
    let sharp = &shared.sharp_text;
    sharp.shown.fetch_add(shown, Ordering::Relaxed);
    sharp.encoded.fetch_add(encoded, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: (u32, u32) = (2732, 2048);
    const SECOND: Duration = Duration::from_secs(1);

    /// Seconds of so many pictures shown and encoded, judged at `fps` once
    /// the stream settled.
    fn judged(fps: u32, seconds: &[(u32, u32)]) -> Vec<bool> {
        let settling = [(0, 0); SETTLES.as_secs() as usize];
        let all = judged_from_the_start(fps, &[&settling, seconds].concat());
        all[settling.len()..].to_vec()
    }

    fn judged_from_the_start(fps: u32, seconds: &[(u32, u32)]) -> Vec<bool> {
        let (mut judge, start) = (Judge::default(), Instant::now());
        // The counts wrap around.
        let mut counts = Counts {
            shown: u32::MAX - 100,
            encoded: u32::MAX - 100,
            worked: 0,
        };
        assert_eq!(judge.behind(start, counts, fps), None);
        let mut at = start;
        seconds
            .iter()
            .map(|&(more, done)| {
                at += SECOND;
                counts.shown = counts.shown.wrapping_add(more);
                counts.encoded = counts.encoded.wrapping_add(done);
                judge.behind(at, counts, fps) == Some(true)
            })
            .collect()
    }

    #[test]
    fn a_pc_is_too_slow_once_it_falls_behind_for_three_seconds_of_movement() {
        let slow = [false, false, true];
        let fine = [false; 3];
        assert_eq!(judged(60, &[(60, 50); 3]), slow);
        assert_eq!(judged(60, &[(60, 55); 3]), fine);
        // A screen at 120 owes a stream of 60 only 60.
        assert_eq!(judged(60, &[(120, 60); 3]), fine);
        assert_eq!(judged(120, &[(120, 93); 3]), slow);
        // A game that shows 80 owes 120 no more than that.
        assert_eq!(judged(120, &[(80, 79); 3]), fine);
        // A film, and a screen that stands still.
        assert_eq!(judged(60, &[(24, 15); 3]), fine);
        assert_eq!(judged(60, &[(0, 0); 3]), fine);
        // One bad second is made up for, and a break starts anew.
        assert_eq!(judged(60, &[(60, 45), (60, 60), (60, 60)]), fine);
        let broken = [(60, 40), (60, 40), (2, 2), (60, 40), (60, 40), (60, 40)];
        assert_eq!(
            judged(60, &broken),
            [false, false, false, false, false, true]
        );
    }

    #[test]
    fn a_stream_that_was_just_rebuilt_is_not_judged_yet() {
        // Measured on a fast PC after a change of the resolution.
        for dip in [[18, 41, 48], [24, 53, 60], [40, 46, 61]] {
            let seconds: Vec<_> = dip.into_iter().chain([60; 6]).map(|n| (60, n)).collect();
            assert!(!judged_from_the_start(60, &seconds).contains(&true));
        }
        let slow = judged_from_the_start(60, &[(60, 40); 8]);
        assert_eq!(slow.iter().position(|slow| *slow), Some(7), "still found");

        // Not looked at for 4 s, while the stream was rebuilt twice.
        let (mut judge, mut at) = (Judge::default(), Instant::now());
        let mut look = |after: u32, shown, encoded| {
            at += SECOND * after;
            let counts = Counts {
                shown,
                encoded,
                worked: 0,
            };
            judge.behind(at, counts, 60) == Some(true)
        };
        for second in 0..=6 {
            assert!(!look(1, second * 60, second * 60));
        }
        assert!(!look(4, 600, 500));
        assert!(!look(1, 660, 530));
    }

    fn count_in(sharp: &SharpText, shown: u32, encoded: u32) {
        sharp.shown.fetch_add(shown, Ordering::Relaxed);
        sharp.encoded.fetch_add(encoded, Ordering::Relaxed);
    }

    /// Nine seconds of movement at 120, so many of them encoded: whether the
    /// PC is too slow now.
    fn stretch(sharp: &SharpText, at: &mut Instant, encoded: u32) -> bool {
        let mut slow = false;
        sharp.stands(Some(OWN));
        for _ in 0..=8 {
            slow |= sharp.look(120, 120, *at);
            *at += SECOND;
            count_in(sharp, 120, encoded);
        }
        sharp.begin();
        slow
    }

    #[test]
    fn a_pc_is_too_slow_after_three_slow_stretches_until_the_display_is_off() {
        let sharp = SharpText::default();
        sharp.turn_on();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_amf", 120, false, now);
        // A game starts: one stretch, however often it is seen.
        for _ in 0..5 {
            assert!(!stretch(&sharp, &mut now, 70));
        }
        now += APART;
        assert!(!stretch(&sharp, &mut now, 120));
        assert!(!stretch(&sharp, &mut now, 70), "the second");
        assert!(sharp.fits(OWN, 120, now));
        now += APART;
        assert!(stretch(&sharp, &mut now, 70), "the third");

        assert!(!sharp.fits(OWN, 120, now));
        assert!(!sharp.fits((2048, 2732), 120, now), "upright");
        assert!(sharp.fits(OWN, 60, now), "half the pictures");
        assert!(sharp.fits((2420, 1668), 120, now), "a smaller iPad");
        sharp.encoder_opened("hevc_amf", 120, false, now);
        assert!(sharp.fits(OWN, 120, now), "another encoder");
        sharp.encoder_opened("h264_amf", 120, false, now);
        sharp.picked((2420, 1668));
        assert!(!sharp.fits(OWN, 120, now), "picked for another iPad");
        sharp.picked((2048, 2732));
        assert!(sharp.fits(OWN, 120, now));

        for _ in 0..2 {
            now += APART;
            assert!(!stretch(&sharp, &mut now, 70));
        }
        sharp.forget();
        now += APART;
        assert!(!stretch(&sharp, &mut now, 70), "counted from the start");
        for third in [false, true] {
            now += APART;
            assert_eq!(stretch(&sharp, &mut now, 70), third);
        }

        // The next connection tries again, and one more is enough.
        for _ in 0..2 {
            sharp.forget();
            assert!(sharp.fits(OWN, 120, now));
            assert!(!stretch(&sharp, &mut now, 120));
            assert!(stretch(&sharp, &mut now, 70));
        }
        // Not after three good minutes, nor once someone picked a size.
        sharp.forget();
        for _ in 0..60 {
            assert!(!stretch(&sharp, &mut now, 120));
        }
        for third in [false, false, true] {
            now += APART;
            assert_eq!(stretch(&sharp, &mut now, 70), third);
        }
        sharp.picked(OWN);
        assert!(!stretch(&sharp, &mut now, 70));
    }

    /// Seconds of movement at 120, each picture taking so many milliseconds.
    /// How many of them until the PC is too slow.
    fn moves(sharp: &SharpText, at: &mut Instant, seconds: u32, took: f64) -> Option<u32> {
        sharp.stands(Some(OWN));
        // Some take longer than others, so some are lost.
        let encoded = if took > 6.0 { 96 } else { 120 };
        (1..=seconds).find(|_| {
            *at += SECOND;
            count_in(sharp, 120, encoded);
            sharp.worked(SECOND.mul_f64(took * f64::from(encoded) / 1000.0));
            sharp.look(120, 120, *at)
        })
    }

    #[test]
    fn a_pc_that_is_slow_by_itself_has_the_smaller_size_soon_and_keeps_it() {
        let sharp = SharpText::default();
        sharp.turn_on();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_amf", 120, false, now);
        // One look to start from, five seconds to settle, then nine.
        assert_eq!(moves(&sharp, &mut now, 60, 6.8), Some(15));
        assert!(!sharp.fits(OWN, 120, now));
        // The next connection, and another text size.
        sharp.forget();
        sharp.connected();
        sharp.picked(OWN);
        assert!(!sharp.fits(OWN, 120, now));
        assert!(sharp.fits(OWN, 60, now), "half the pictures");
        sharp.encoder_opened("hevc_amf", 120, false, now);
        assert!(sharp.fits(OWN, 120, now), "another encoder");
        sharp.encoder_opened("h264_amf", 120, false, now);

        // Tried again in a quiet moment, and once is enough.
        sharp.stands(None);
        for _ in 0..(SMALLER_FOR + STILL).as_secs() {
            now += SECOND;
            assert!(!sharp.look(120, 120, now));
        }
        assert!(sharp.fits(OWN, 120, now));
        sharp.begin();
        assert_eq!(moves(&sharp, &mut now, 60, 6.8), Some(9));
        assert!(!sharp.fits(OWN, 120, now));

        // Restart, for a new driver or another setting: from the start.
        sharp.restarted();
        assert!(sharp.fits(OWN, 120, now));
        sharp.begin();
        assert_eq!(moves(&sharp, &mut now, 600, 3.0), None);
    }

    /// The card was fast before the game, so it is the game that is slow.
    #[test]
    fn a_game_that_takes_the_card_for_a_minute_costs_no_sharp_text() {
        let sharp = SharpText::default();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_amf", 120, false, now);
        assert_eq!(moves(&sharp, &mut now, 10, 5.5), None);
        assert_eq!(moves(&sharp, &mut now, 60, 9.0), None);
        for _ in 0..20 {
            assert_eq!(moves(&sharp, &mut now, 300, 5.5), None);
            assert_eq!(moves(&sharp, &mut now, 60, 9.0), None);
        }
    }

    /// Each further time the PC is too slow, it has the smaller size for
    /// longer. It changes back only while nobody would see it.
    #[test]
    fn the_ipad_s_own_pixels_come_back_in_a_quiet_moment() {
        let sharp = SharpText::default();
        sharp.turn_on();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_amf", 120, false, now);
        for _ in 0..TIMES {
            stretch(&sharp, &mut now, 70);
            now += APART;
        }
        for minutes in [10, 20, 40, 80, 160, 320, 320] {
            assert!(!sharp.fits(OWN, 120, now));
            sharp.stands(None);
            let gave_up = now - APART - SECOND;
            let mut looks = |seconds: u32, shown, touched| {
                for _ in 0..seconds {
                    now += SECOND;
                    count_in(&sharp, shown, shown);
                    if touched {
                        sharp.touched(now);
                    }
                    assert!(!sharp.look(120, 120, now));
                }
                (sharp.fits(OWN, 120, now), now - gave_up)
            };
            let (fits, after) = looks(minutes * 60 - 80, 0, false);
            assert!(!fits, "{after:?} is too soon");
            assert!(!looks(120, 1, false).0, "something moves");
            assert!(!looks(120, 0, true).0, "someone draws");
            assert!(!looks(2, 0, false).0, "only just now");
            assert!(looks(2, 0, false).0, "after {minutes} minutes");
            assert!(stretch(&sharp, &mut now, 70), "one is enough");
            now += APART;
        }
        sharp.picked(OWN);
        assert!(!stretch(&sharp, &mut now, 70), "from the start");
    }

    /// Strokes of the Pencil, each half a second: the screen shows 120
    /// pictures a second and then none, and capture looks `each` so often.
    /// Every picture it takes is encoded. How many slow stretches that is.
    fn strokes(each: Duration, pause: bool) -> usize {
        let sharp = SharpText::default();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_nvenc", 60, false, now);
        sharp.stands(Some(OWN));
        let frame_time = SECOND / 60;
        for half in 0..40 {
            for _ in 0..(SECOND / 2).div_duration_f64(each).round() as u32 {
                if half % 2 == 0 || !pause {
                    let pictures = (each.as_secs_f64() * 120.0).round() as u32;
                    sharp.shown(pictures, each, frame_time);
                    sharp.encoded();
                }
            }
            now += SECOND / 2;
            if half % 2 == 1 {
                assert!(!sharp.look(60, 60, now), "one stretch is not enough");
            }
        }
        let slow = sharp.state.lock().slow.take();
        slow.map_or(0, |(_, stretches)| stretches.len())
    }

    #[test]
    fn strokes_on_a_faster_screen_are_no_slow_pc() {
        let keeps_up = SECOND / 60;
        assert_eq!(strokes(keeps_up, true), 0);
        assert_eq!(strokes(keeps_up, false), 0);
        // Capture gets every second one of the 60: that is a slow PC.
        assert_eq!(strokes(keeps_up * 2, true), 1);
        assert_eq!(strokes(keeps_up * 2, false), 1);
    }

    #[test]
    fn a_game_now_and_then_is_no_slow_pc() {
        let sharp = SharpText::default();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_nvenc", 120, false, now);
        for _ in 0..20 {
            assert!(!stretch(&sharp, &mut now, 70));
            now += WITHIN / 2;
        }
    }

    #[test]
    fn a_slow_connection_and_an_encoder_on_its_way_are_no_slow_pc() {
        let sharp = SharpText::default();
        let mut now = Instant::now();
        sharp.encoder_opened("h264_amf", 120, false, now);
        sharp.stands(Some(OWN));
        let mut slow = 0;
        // The connection takes no more, seen twice in each three seconds.
        for second in 0..600 {
            if second % 2 == 0 {
                sharp.sending_waits(now);
            }
            now += SECOND;
            count_in(&sharp, 120, 70);
            slow += u32::from(sharp.look(120, 120, now));
        }
        // Smoother is back from a rest, its encoder still at 60.
        sharp.encoder_opened("h264_amf", 60, false, now);
        for _ in 0..600 {
            now += SECOND;
            count_in(&sharp, 120, 60);
            slow += u32::from(sharp.look(120, 120, now));
        }
        // It begins one: two seconds at 120 say nothing about 60.
        sharp.encoder_opened("h264_amf", 120, false, now);
        for second in 0..20 {
            let (encoded, fps) = match second {
                0..12 => (120, 120),
                12..14 => (60, 120),
                _ => (60, 60),
            };
            now += SECOND;
            count_in(&sharp, 120, encoded);
            slow += u32::from(sharp.look(fps, 120, now));
        }
        assert_eq!(slow, 0);
        assert!(sharp.state.lock().slow.is_none());
    }

    #[test]
    fn smoother_rests_unless_the_ipad_s_own_pixels_are_the_reason() {
        let sharp = SharpText::default();
        sharp.turn_on();
        let start = Instant::now();
        let few = |pictures, shown| Few {
            pictures,
            shown,
            moving: SECOND * 3,
        };
        let slow = few(210, 360);
        sharp.encoder_opened("h264_amf", 120, false, start);
        assert!(!sharp.gives_way(slow, 120, 120, start), "a smaller size");
        sharp.stands(Some(OWN));
        assert!(sharp.gives_way(slow, 120, 120, start), "just rebuilt");
        assert!(sharp.fits(OWN, 120, start), "which says nothing");
        let mut now = start;
        for _ in 0..=SETTLES.as_secs() {
            now += SECOND;
            sharp.look(120, 120, now);
        }
        assert!(!sharp.gives_way(few(72, 72), 120, 120, now), "a film");
        assert!(!sharp.gives_way(few(200, 240), 120, 120, now), "a game");
        assert!(sharp.state.lock().rested.is_none(), "not the PC's fault");
        assert!(!sharp.gives_way(slow, 120, 120, now), "the first time");
        sharp.sending_waits(now - SECOND);
        assert!(!sharp.gives_way(slow, 120, 120, now), "the connection");
        now += SECOND * 3;
        assert!(sharp.fits(OWN, 120, now));
        assert!(sharp.gives_way(slow, 120, 120, now), "again");
        assert!(!sharp.fits(OWN, 120, now));
        assert!(sharp.gives_way(slow, 120, 120, now), "on its way");
        assert!(!sharp.gives_way(slow, 120, 120, now + CHANGES), "once");
        sharp.stands(None);
        sharp.encoder_opened("libx264", 120, true, now);
        assert!(!sharp.gives_way(slow, 120, 120, now), "it stands in");
    }

    #[test]
    fn the_processor_alone_keeps_the_smaller_pictures() {
        let now = Instant::now();
        let sharp = SharpText::default();
        sharp.encoder_opened("h264_nvenc", 60, false, now);
        assert!(!sharp.fits(OWN, 60, now), "off, as in every test");
        sharp.turn_on();
        let first = SharpText::default();
        first.turn_on();
        for (chosen, fits) in [("libx264", false), ("h264_nvenc", true)] {
            first.encoder_chosen(chosen);
            assert_eq!(first.fits(OWN, 60, now), fits, "before it opened");
        }
        assert!(sharp.fits(OWN, 60, now));
        // For a moment, while the graphics card comes back.
        sharp.encoder_opened("libx264", 60, true, now);
        assert!(sharp.fits(OWN, 60, now + SECOND * 40));
        sharp.encoder_opened("libx264", 60, true, now + SECOND * 40);
        assert!(!sharp.fits(OWN, 60, now + SECOND * 45));
        sharp.encoder_opened("h264_nvenc", 60, false, now + SECOND * 50);
        assert!(sharp.fits(OWN, 60, now + SECOND * 50));
        // The PC has no other.
        sharp.encoder_opened("libx264", 60, false, now);
        assert!(!sharp.fits(OWN, 60, now));
        sharp.encoder_opened("h264_nvenc", 60, false, now);
        // What Windows refused: too few scales stay too few.
        type Refuse = fn(&SharpText);
        let refusals: [(Refuse, [bool; 3]); 6] = [
            (|sharp| sharp.refused(OWN, true), [true, true, false]),
            (|sharp| sharp.refused(OWN, false), [false, true, true]),
            // It took one in between.
            (
                |sharp| {
                    sharp.refused(OWN, false);
                    sharp.taken(OWN);
                    sharp.refused(OWN, false);
                },
                [false, true, true],
            ),
            // Not once more at each connection.
            (
                |sharp| (0..2).for_each(|_| sharp.refused(OWN, false)),
                [false, true, false],
            ),
            // The desktop comes and goes, and it is refused each time.
            (
                |sharp| (0..=AWAY_MOST).for_each(|_| sharp.refused(OWN, true)),
                [false, true, false],
            ),
            (|sharp| sharp.too_few(OWN), [false; 3]),
        ];
        let ends: [Refuse; 3] = [
            |sharp| {
                sharp.desktop_is_back();
            },
            |sharp| sharp.picked((2048, 2732)),
            |sharp| sharp.connected(),
        ];
        for (refuse, fits_after) in refusals {
            for (end, fits) in ends.into_iter().zip(fits_after) {
                refuse(&sharp);
                assert!(!sharp.fits((2048, 2732), 60, now));
                assert!(sharp.fits((2420, 1668), 60, now), "another iPad");
                end(&sharp);
                assert_eq!(sharp.fits(OWN, 60, now), fits);
                sharp.taken(OWN);
            }
        }
    }
}
