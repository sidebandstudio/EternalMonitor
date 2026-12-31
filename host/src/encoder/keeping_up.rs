//! Whether the encoder keeps up with the screen, and what is done when it
//! doesn't.
//!
//! An NVIDIA card with little else to do lowers its clocks, and doesn't count
//! encoding as a reason to raise them. A picture then takes 24 ms instead of
//! 7 (RTX 5080, 5120x1440 HEVC) and only 40 of 60 come. The desktop alone
//! keeps a card awake on some PCs and not on others, for example when the
//! monitor hangs on another card. Opening a device wakes it for about 7 s, so
//! that is done while pictures take too long ([`SleepingCard`]).
//!
//! A screen too large for H.264 on the card came from the processor before.
//! When the card doesn't keep up with it as HEVC, the processor gets its
//! chance again ([`WideScreen`]).

use std::time::{Duration, Instant};

/// What an encoder did in a while.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Span {
    /// How much of the time it worked. Close to 1 when pictures wait for it.
    busy: f64,
    per_picture: Duration,
    /// Pictures a second: those it took, and those the screen gave.
    taken: f64,
    given: f64,
}

impl Span {
    /// Pictures were missed because the encoder was at work, not because the
    /// network or the desktop was slow. More than 60 are a bonus.
    fn is_behind(&self) -> bool {
        self.busy > 0.9 && self.taken < 0.9 * self.given.min(60.0)
    }
}

/// Adds up pictures to a [`Span`].
#[derive(Debug)]
struct Work {
    length: Duration,
    /// Since when, and the number of the picture before.
    from: Option<(Instant, u64)>,
    busy: Duration,
    taken: u32,
}

impl Work {
    fn new(length: Duration) -> Self {
        Self {
            length,
            from: None,
            busy: Duration::ZERO,
            taken: 0,
        }
    }

    /// Picture `number` of the capture is through after `busy`.
    fn picture(&mut self, number: u64, busy: Duration, now: Instant) -> Option<Span> {
        let Some((from, before)) = self.from else {
            self.from = Some((now, number));
            return None;
        };
        self.busy += busy;
        self.taken += 1;
        let took = now.saturating_duration_since(from);
        if took < self.length {
            return None;
        }
        let span = Span {
            busy: self.busy.as_secs_f64() / took.as_secs_f64(),
            per_picture: self.busy / self.taken,
            taken: f64::from(self.taken) / took.as_secs_f64(),
            given: number.saturating_sub(before) as f64 / took.as_secs_f64(),
        };
        *self = Self::new(self.length);
        self.from = Some((now, number));
        Some(span)
    }
}

/// Says when to wake an NVIDIA card that sleeps while it encodes.
#[derive(Debug)]
pub(super) struct SleepingCard {
    work: Work,
    woken: Option<Woken>,
    wait: Duration,
}

/// The last time a card was woken.
#[derive(Debug)]
struct Woken {
    at: Instant,
    /// How long a picture took then, and the least since.
    before: Duration,
    least: Duration,
    helped: bool,
}

impl SleepingCard {
    /// The shortest time between two. The card is awake for longer.
    const AGAIN: Duration = Duration::from_secs(3);
    /// The longest, when it doesn't help: the card is slow, not asleep.
    const AGAIN_AT_MOST: Duration = Duration::from_secs(600);
    /// Little enough that no picture is missed yet.
    const BUSY: f64 = 0.75;
    /// A card is awake within 0.3 s. Pictures that get faster later do so for
    /// another reason: a game beside it has less to draw.
    const HELPS_WITHIN: Duration = Duration::from_millis(1500);

    pub fn new() -> Self {
        Self {
            work: Work::new(Duration::from_millis(500)),
            woken: None,
            wait: Self::AGAIN,
        }
    }

    /// As for [`Work::picture`]. Whether to wake the card now.
    pub fn picture(&mut self, number: u64, busy: Duration, now: Instant) -> bool {
        let Some(span) = self.work.picture(number, busy, now) else {
            return false;
        };
        if let Some(woken) = self.woken.as_mut() {
            if now.saturating_duration_since(woken.at) <= Self::HELPS_WITHIN
                && span.per_picture < woken.before.mul_f64(0.65)
            {
                woken.helped = true;
            }
            woken.least = span.per_picture.min(woken.least);
            // Asleep it takes about three times as long.
            if span.per_picture > woken.least.mul_f64(2.0) {
                // It was awake and has dozed off since.
                self.wait = Self::AGAIN;
            }
        }
        if span.busy < Self::BUSY {
            return false;
        }
        if let Some(woken) = &self.woken {
            if now.saturating_duration_since(woken.at) < self.wait {
                return false;
            }
            self.wait = if woken.helped {
                Self::AGAIN
            } else {
                (self.wait * 2).min(Self::AGAIN_AT_MOST)
            };
        }
        self.woken = Some(Woken {
            at: now,
            before: span.per_picture,
            least: span.per_picture,
            helped: false,
        });
        true
    }
}

/// Which encoder a screen too large for H.264 on the card runs on, by how
/// they keep up with it. Changes twice at most.
#[derive(Debug)]
pub(super) struct WideScreen {
    work: Work,
    on: On,
    /// Whether the last picture was the card's.
    card: Option<bool>,
    /// Pictures a second of each second behind in a row.
    behind: Vec<f64>,
    /// A session that just opened is no measure.
    from: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum On {
    Card,
    /// The card managed this many a second.
    TryingProcessor(f64),
    Processor,
    /// The processor managed no more.
    CardForGood,
}

impl WideScreen {
    /// Seconds behind in a row that count. Waking the card takes one.
    const BEHIND: usize = 3;
    const SETTLE: Duration = Duration::from_secs(1);

    pub fn new() -> Self {
        Self {
            work: Work::new(Duration::from_secs(1)),
            on: On::Card,
            card: None,
            behind: Vec::new(),
            from: None,
        }
    }

    pub fn on_processor(&self) -> bool {
        matches!(self.on, On::TryingProcessor(_) | On::Processor)
    }

    /// As for [`Work::picture`], by the card or the processor. True when the
    /// other one gets the next picture.
    pub fn picture(&mut self, card: bool, number: u64, busy: Duration, now: Instant) -> bool {
        if self.card.replace(card) != Some(card) {
            self.work = Work::new(self.work.length);
            self.behind.clear();
            self.from = Some(now + Self::SETTLE);
        }
        // The one that is measured, not one that stands in while it opens.
        if card == self.on_processor() || self.from.is_some_and(|from| now < from) {
            return false;
        }
        let Some(span) = self.work.picture(number, busy, now) else {
            return false;
        };
        if span.is_behind() {
            self.behind.push(span.taken);
        } else {
            self.behind.clear();
        }
        let managed = (self.behind.len() == Self::BEHIND)
            .then(|| self.behind.drain(..).sum::<f64>() / Self::BEHIND as f64);
        self.on = match (self.on, managed) {
            (On::Card, Some(managed)) => On::TryingProcessor(managed),
            (On::TryingProcessor(card), Some(managed)) if managed < card => On::CardForGood,
            (On::TryingProcessor(_), Some(_)) => On::Processor,
            (on, _) => on,
        };
        card == self.on_processor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A screen of 60 pictures a second and an encoder that takes one at a
    /// time and always the newest.
    struct Screen {
        start: Instant,
        ms: f64,
        last: f64,
    }

    impl Screen {
        fn new() -> Self {
            Self {
                start: Instant::now(),
                ms: 0.0,
                last: -1.0,
            }
        }

        /// The next picture's number, once the encoder is done with it.
        fn picture(&mut self, per_picture: f64) -> (u64, Duration, Instant) {
            const EVERY: f64 = 1000.0 / 60.0;
            let number = (self.ms / EVERY).floor().max(self.last + 1.0);
            self.last = number;
            self.ms = self.ms.max(number * EVERY) + per_picture;
            let at = self.start + Duration::from_secs_f64(self.ms / 1000.0);
            (
                number as u64,
                Duration::from_secs_f64(per_picture / 1000.0),
                at,
            )
        }
    }

    #[test]
    fn a_card_that_is_awake_or_has_time_is_left_alone() {
        // RTX 5080, awake: 7.4 ms. And one asleep with 30 of 60 to encode.
        for (per_picture, every) in [(7.4, 1), (11.5, 1), (23.4, 2)] {
            let (mut card, mut screen) = (SleepingCard::new(), Screen::new());
            for _ in 0..3600 / every {
                let (number, busy, at) = screen.picture(per_picture);
                assert!(!card.picture(number, busy, at), "{per_picture} ms");
                screen.last += (every - 1) as f64;
            }
        }
    }

    #[test]
    fn a_card_that_sleeps_is_woken_in_time_whenever_it_dozes_off() {
        // As measured: 7 s after a device opened the card slows down in
        // steps, and it takes about 0.3 s to wake.
        let (mut card, mut screen) = (SleepingCard::new(), Screen::new());
        let mut woken: Vec<f64> = Vec::new();
        let mut pictures = 0;
        while screen.ms < 60_000.0 {
            let since = woken.last().map_or(f64::MAX, |at| screen.ms - at);
            let per_picture = match since {
                0.0..300.0 if woken.len() == 1 => 23.4,
                300.0..7_000.0 => 7.4,
                0.0..9_000.0 => 14.0,
                _ => 23.4,
            };
            let (number, busy, at) = screen.picture(per_picture);
            pictures += u32::from(screen.ms > 2_000.0);
            if card.picture(number, busy, at) {
                woken.push(screen.ms);
            }
        }
        assert!((7..=9).contains(&woken.len()), "{woken:?}");
        assert!(woken[0] < 700.0, "{woken:?}");
        assert!(pictures >= 58 * 60, "{pictures} of 3480");
    }

    #[test]
    fn a_card_that_is_only_slow_is_woken_ever_less_often() {
        let (mut card, mut screen) = (SleepingCard::new(), Screen::new());
        let mut woken = 0;
        while screen.ms < 3_600_000.0 {
            let (number, busy, at) = screen.picture(23.4);
            woken += u32::from(card.picture(number, busy, at));
        }
        assert!((8..=14).contains(&woken), "{woken} times in an hour");
    }

    #[test]
    fn a_card_beside_a_game_is_not_woken_all_the_time() {
        // Awake, but pictures take 10 to 16 ms, as the game has more or less
        // to draw. Faster ones aren't what waking did.
        for every in [2.0, 4.0, 7.0, 15.0, 40.0] {
            let (mut card, mut screen) = (SleepingCard::new(), Screen::new());
            let mut woken = 0;
            while screen.ms < 600_000.0 {
                let turn = screen.ms / 1000.0 / every * std::f64::consts::TAU;
                let (number, busy, at) = screen.picture(13.0 + 3.0 * turn.sin());
                woken += u32::from(card.picture(number, busy, at));
            }
            assert!(woken <= 12, "{woken} times in ten minutes, every {every} s");
        }
    }

    #[test]
    fn a_card_that_was_busy_but_awake_is_still_woken_once_it_sleeps() {
        // 14 ms awake: waking doesn't help, and the wait grows to minutes.
        let (mut card, mut screen) = (SleepingCard::new(), Screen::new());
        while screen.ms < 600_000.0 {
            let (number, busy, at) = screen.picture(14.0);
            card.picture(number, busy, at);
        }
        let mut woken = None;
        while screen.ms < 610_000.0 && woken.is_none() {
            let (number, busy, at) = screen.picture(40.0);
            woken = card.picture(number, busy, at).then_some(screen.ms);
        }
        assert!(woken.is_some_and(|at| at < 601_500.0), "{woken:?}");
    }

    /// Streams for a minute. The changes, and who has it in the end.
    fn wide(card_ms: f64, processor_ms: f64) -> (u32, &'static str, WideScreen) {
        let (mut wide, mut screen) = (WideScreen::new(), Screen::new());
        let mut changes = 0;
        while screen.ms < 60_000.0 {
            let card = !wide.on_processor();
            let (number, busy, at) = screen.picture(if card { card_ms } else { processor_ms });
            changes += u32::from(wide.picture(card, number, busy, at));
        }
        let who = if wide.on_processor() {
            "processor"
        } else {
            "card"
        };
        (changes, who, wide)
    }

    #[test]
    fn a_wide_screen_goes_back_to_the_processor_only_where_that_is_faster() {
        for (card, processor, changes, who) in [
            // The card keeps up, and nobody asks about the processor.
            (7.4, 9.8, 0, "card"),
            (15.0, 9.8, 0, "card"),
            // It doesn't, and the processor does (RTX 5080, asleep).
            (23.4, 9.8, 1, "processor"),
            // Neither does: the faster one keeps it.
            (23.4, 20.0, 1, "processor"),
            (23.4, 40.0, 2, "card"),
        ] {
            let (seen, by, _) = wide(card, processor);
            assert_eq!((seen, by), (changes, who), "{card} ms and {processor} ms");
        }
    }

    #[test]
    fn a_slow_network_or_a_short_dip_leaves_a_wide_screen_on_the_card() {
        // Pictures are missed because the sender waits, not the encoder.
        let (mut wide, mut screen) = (WideScreen::new(), Screen::new());
        while screen.ms < 60_000.0 {
            let (number, busy, at) = screen.picture(7.4);
            assert!(!wide.picture(true, number, busy, at));
            screen.ms += 30.0;
        }
        // Two seconds behind until the card is awake.
        let (mut wide, mut screen) = (WideScreen::new(), Screen::new());
        while screen.ms < 60_000.0 {
            let asleep = screen.ms % 10_000.0 < 2_000.0;
            let (number, busy, at) = screen.picture(if asleep { 23.4 } else { 7.4 });
            assert!(!wide.picture(true, number, busy, at));
        }
    }

    #[test]
    fn the_processor_standing_in_for_a_card_that_opens_says_nothing() {
        let (mut wide, mut screen) = (WideScreen::new(), Screen::new());
        while screen.ms < 10_000.0 {
            let (number, busy, at) = screen.picture(40.0);
            assert!(!wide.picture(false, number, busy, at));
        }
        assert!(!wide.on_processor());
    }
}
