//! When to ask for a GitHub star: twice at most on a computer, after some
//! days of use, and only when a stream has just ended well.
//!
//! Only rules, each with the day it is given. The window draws the card
//! (`gui::star_ask`) and says what is around it.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::transport::session::EndReason;
use eternal_wire::v2::control::ByeReason;

/// A day counts once a stream on it lasted this long.
pub const LONG_STREAM: Duration = Duration::from_secs(5 * 60);
/// Asked from this day on. The app on the iPad asks later (`StarAsk`), so
/// nobody is asked on both sides on the same day.
pub const FIRST_AFTER: u32 = 3;
/// "Not now": asked once more after this many further days.
pub const AGAIN_AFTER: u32 = 10;
pub const TIMES: u32 = 2;
/// How long the window is in sight and nobody does anything before it asks.
pub const WAIT: f64 = 2.0;
/// An iPad app that left the screen may be back in a moment.
pub const MAY_RETURN: f64 = 20.0;

/// What is kept in the settings file. Days are as
/// [`local_time::today`](crate::local_time::today) says them, 0 for none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StarAsk {
    /// Days with a long stream, and the last of them.
    pub days: u32,
    pub last_day: u32,
    /// How often the question was on screen, and on which day last.
    pub asked: u32,
    pub asked_on: u32,
    /// Not before `days` is this much.
    pub not_before: u32,
    /// The day the feedback question was last seen or answered.
    pub feedback_on: u32,
    /// The stream that counted, so that one that goes on past midnight
    /// counts one day.
    #[serde(skip)]
    pub counted: Option<u32>,
}

impl StarAsk {
    pub fn is_new(&self) -> bool {
        *self == Self::default()
    }

    /// Called with the stream's id and age while there is one. Whether
    /// something changed that is to be saved.
    pub fn observe(&mut self, stream: Option<(u32, Duration)>, today: u32) -> bool {
        let Some((id, age)) = stream else {
            return false;
        };
        if age < LONG_STREAM || self.counted == Some(id) {
            return false;
        }
        self.counted = Some(id);
        if today == self.last_day {
            return false;
        }
        self.last_day = today;
        self.days += 1;
        true
    }

    /// The feedback question is on screen, or was answered.
    pub fn feedback_seen(&mut self, today: u32) -> bool {
        std::mem::replace(&mut self.feedback_on, today) != today
    }

    /// Whether to ask when a stream ends today. `starred`: the star was
    /// clicked, anywhere and in any version. `feedback_due`: the feedback
    /// question waits, and goes first.
    pub fn due(&self, today: u32, starred: bool, feedback_due: bool) -> bool {
        !starred
            && !feedback_due
            && self.asked < TIMES
            && self.days >= self.not_before.max(FIRST_AFTER)
            && self.last_day == today
            && self.asked_on != today
            && self.feedback_on != today
    }

    /// The question comes on screen.
    pub fn asked(&mut self, today: u32) {
        self.asked += 1;
        self.asked_on = today;
    }

    /// Not now, or Escape. A question that went by itself is no answer.
    pub fn not_now(&mut self) {
        self.not_before = self.days + AGAIN_AFTER;
    }
}

/// Whether a stream ended well, and after how many seconds that is certain:
/// at once when somebody ended it, on the iPad or here. Most people lock the
/// iPad or leave the app instead, which is as good once it didn't come back.
pub fn ended_well(reason: EndReason) -> Option<f64> {
    match reason {
        EndReason::Goodbye(ByeReason::UserDisconnect) | EndReason::Stopped => Some(0.0),
        EndReason::Goodbye(ByeReason::AppBackground) => Some(MAY_RETURN),
        _ => None,
    }
}

/// A good end that nobody was asked after yet. It is kept for its day while
/// nobody sees the window. The next stream puts an end to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GoodEnd {
    day: u32,
    certain_at: f64,
    /// The window is in sight since then, and nobody did anything.
    quiet_since: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    /// Look again, after so many seconds at the latest if that is known.
    Wait(Option<f64>),
    /// Now, if all is calm. Either way this end is used up.
    Ask,
    /// Not after this one.
    Drop,
}

impl GoodEnd {
    pub fn new(reason: EndReason, now: f64, today: u32) -> Option<Self> {
        ended_well(reason).map(|certain_after| Self {
            day: today,
            certain_at: now + certain_after,
            quiet_since: None,
        })
    }

    /// `acts`: somebody clicks, types or scrolls in the window.
    pub fn next(&mut self, now: f64, today: u32, in_sight: bool, acts: bool) -> Next {
        if today != self.day {
            return Next::Drop;
        }
        if !in_sight {
            self.quiet_since = None;
            return Next::Wait(None);
        }
        if now < self.certain_at {
            return Next::Wait(Some(self.certain_at - now));
        }
        if acts {
            return Next::Drop;
        }
        let left = *self.quiet_since.get_or_insert(now) + WAIT - now;
        if left > 0.0 {
            Next::Wait(Some(left))
        } else {
            Next::Ask
        }
    }
}

/// What keeps the question away, or takes it off the screen again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Around {
    /// Another page.
    pub elsewhere: bool,
    /// An iPad streams, connects or wants to pair.
    pub ipad: bool,
    /// The first start or the tour.
    pub first_steps: bool,
    /// An update is offered, under way or ready, or was just installed.
    pub update: bool,
    /// What's new waits to be seen.
    pub news: bool,
    /// The page shows a notice, a question or something that is wrong.
    pub notice: bool,
    /// A dialog, a menu or a text field.
    pub open: bool,
}

impl Around {
    pub fn is_calm(self) -> bool {
        self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::session::StageFailure;

    const LONG: Duration = LONG_STREAM;

    /// `days` days with a long stream, the last of them `last`.
    fn used(days: u32, last: u32) -> StarAsk {
        let mut ask = StarAsk::default();
        for day in last + 1 - days..=last {
            assert!(ask.observe(Some((day, LONG)), day));
        }
        ask
    }

    #[test]
    fn a_day_counts_once_with_a_stream_of_five_minutes() {
        let mut ask = StarAsk::default();
        assert!(!ask.observe(None, 100));
        assert!(!ask.observe(Some((1, LONG - Duration::from_millis(1))), 100));
        assert!(ask.observe(Some((1, LONG)), 100));
        assert!(!ask.observe(Some((1, LONG * 2)), 100));
        assert!(!ask.observe(Some((2, LONG)), 100), "the same day");
        assert_eq!(ask.days, 1);
        // One stream past midnight is one day.
        assert!(!ask.observe(Some((2, LONG * 100)), 101));
        assert!(ask.observe(Some((3, LONG)), 101));
        assert_eq!(ask.days, 2);
    }

    #[test]
    fn it_asks_from_the_third_day_and_only_on_a_day_that_counts() {
        assert!(!used(2, 102).due(102, false, false));
        let ask = used(3, 103);
        assert!(ask.due(103, false, false));
        assert!(!ask.due(104, false, false), "nothing long today");
        assert!(used(30, 130).due(130, false, false), "it can wait");
    }

    #[test]
    fn not_now_is_asked_once_more_after_ten_further_days() {
        let mut ask = used(3, 103);
        ask.asked(103);
        assert!(!ask.due(103, false, false), "on screen already");
        ask.not_now();
        for day in 104..=112 {
            ask.observe(Some((day, LONG)), day);
            assert!(!ask.due(day, false, false), "{day}");
        }
        ask.observe(Some((113, LONG)), 113);
        assert!(ask.due(113, false, false));
        ask.asked(113);
        ask.not_now();
        for day in 114..=200 {
            ask.observe(Some((day, LONG)), day);
            assert!(!ask.due(day, false, false), "never a third time: {day}");
        }
    }

    #[test]
    fn a_question_that_went_by_itself_is_no_answer_but_one_of_the_two() {
        let mut ask = used(3, 103);
        ask.asked(103);
        assert!(!ask.due(103, false, false), "not twice on one day");
        ask.observe(Some((104, LONG)), 104);
        assert!(ask.due(104, false, false), "no ten days for that");
        ask.asked(104);
        ask.observe(Some((105, LONG)), 105);
        assert!(!ask.due(105, false, false));
    }

    #[test]
    fn whoever_clicked_the_star_is_never_asked() {
        // Also in a version from before the question.
        assert!(!used(3, 103).due(103, true, false));
        assert!(!used(50, 150).due(150, true, false));
    }

    #[test]
    fn the_feedback_question_goes_first_and_has_its_day() {
        let mut ask = used(3, 103);
        assert!(!ask.due(103, false, true));
        assert!(ask.feedback_seen(103));
        assert!(!ask.feedback_seen(103), "saved already");
        assert!(!ask.due(103, false, false));
        ask.observe(Some((104, LONG)), 104);
        assert!(ask.due(104, false, false));
    }

    #[test]
    fn an_end_on_purpose_is_good_at_once_and_a_left_app_after_a_while() {
        use EndReason::*;
        assert_eq!(ended_well(Goodbye(ByeReason::UserDisconnect)), Some(0.0));
        assert_eq!(ended_well(Stopped), Some(0.0));
        assert_eq!(ended_well(Goodbye(ByeReason::AppBackground)), Some(20.0));
        for reason in [
            Goodbye(ByeReason::Error),
            Goodbye(ByeReason::Superseded),
            Liveness,
            Superseded,
            Shutdown,
            Failed(StageFailure::Encoder),
            LinkLost,
            Revoked,
        ] {
            assert_eq!(ended_well(reason), None, "{reason:?}");
            assert_eq!(GoodEnd::new(reason, 0.0, 100), None);
        }
    }

    const LEFT: EndReason = EndReason::Goodbye(ByeReason::AppBackground);

    #[test]
    fn two_quiet_seconds_after_somebody_ended_it() {
        let mut end = GoodEnd::new(EndReason::Stopped, 50.0, 100).unwrap();
        assert_eq!(end.next(50.0, 100, true, false), Next::Wait(Some(2.0)));
        assert_eq!(end.next(51.5, 100, true, false), Next::Wait(Some(0.5)));
        assert_eq!(end.next(52.0, 100, true, false), Next::Ask);
        // Somebody does something meanwhile.
        let mut end = GoodEnd::new(EndReason::Stopped, 50.0, 100).unwrap();
        assert_eq!(end.next(50.0, 100, true, false), Next::Wait(Some(2.0)));
        assert_eq!(end.next(51.0, 100, true, true), Next::Drop);
    }

    #[test]
    fn an_app_that_was_left_has_twenty_seconds_to_come_back() {
        let mut end = GoodEnd::new(LEFT, 50.0, 100).unwrap();
        assert_eq!(end.next(50.0, 100, true, false), Next::Wait(Some(20.0)));
        // Nothing has ended yet, so what somebody does here is no answer.
        assert_eq!(end.next(60.0, 100, true, true), Next::Wait(Some(10.0)));
        assert_eq!(end.next(70.0, 100, true, false), Next::Wait(Some(2.0)));
        assert_eq!(end.next(72.0, 100, true, false), Next::Ask);
        let mut end = GoodEnd::new(LEFT, 50.0, 100).unwrap();
        end.next(70.0, 100, true, false);
        assert_eq!(end.next(71.0, 100, true, true), Next::Drop);
    }

    #[test]
    fn an_end_nobody_saw_is_kept_until_the_window_is_in_sight() {
        for reason in [EndReason::Stopped, LEFT] {
            let mut end = GoodEnd::new(reason, 50.0, 100).unwrap();
            for now in [50.0, 60.0, 5000.0] {
                assert_eq!(end.next(now, 100, false, false), Next::Wait(None));
            }
            // The two seconds begin once it is seen, and begin again.
            assert_eq!(end.next(5001.0, 100, true, false), Next::Wait(Some(2.0)));
            assert_eq!(end.next(5002.0, 100, false, false), Next::Wait(None));
            assert_eq!(end.next(6000.0, 100, true, false), Next::Wait(Some(2.0)));
            assert_eq!(end.next(6002.0, 100, true, false), Next::Ask);
        }
        // Seen before it was certain.
        let mut end = GoodEnd::new(LEFT, 50.0, 100).unwrap();
        assert_eq!(end.next(55.0, 100, false, false), Next::Wait(None));
        assert_eq!(end.next(56.0, 100, true, false), Next::Wait(Some(14.0)));
    }

    #[test]
    fn a_kept_end_is_dropped_the_next_day_or_when_somebody_acts() {
        let kept = GoodEnd::new(EndReason::Stopped, 50.0, 100).unwrap();
        assert_eq!({ kept }.next(9000.0, 101, true, false), Next::Drop);
        assert_eq!({ kept }.next(9000.0, 101, false, false), Next::Drop);
        assert_eq!({ kept }.next(9000.0, 100, true, true), Next::Drop);
    }

    #[test]
    fn anything_around_it_keeps_it_away() {
        assert!(Around::default().is_calm());
        let around: [fn(&mut Around); 7] = [
            |around| around.elsewhere = true,
            |around| around.ipad = true,
            |around| around.first_steps = true,
            |around| around.update = true,
            |around| around.news = true,
            |around| around.notice = true,
            |around| around.open = true,
        ];
        for (at, set) in around.iter().enumerate() {
            let mut now = Around::default();
            set(&mut now);
            assert!(!now.is_calm(), "{at}");
        }
    }

    #[test]
    fn it_is_read_back_as_saved_and_an_older_file_has_none() {
        let mut ask = used(4, 104);
        ask.asked(104);
        ask.not_now();
        let text = serde_json::to_string(&ask).unwrap();
        let read: StarAsk = serde_json::from_str(&text).unwrap();
        assert_eq!((read.days, read.not_before), (4, 14));
        assert_eq!((read.asked, read.asked_on), (1, 104));
        assert!(serde_json::from_str::<StarAsk>("{}").unwrap().is_new());
    }
}
