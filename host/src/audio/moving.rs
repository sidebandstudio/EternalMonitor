//! How a PC goes silent while its sound still reaches the device.
//!
//! The output is muted. Whether what Windows records of an output is still
//! there then depends on the output: some make the mute part of it. So it is
//! watched. If a program plays and nothing arrives, the sound is taken from
//! the programs instead, before any output, which Windows can do since 2020.
//! If that brings nothing either, the PC plays too: sound twice is better than
//! none.

use std::any::Any;
use std::cell::Cell;
use std::time::{Duration, Instant};

/// Where the sound is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// What the output plays: only its own sound, so this comes first.
    Output,
    /// What every program but this one plays, on any output.
    Programs,
}

/// How long a program may play without anything arriving. Many times what a
/// sound takes, so that a busy PC's stutter doesn't count.
const ARRIVES_WITHIN: Duration = Duration::from_millis(500);
/// How often to look whether one plays, while nothing arrives.
const LOOK_EVERY: Duration = Duration::from_millis(50);
/// How often Windows is asked who sits at this PC.
const AWAY_EVERY: Duration = Duration::from_millis(500);

/// `moves`, but not while another user sits at this PC: Windows has one mute
/// per output for all of them.
pub fn here_only(
    moves: impl Fn() -> bool + 'static,
    away: impl Fn() -> bool + 'static,
) -> Box<dyn Fn() -> bool> {
    let looked = Cell::new(None);
    Box::new(move || {
        if !moves() {
            return false;
        }
        let known: Option<(Instant, bool)> = looked.get();
        let known = known.filter(|(at, _)| at.elapsed() < AWAY_EVERY);
        let (at, away) = known.unwrap_or_else(|| (Instant::now(), away()));
        looked.set(Some((at, away)));
        !away
    })
}

/// One output of a PC, and its sound on the way to the device.
pub struct Moving {
    from: From,
    /// The PC is silent until this is dropped.
    quiet: Option<Box<dyn Any>>,
    /// The sound arrives neither way while the PC is silent.
    plays_too: bool,
    was_wanted: bool,
    plays_since: Option<Instant>,
    look_at: Option<Instant>,
}

impl Moving {
    /// `known`: what [`Self::arrives`] said about this output before.
    pub fn new(known: Option<From>) -> Self {
        Self {
            from: known.unwrap_or(From::Programs),
            quiet: None,
            plays_too: known.is_none(),
            was_wanted: false,
            plays_since: None,
            look_at: None,
        }
    }

    /// The PC plays on another output now. It stays silent meanwhile: what
    /// keeps it so follows the sound.
    pub fn follow(&mut self, known: Option<From>) {
        let quiet = self.quiet.take();
        *self = Self {
            quiet,
            ..Self::new(known)
        };
    }

    /// How this output's sound arrives while the PC is silent. `None`: it
    /// doesn't, so the PC plays too.
    pub fn arrives(&self) -> Option<From> {
        (!self.plays_too).then_some(self.from)
    }

    /// Where to record now, if the PC is `wanted` silent or not.
    pub fn from(&mut self, wanted: bool, silence: impl FnOnce() -> Box<dyn Any>) -> From {
        // Who had both and wants it silent again gets another try.
        if !wanted && std::mem::take(&mut self.was_wanted) {
            self.plays_too = false;
        }
        self.was_wanted |= wanted;
        if !wanted || self.plays_too {
            self.quiet = None;
            self.plays_since = None;
            return From::Output;
        }
        if self.quiet.is_none() {
            self.quiet = Some(silence());
        }
        self.from
    }

    /// The programs' sound can't be recorded here.
    pub fn no_programs(&mut self) {
        self.plays_too = true;
    }

    /// Something was recorded, or `silence` was. `plays`: a program can be
    /// heard on this output, or could be without the mute.
    pub fn heard(&mut self, silence: bool, now: Instant, plays: impl FnOnce() -> bool) {
        if !silence || self.quiet.is_none() {
            self.plays_since = None;
            return;
        }
        if self.look_at.is_some_and(|at| now < at) {
            return;
        }
        self.look_at = Some(now + LOOK_EVERY);
        if !plays() {
            self.plays_since = None;
            return;
        }
        let since = *self.plays_since.get_or_insert(now);
        if now - since < ARRIVES_WITHIN {
            return;
        }
        self.plays_since = None;
        match self.from {
            From::Output => self.from = From::Programs,
            From::Programs => self.plays_too = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    /// A PC whose recordings may stop with the mute.
    struct Pc {
        moving: Moving,
        silent: Rc<Cell<u32>>,
        now: Instant,
        output_stops: bool,
        programs_stop: bool,
        plays: bool,
    }

    struct Silent(Rc<Cell<u32>>);

    impl Drop for Silent {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    impl Pc {
        fn new(output_stops: bool, programs_stop: bool) -> Self {
            Self {
                moving: Moving::new(Some(From::Output)),
                silent: Rc::default(),
                now: Instant::now(),
                output_stops,
                programs_stop,
                plays: true,
            }
        }

        /// Ten milliseconds. Whether the device hears something.
        fn step(&mut self, wanted: bool) -> bool {
            let silent = Rc::clone(&self.silent);
            let from = self.moving.from(wanted, || {
                silent.set(silent.get() + 1);
                Box::new(Silent(Rc::clone(&silent)))
            });
            assert!(self.silent.get() <= 1);
            let stops = match from {
                From::Output => self.output_stops,
                From::Programs => self.programs_stop,
            };
            let arrives = self.plays && !(stops && self.silent.get() == 1);
            self.now += Duration::from_millis(10);
            let plays = self.plays;
            self.moving.heard(!arrives, self.now, || plays);
            arrives
        }

        fn steps(&mut self, count: usize, wanted: bool) -> Vec<bool> {
            (0..count).map(|_| self.step(wanted)).collect()
        }
    }

    #[test]
    fn the_pc_is_silent_and_every_sound_arrives() {
        let mut pc = Pc::new(false, false);
        assert!(pc.steps(200, true).iter().all(|arrives| *arrives));
        assert_eq!(pc.silent.get(), 1);
        assert_eq!(pc.moving.from, From::Output);
        // The user wants both: it plays at once.
        assert!(pc.step(false));
        assert_eq!(pc.silent.get(), 0);
    }

    #[test]
    fn an_output_whose_mute_is_recorded_too_gives_way_to_the_programs() {
        let mut pc = Pc::new(true, false);
        let heard = pc.steps(200, true);
        let missed = heard.iter().filter(|arrives| !**arrives).count();
        assert!((1..=56).contains(&missed), "{missed} steps without sound");
        assert!(heard[missed..].iter().all(|arrives| *arrives));
        assert_eq!(pc.silent.get(), 1);
        // Known from then on, also after the user had both for a while.
        pc.steps(5, false);
        assert!(pc.steps(200, true).iter().all(|arrives| *arrives));
    }

    #[test]
    fn sound_that_arrives_neither_way_plays_on_both() {
        let mut pc = Pc::new(true, true);
        let missed = pc.steps(200, true).iter().filter(|it| !**it).count();
        assert!((1..=112).contains(&missed), "{missed} steps without sound");
        assert_eq!(pc.silent.get(), 0);
        assert_eq!(pc.moving.arrives(), None);
        assert!(pc.steps(200, true).iter().all(|arrives| *arrives));
        assert_eq!(pc.silent.get(), 0, "it doesn't try again and again");
        // Another output may do it, and so may another try by the user.
        pc.moving.follow(Some(From::Output));
        pc.step(true);
        assert_eq!(pc.silent.get(), 1);
    }

    #[test]
    fn the_pc_is_silent_only_for_the_user_who_sits_at_it() {
        let (moves, away) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(false)));
        let (asks, who) = (Rc::clone(&moves), Rc::clone(&away));
        let silent = here_only(move || asks.get(), move || who.get());
        assert!(silent());
        away.set(true);
        let changes = |to: bool| {
            let from = Instant::now();
            while silent() != to {
                assert!(from.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        changes(false);
        away.set(false);
        changes(true);
        moves.set(false);
        assert!(!silent());
    }

    /// The next time the sound moves, nothing is missed at all.
    #[test]
    fn an_output_whose_sound_never_arrived_is_known() {
        let mut pc = Pc::new(true, true);
        pc.moving = Moving::new(None);
        // Until the device says that it plays.
        pc.steps(5, false);
        assert!(pc.steps(200, true).iter().all(|arrives| *arrives));
        assert_eq!(pc.silent.get(), 0);
        // The user has both, and then not: it may have been a bad moment.
        (pc.output_stops, pc.programs_stop) = (true, false);
        pc.step(false);
        pc.steps(200, true);
        assert_eq!(pc.silent.get(), 1);
        assert_eq!(pc.moving.arrives(), Some(From::Programs));
    }

    #[test]
    fn programs_that_cannot_be_recorded_leave_the_pc_playing() {
        let mut pc = Pc::new(true, false);
        pc.steps(100, true);
        assert_eq!(pc.moving.from, From::Programs);
        pc.moving.no_programs();
        assert!(pc.steps(50, true).iter().all(|arrives| *arrives));
        assert_eq!(pc.silent.get(), 0);
    }

    /// A pause in the music, or a click that is over before it could arrive.
    #[test]
    fn silence_is_no_reason_to_change_anything() {
        let mut pc = Pc::new(true, false);
        for _ in 0..50 {
            pc.plays = true;
            pc.steps(10, true);
            pc.plays = false;
            pc.steps(30, true);
        }
        assert_eq!(pc.moving.from, From::Output);
        assert_eq!(pc.silent.get(), 1);
    }

    #[test]
    fn the_pc_stays_silent_when_its_output_changes() {
        let mut pc = Pc::new(false, false);
        pc.step(true);
        pc.moving.follow(Some(From::Programs));
        assert_eq!(pc.silent.get(), 1);
        pc.step(true);
        assert_eq!(pc.silent.get(), 1);
        assert_eq!(pc.moving.from, From::Programs);
    }
}
