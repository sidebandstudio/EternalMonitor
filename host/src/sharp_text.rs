//! Whether this PC draws the second screen's three text sizes at the iPad's
//! own pixels, with Windows' scale for the size of the text. They need more
//! work than the smaller pictures an iPad enlarges, so a PC that has only its
//! processor to encode, or that falls behind with them, keeps those.
//!
//! What a PC was too slow for is remembered for its encoder, the iPad's size
//! and the frame rate. It is tried again after an update of the app or a new
//! graphics driver, and when someone picks a text size.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::control::SharedControl;
use crate::vdd_settings::RecordSaver;

/// In the app data folder: what this PC was too slow for.
pub const RECORD: &str = "vdd-too-slow.json";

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
/// The processor stands in for a graphics card that failed. It comes back
/// within 40 s if it does (`encoder::STALL_RETRY_WAITS`).
const STANDS_IN: Duration = Duration::from_secs(45);

/// An encoder, a size with the long side first, and a frame rate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Work {
    encoder: String,
    size: (u32, u32),
    fps: u32,
}

/// The file, and the app and graphics drivers it was written with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Record {
    app: String,
    graphics: Vec<String>,
    too_slow: Vec<Work>,
}

#[derive(Debug, Default)]
struct State {
    record: Record,
    /// The sizes where Windows didn't take a scale in this app run.
    refused: Vec<(u32, u32)>,
    path: Option<PathBuf>,
    saver: Arc<RecordSaver>,
    encoder: String,
    /// The processor encodes in place of a graphics card, since then.
    stands_in: Option<Instant>,
    judge: Judge,
}

#[derive(Debug, Default)]
pub struct SharpText {
    /// On Windows, once [`Self::open`] ran.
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
    /// The counts at `now`. True when the PC fell behind for
    /// [`JUDGED_OVER`].
    fn too_slow(&mut self, now: Instant, shown: u32, encoded: u32, fps: u32) -> bool {
        let last = self.last.replace((now, shown, encoded));
        let last = last.filter(|(at, ..)| now.saturating_duration_since(*at) < LOOKED_AWAY);
        let Some((at, shown_then, encoded_then)) = last else {
            self.since = Some(now);
            (self.moving, self.due, self.done) = Default::default();
            return false;
        };
        let settled = self.since.is_some_and(|since| at >= since + SETTLES);
        if !settled {
            return false;
        }
        let passed = now.saturating_duration_since(at);
        let most = f64::from(fps) * passed.as_secs_f64();
        let due = f64::from(shown.wrapping_sub(shown_then)).min(most);
        if due < MOVES * most {
            (self.moving, self.due, self.done) = Default::default();
            return false;
        }
        self.moving += passed;
        self.due += due;
        self.done += encoded.wrapping_sub(encoded_then);
        if self.moving < JUDGED_OVER {
            return false;
        }
        let behind = f64::from(self.done) < KEEPS_UP * self.due;
        (self.moving, self.due, self.done) = Default::default();
        behind
    }
}

fn long_side_first((a, b): (u32, u32)) -> (u32, u32) {
    (a.max(b), a.min(b))
}

impl SharpText {
    /// From now on, with what the app at version `app` found on this PC with
    /// these `graphics` cards and drivers.
    pub fn open(&self, dir: &Path, app: &str, graphics: &[String]) {
        let path = dir.join(RECORD);
        let saved: Record = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let same = saved.app == app && saved.graphics == graphics;
        let too_slow = if same { saved.too_slow } else { Vec::new() };
        let mut state = self.state.lock();
        state.record = Record {
            app: app.to_string(),
            graphics: graphics.to_vec(),
            too_slow,
        };
        state.path = Some(path);
        drop(state);
        self.on.store(true, Ordering::SeqCst);
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Windows didn't take a scale at these pixels. Not tried again until the
    /// app starts anew.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn refused(&self, size: (u32, u32)) {
        self.state.lock().refused.push(long_side_first(size));
    }

    /// The second screen showed `pictures` more.
    #[cfg(windows)]
    pub(crate) fn shown(&self, pictures: u32) {
        self.shown.fetch_add(pictures, Ordering::Relaxed);
    }

    pub(crate) fn encoded(&self) {
        self.encoded.fetch_add(1, Ordering::Relaxed);
    }

    /// The stream goes on with `encoder`. `stands_in`: in place of the
    /// graphics card's, which failed.
    pub(crate) fn encoder_opened(&self, encoder: &str, stands_in: bool, now: Instant) {
        let mut state = self.state.lock();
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
        !without_card
            && !state.refused.contains(&size)
            && !state.encoder.starts_with("lib")
            && !state
                .record
                .too_slow
                .iter()
                .any(|work| (&*work.encoder, work.size, work.fps) == (&state.encoder, size, fps))
    }

    /// Someone picked a text size for an iPad with these pixels: try again
    /// what the PC was too slow for.
    pub(crate) fn picked(&self, size: (u32, u32)) {
        let mut state = self.state.lock();
        let before = state.record.too_slow.len();
        let size = long_side_first(size);
        state.record.too_slow.retain(|work| work.size != size);
        if state.record.too_slow.len() != before {
            state.save();
        }
    }

    /// The second screen was set anew, or its capture: judged anew.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn begin(&self) {
        self.state.lock().judge = Judge::default();
    }

    /// About once a second while the second screen has the iPad's own pixels
    /// for a text size. `fps`: the stream's rate now, `planned`: without the
    /// moments it rests. True when the PC turned out too slow, which is
    /// remembered.
    #[cfg(any(windows, test, debug_assertions))]
    pub(crate) fn look(&self, size: (u32, u32), fps: u32, planned: u32, now: Instant) -> bool {
        let shown = self.shown.load(Ordering::Relaxed);
        let encoded = self.encoded.load(Ordering::Relaxed);
        let mut state = self.state.lock();
        if state.stands_in.is_some() || state.encoder.is_empty() {
            state.judge = Judge::default();
            return false;
        }
        if !state.judge.too_slow(now, shown, encoded, fps) {
            return false;
        }
        let work = Work {
            encoder: state.encoder.clone(),
            size: long_side_first(size),
            fps: planned,
        };
        tracing::info!(
            ?work,
            "This PC falls behind with the second screen's text at the iPad's own pixels"
        );
        state.record.too_slow.push(work);
        state.save();
        true
    }

    /// Waits for the record to be written, when the app quits.
    pub(crate) fn flush(&self, wait: Duration) -> bool {
        let saver = Arc::clone(&self.state.lock().saver);
        saver.flush(wait)
    }
}

impl State {
    fn save(&self) {
        if let (Some(path), Ok(text)) = (&self.path, serde_json::to_string(&self.record)) {
            self.saver.queue(path.clone(), text);
        }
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
    shared.sharp_text.on.store(true, Ordering::SeqCst);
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

    fn opened(dir: &Path, app: &str, driver: &str) -> SharpText {
        let sharp = SharpText::default();
        sharp.open(dir, app, &[driver.to_string()]);
        sharp.encoder_opened("h264_amf", false, Instant::now());
        sharp
    }

    #[test]
    fn what_was_too_slow_is_remembered_until_something_changes() {
        let dir = std::env::temp_dir().join(format!("eternal-sharp-text-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let now = Instant::now();
        let sharp = opened(&dir, "0.4.0", "Radeon 1");
        for second in 0..=8 {
            assert!(sharp.fits(OWN, 120, now));
            let at = now + SECOND * second;
            assert_eq!(sharp.look(OWN, 120, 120, at), second == 8);
            sharp.shown.fetch_add(120, Ordering::Relaxed);
            sharp.encoded.fetch_add(70, Ordering::Relaxed);
        }
        assert!(!sharp.fits(OWN, 120, now));
        assert!(!sharp.fits((2048, 2732), 120, now), "upright");
        assert!(sharp.fits(OWN, 60, now), "half the pictures");
        assert!(sharp.fits((2420, 1668), 120, now), "a smaller iPad");
        sharp.encoder_opened("hevc_amf", false, now);
        assert!(sharp.fits(OWN, 120, now), "another encoder");
        assert!(sharp.flush(Duration::from_secs(5)));

        assert!(!opened(&dir, "0.4.0", "Radeon 1").fits(OWN, 120, now));
        assert!(opened(&dir, "0.4.1", "Radeon 1").fits(OWN, 120, now));
        assert!(opened(&dir, "0.4.0", "Radeon 2").fits(OWN, 120, now));

        let picked = opened(&dir, "0.4.0", "Radeon 1");
        picked.picked((2420, 1668));
        assert!(!picked.fits(OWN, 120, now), "for another iPad");
        picked.picked((2048, 2732));
        assert!(picked.fits(OWN, 120, now));
        assert!(picked.flush(Duration::from_secs(5)));
        assert!(opened(&dir, "0.4.0", "Radeon 1").fits(OWN, 120, now));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_processor_alone_keeps_the_smaller_pictures() {
        let now = Instant::now();
        let sharp = SharpText::default();
        sharp.encoder_opened("h264_nvenc", false, now);
        assert!(!sharp.fits(OWN, 60, now), "off, as in every test");
        sharp.on.store(true, Ordering::SeqCst);
        assert!(sharp.fits(OWN, 60, now));
        // For a moment, while the graphics card comes back.
        sharp.encoder_opened("libx264", true, now);
        assert!(sharp.fits(OWN, 60, now + SECOND * 40));
        sharp.encoder_opened("libx264", true, now + SECOND * 40);
        assert!(!sharp.fits(OWN, 60, now + SECOND * 45));
        sharp.encoder_opened("h264_nvenc", false, now + SECOND * 50);
        assert!(sharp.fits(OWN, 60, now + SECOND * 50));
        // The PC has no other.
        sharp.encoder_opened("libx264", false, now);
        assert!(!sharp.fits(OWN, 60, now));
        sharp.encoder_opened("h264_nvenc", false, now);
        sharp.refused((2048, 2732));
        assert!(!sharp.fits(OWN, 60, now));
        assert!(sharp.fits((2420, 1668), 60, now), "another iPad");
    }
}
