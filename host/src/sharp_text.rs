//! Whether this PC draws the second screen's three text sizes at the iPad's
//! own pixels, with Windows' scale for the size of the text. They need more
//! work than the smaller pictures an iPad enlarges, so a PC that has only its
//! processor to encode, or that falls behind with them, keeps those.
//!
//! A game, a battery or a PC that just woke up can hold a fast one back for a
//! while. So it takes [`TIMES`] slow stretches, [`APART`] from each other and
//! [`WITHIN`] of the first. What it was too slow for is tried again at the
//! next connection, where one slow stretch is enough, and when someone picks a
//! text size. Someone who chose Smoother wants it smooth: there one is enough
//! at once, before Smoother rests ([`SharpText::gives_way`]).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::control::SharedControl;
use crate::picture::Few;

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

#[derive(Debug, Default)]
struct State {
    /// Since the display was turned on.
    too_slow: Vec<Work>,
    /// The same when it was last turned off.
    too_slow_before: Vec<Work>,
    /// What the PC was slow at, and when.
    slow: Option<(Work, Vec<Instant>)>,
    /// The sizes where Windows has too few scales.
    too_few: Vec<(u32, u32)>,
    /// The sizes where it didn't say, or didn't take one.
    refused: Vec<(u32, u32)>,
    /// The same while the desktop was away, as it can for any.
    refused_away: Vec<(u32, u32)>,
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
    /// The processor encodes in place of a graphics card, since then.
    stands_in: Option<Instant>,
    judge: Judge,
}

#[derive(Debug, Default)]
pub struct SharpText {
    /// On Windows, once [`Self::turn_on`] ran.
    on: AtomicBool,
    /// How many pictures the second screen showed, and how many left the
    /// encoder.
    shown: AtomicU32,
    encoded: AtomicU32,
    state: Mutex<State>,
}

/// Counts over the movement so far.
#[derive(Debug, Default)]
struct Judge {
    /// The first look.
    since: Option<Instant>,
    last: Option<(Instant, u32, u32)>,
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

    /// The counts at `now`. True when the PC fell behind for
    /// [`JUDGED_OVER`].
    fn too_slow(&mut self, now: Instant, shown: u32, encoded: u32, fps: u32) -> bool {
        let last = self.last.replace((now, shown, encoded));
        let last = last.filter(|(at, ..)| now.saturating_duration_since(*at) < LOOKED_AWAY);
        let Some((at, shown_then, encoded_then)) = last else {
            self.since = Some(now);
            self.again();
            return false;
        };
        if !self.settled(at) {
            return false;
        }
        let passed = now.saturating_duration_since(at);
        let most = f64::from(fps) * passed.as_secs_f64();
        let due = f64::from(shown.wrapping_sub(shown_then)).min(most);
        if due < MOVES * most {
            self.again();
            return false;
        }
        self.moving += passed;
        self.due += due;
        self.done += encoded.wrapping_sub(encoded_then);
        if self.moving < JUDGED_OVER {
            return false;
        }
        let behind = f64::from(self.done) < KEEPS_UP * self.due;
        self.again();
        behind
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
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn too_few(&self, size: (u32, u32)) {
        self.state.lock().too_few.push(long_side_first(size));
    }

    /// Windows didn't say which scales it has at these pixels, or didn't take
    /// one. Tried again at the next connection, when someone picks a text
    /// size, and after an `away` desktop as soon as it is back.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn refused(&self, size: (u32, u32), away: bool) {
        let mut state = self.state.lock();
        if away {
            state.refused_away.push(long_side_first(size));
        } else {
            state.refused.push(long_side_first(size));
        }
    }

    /// The desktop is there. Whether something Windows refused while it was
    /// away can be tried again.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn desktop_is_back(&self) -> bool {
        !std::mem::take(&mut self.state.lock().refused_away).is_empty()
    }

    /// An iPad connected.
    pub(crate) fn connected(&self) {
        let mut state = self.state.lock();
        state.refused.clear();
        state.refused_away.clear();
    }

    /// The display was brought to its size and scale.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn stands(&self, at_own_pixels: Option<(u32, u32)>) {
        self.state.lock().at_own_pixels = at_own_pixels.map(long_side_first);
    }

    /// The second screen showed `pictures` more.
    #[cfg(windows)]
    pub(crate) fn shown(&self, pictures: u32) {
        self.shown.fetch_add(pictures, Ordering::Relaxed);
    }

    /// How many pictures the second screen showed so far, wrapping around.
    pub(crate) fn shown_so_far(&self) -> u32 {
        self.shown.load(Ordering::Relaxed)
    }

    pub(crate) fn encoded(&self) {
        self.encoded.fetch_add(1, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn encoded_so_far(&self) -> u32 {
        self.encoded.load(Ordering::Relaxed)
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
            && ![&state.too_few, &state.refused, &state.refused_away]
                .iter()
                .any(|sizes| sizes.contains(&size))
            && !encoder.starts_with("lib")
            && !state
                .too_slow
                .iter()
                .any(|work| (&*work.encoder, work.size, work.fps) == (&state.encoder, size, fps))
    }

    /// Someone picked a text size for an iPad with these pixels: try again
    /// what the PC was too slow for, and what Windows refused.
    pub(crate) fn picked(&self, size: (u32, u32)) {
        let mut state = self.state.lock();
        let size = long_side_first(size);
        state.too_slow.retain(|work| work.size != size);
        state.too_slow_before.retain(|work| work.size != size);
        state.slow = None;
        state.refused.retain(|refused| *refused != size);
        state.refused_away.retain(|refused| *refused != size);
    }

    /// The display was turned off: the next connection tries again.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn forget(&self) {
        let mut state = self.state.lock();
        state.too_slow_before = std::mem::take(&mut state.too_slow);
        state.slow = None;
        state.at_own_pixels = None;
    }

    /// The second screen was set anew, or its capture: judged anew.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn begin(&self) {
        self.state.lock().judge = Judge::default();
    }

    /// About once a second while the second screen has the iPad's own pixels
    /// for a text size. `fps`: the stream's rate now, `planned`: without the
    /// moments it rests. True when the PC turned out too slow.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn look(&self, size: (u32, u32), fps: u32, planned: u32, now: Instant) -> bool {
        let shown = self.shown.load(Ordering::Relaxed);
        let encoded = self.encoded.load(Ordering::Relaxed);
        let mut state = self.state.lock();
        // Not while the encoder still has the lower rate of a rest.
        if state.stands_in.is_some() || state.encoder.is_empty() || state.encoder_fps < fps {
            state.judge = Judge::default();
            return false;
        }
        let last = state.judge.last.map(|(at, ..)| at);
        let behind = state.judge.too_slow(now, shown, encoded, fps);
        if state.sending_waited.is_some() && state.sending_waited >= last {
            state.judge.again();
            return false;
        }
        if !behind {
            return false;
        }
        let work = Work {
            encoder: state.encoder.clone(),
            size: long_side_first(size),
            fps: planned,
        };
        let mut stretches = match state.slow.take() {
            Some((before, stretches)) if before == work => stretches,
            _ => Vec::new(),
        };
        stretches.retain(|at| now < *at + WITHIN);
        if stretches.last().is_some_and(|at| now < *at + APART) {
            state.slow = Some((work, stretches));
            return false;
        }
        stretches.push(now);
        let again = state.too_slow_before.contains(&work);
        tracing::info!(
            ?work,
            times = stretches.len(),
            again,
            "This PC falls behind with the second screen's text at the iPad's own pixels"
        );
        if stretches.len() < TIMES && !again {
            state.slow = Some((work, stretches));
            return false;
        }
        state.too_slow.push(work);
        true
    }

    /// Too few pictures for Smoother came to an encoder that then rests at
    /// Automatic's frame rate. True when it doesn't have to: the screen
    /// showed more, and with less work the PC may keep up, so the second
    /// screen gets the smaller size at the worker's next look. Also while the
    /// stream was just rebuilt, which says nothing yet. A film, and a slow
    /// connection, make Smoother rest. `fps`: offered, `planned`: without
    /// the moments Smoother rests.
    pub(crate) fn gives_way(&self, few: Few, fps: u32, planned: u32, now: Instant) -> bool {
        let mut state = self.state.lock();
        let Some(size) = state.at_own_pixels else {
            return false;
        };
        if state.stands_in.is_some() || state.encoder.is_empty() {
            return false;
        }
        if !state.judge.settled(now) || state.encoder_fps < fps {
            return true;
        }
        let waited = |at: Instant| now.saturating_duration_since(at) <= few.moving;
        let due = f64::from(few.shown).min(f64::from(fps) * few.moving.as_secs_f64());
        if state.sending_waited.is_some_and(waited) || f64::from(few.pictures) >= KEEPS_UP * due {
            return false;
        }
        let work = Work {
            encoder: state.encoder.clone(),
            size,
            fps: planned,
        };
        if state.too_slow.contains(&work) {
            return false;
        }
        tracing::info!(
            ?work,
            ?few,
            "This PC is too slow for Smoother with the second screen's text at the iPad's own pixels"
        );
        state.slow = None;
        state.too_slow.push(work);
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
        let (mut shown, mut encoded) = (u32::MAX - 100, u32::MAX - 100);
        assert!(!judge.too_slow(start, shown, encoded, fps));
        let mut at = start;
        seconds
            .iter()
            .map(|&(more, done)| {
                at += SECOND;
                shown = shown.wrapping_add(more);
                encoded = encoded.wrapping_add(done);
                judge.too_slow(at, shown, encoded, fps)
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
            judge.too_slow(at, shown, encoded, 60)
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
        for _ in 0..=8 {
            slow |= sharp.look(OWN, 120, 120, *at);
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
            assert!(stretch(&sharp, &mut now, 70));
        }
        // Not after one that kept up, nor once someone picked a size.
        sharp.forget();
        sharp.forget();
        assert!(!stretch(&sharp, &mut now, 70));
        for _ in 0..2 {
            now += APART;
            stretch(&sharp, &mut now, 70);
        }
        sharp.forget();
        sharp.picked(OWN);
        assert!(!stretch(&sharp, &mut now, 70));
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
        let mut slow = 0;
        // The connection takes no more, seen twice in each three seconds.
        for second in 0..600 {
            if second % 2 == 0 {
                sharp.sending_waits(now);
            }
            now += SECOND;
            count_in(&sharp, 120, 70);
            slow += u32::from(sharp.look(OWN, 120, 120, now));
        }
        // Smoother is back from a rest, its encoder still at 60.
        sharp.encoder_opened("h264_amf", 60, false, now);
        for _ in 0..600 {
            now += SECOND;
            count_in(&sharp, 120, 60);
            slow += u32::from(sharp.look(OWN, 120, 120, now));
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
            sharp.look(OWN, 120, 120, now);
        }
        assert!(!sharp.gives_way(few(72, 72), 120, 120, now), "a film");
        assert!(!sharp.gives_way(few(240, 250), 120, 120, now), "a game");
        sharp.sending_waits(now - SECOND);
        assert!(!sharp.gives_way(slow, 120, 120, now), "the connection");
        assert!(sharp.fits(OWN, 120, now));
        now += SECOND * 3;
        assert!(sharp.gives_way(slow, 120, 120, now));
        assert!(!sharp.fits(OWN, 120, now));
        assert!(!sharp.gives_way(slow, 120, 120, now), "once");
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
        let refusals: [(Refuse, [bool; 3]); 3] = [
            (|sharp| sharp.refused(OWN, true), [true, true, true]),
            (|sharp| sharp.refused(OWN, false), [false, true, true]),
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
                sharp.connected();
            }
        }
    }
}
