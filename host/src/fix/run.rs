//! The checks and repairs, one after the other, on the repair's thread.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use tracing::info;

use super::stops::Stops;
use super::{
    say, Act, Advice, Answer, Ask, Button, Facts, Firewall, Kept, Line, Link, Mark, Mode, Motion,
    Pc, Phase, Problem, Refused, ResumeStage, Second, Sees, Setting, Step, Stream, Text,
};
use crate::capture::recovery::CaptureBlock;
use crate::control::{VddStatus, DEFAULT_TARGET_FPS};
use crate::transport::cable::way::Say;
use crate::updates::OlderSide;
use crate::vdd::VddTaskHealth;
use crate::vdd_device::{DeviceState, VddProblem};

/// How often a wait looks again.
const LOOK: Duration = Duration::from_millis(100);
/// A check stays on screen at least this long, so the list can be followed.
const READABLE: Duration = Duration::from_millis(400);
/// Reading the firewall's rules, and starting the stream.
const SOON: Duration = Duration::from_secs(10);
/// The iPad comes back after a restart of the stream or the app.
const COMES_BACK: Duration = Duration::from_secs(45);
/// Longer than every wait of a second screen's start together.
const SECOND_SCREEN: Duration = Duration::from_secs(90);
/// Someone answers in the cable's window and waits for a download.
const INSTALLS: Duration = Duration::from_secs(30 * 60);
/// The picture stays without a stop for this long.
const SMOOTH: Duration = Duration::from_secs(30);
/// A stream that has just begun runs evenly by then.
const SETTLES: Duration = Duration::from_secs(3);
/// Enough reports to say how good the connection is, and whether the picture
/// stops all the time.
const LISTEN: Duration = Duration::from_secs(5);
/// A second screen that works is on the iPad by then, if anything moves on
/// it.
const ARRIVES: Duration = Duration::from_secs(10);
/// A report of the iPad is about the second before it: this many reports
/// after the first one since a change, one is about nothing older.
const LATE: u32 = 2;
/// Half of the quality, but never less than this.
const LOWEST_BPS: u32 = 5_000_000;
/// The next start of the app never gets less than this. Below it the quality
/// is lower only for now.
const LOWEST_SAVED_BPS: u32 = 10_000_000;
const SOFTWARE: &str = "libx264";

/// Why a repair ends before its last step.
enum End {
    /// The person stopped it, or the window is gone.
    Stopped,
    /// The person switched what it is about.
    Theirs(Advice),
}
use End::Stopped;
type Go<T> = Result<T, End>;

/// What a step found.
enum Found {
    /// Nothing is wrong here.
    Fine(Text),
    /// The stream is on now, and this was in its way. Something else may be
    /// wrong too.
    Started(Text),
    /// The iPad is here, over the cable or not: it reaches this PC.
    Connected {
        usb: bool,
    },
    /// The connection is weak: said first, before anything is tried.
    Weak(Text),
    /// It couldn't be told.
    Unknown,
    /// There is nothing to check or try here.
    Skip,
    Fixed(Fixed),
    /// It was tried and didn't help, and goes back.
    NoHelp(Text),
    You(Advice),
}

struct Fixed {
    result: Text,
    note: Option<Text>,
    title: Text,
    body: Text,
    /// It was seen to work. Otherwise the person says so before anything is
    /// saved.
    sure: bool,
}

fn fixed(result: Text, title: Text, body: Text) -> Fixed {
    Fixed {
        result,
        note: None,
        title,
        body,
        sure: true,
    }
}

/// Nothing speaks against it, and only the person can tell.
fn ask_the_person(result: Text) -> Fixed {
    Fixed {
        sure: false,
        ..fixed(
            result,
            say("Is the picture right now?"),
            say("Look at your iPad and move something on it."),
        )
    }
}

/// What the iPad was seen to show.
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    /// New pictures, all the time.
    Yes,
    /// No stop, but nothing to be sure of either.
    Unsure,
    /// It stopped, or never came.
    No,
    /// The pictures reach it, and it shows none of them.
    Dark,
    /// It isn't connected any more.
    Gone,
    /// The PC turned its own screen off.
    LostPanel,
}

/// From where on what is seen says something about the last thing the repair
/// did: see [`Run::look`].
#[derive(Default)]
struct Since {
    /// [`Facts::starts`].
    start: u64,
    /// The iPad's last report before it.
    reports: u32,
    /// The first report after it.
    first: Option<u32>,
    /// [`Facts::cable_looks`].
    cable_looks: u64,
}

impl Since {
    /// `motion` is about nothing from before.
    fn is_new(&mut self, motion: &Motion) -> bool {
        if self.start == 0 {
            // Nothing was done yet.
            return true;
        }
        if motion.start.unwrap_or(0) < self.start || motion.reports <= self.reports {
            return false;
        }
        motion.reports >= *self.first.get_or_insert(motion.reports) + LATE
    }
}

/// A setting that is different now.
pub(super) struct Change {
    before: Setting,
    now: Setting,
    /// For the line with Undo.
    text: Text,
    /// So how it was has to be saved again.
    saved: bool,
}

impl Change {
    fn firewall(&self) -> bool {
        matches!(self.now, Setting::Firewall { .. })
    }

    /// The iPad may reach this PC because of it.
    fn reaches(&self) -> bool {
        self.firewall() || matches!(self.now, Setting::Streaming(_))
    }

    /// It did what it was for, though something else is wrong too.
    fn stays(&self) -> bool {
        self.reaches() || matches!(self.now, Setting::Size(_))
    }

    /// The person has set something else since: that isn't touched any more.
    fn theirs(&self, facts: &Facts) -> bool {
        is_set(&self.now, facts) == Some(false)
    }
}

/// Whether `setting` is how it is now. None: `facts` don't say.
fn is_set(setting: &Setting, facts: &Facts) -> Option<bool> {
    Some(match setting {
        Setting::Fps(fps) => facts.target_fps == *fps,
        Setting::Bitrate(bps) => facts.bitrate_bps == *bps,
        Setting::Encoder(name) => facts.encoder_choice == *name,
        Setting::Hevc(on) => facts.prefers_hevc == *on,
        Setting::Size(size) => facts.second.size? == *size,
        // A stream takes a moment to start or stop.
        Setting::Streaming(_) | Setting::Firewall { .. } => return None,
    })
}

fn you(title: &str, body: &str, button: Button) -> Found {
    Found::You(Advice {
        title: say(title),
        body: say(body),
        button,
    })
}

struct Run {
    pc: Box<dyn Pc>,
    link: Arc<Link>,
    answers: mpsc::Receiver<Answer>,
    problem: Problem,
    /// The button that started this said what would come up.
    agreed: bool,
    /// What isn't proven yet. All of it goes back when the repair stops.
    trying: Vec<Change>,
    /// What stays, saved, with its Undo.
    kept: Vec<Change>,
    /// The stream was off or in another program's way, and is on now.
    started: bool,
    weak: bool,
    /// The iPad was seen to show none of the pictures it gets.
    dark: bool,
    since: Since,
    /// The stream was on, so only the person can turn it off.
    was_on: bool,
    /// What the person has chosen, where the repair is about that.
    mode: Option<Mode>,
    /// The second screen was seen not to start.
    didnt_start: bool,
}

/// A repair from its start.
pub(super) fn run(
    pc: Box<dyn Pc>,
    link: Arc<Link>,
    answers: mpsc::Receiver<Answer>,
    agreed: bool,
    left: Vec<Change>,
) {
    let problem = link.view.lock().problem;
    info!(?problem, "Fix it started");
    guarded(pc, link, answers, problem, agreed, |run| {
        // The iPad may reach this PC only since then.
        run.started = left.iter().any(Change::reaches);
        run.kept = left;
        run.show_kept();
        let facts = run.pc.look();
        run.problem = which(problem, &facts);
        if matches!(run.problem, Problem::SecondScreen | Problem::Picture) {
            run.mode = Some(facts.mode);
        }
        let steps = steps(run.problem, &facts);
        run.link.view.lock().problem = run.problem;
        run.go(steps)
    });
}

/// A repair after the app's restart on the other card, or back from it.
pub(super) fn resume(
    pc: Box<dyn Pc>,
    link: Arc<Link>,
    answers: mpsc::Receiver<Answer>,
    card: String,
    stage: ResumeStage,
) {
    let problem = link.view.lock().problem;
    info!(?problem, ?stage, "Fix it goes on after a restart");
    guarded(pc, link, answers, problem, true, |run| {
        if stage == ResumeStage::Back {
            return run.failed(false);
        }
        run.show(|view| {
            view.phase = Phase::Checking;
            view.changing = true;
        });
        // Windows only gets a wish. What follows is about this card.
        if run.pc.card().as_ref() != Some(&card) {
            return run.card_back(Mark::Bad, say("Windows didn't change it"));
        }
        run.mode = Some(run.pc.look().mode);
        let seen = match run.on_the_other_card() {
            Ok(seen) => seen,
            // It showed nothing yet.
            Err(End::Theirs(_)) => Seen::Gone,
            Err(stopped) => return Err(stopped),
        };
        let fixed = match seen {
            Seen::Yes if run.problem == Problem::SecondScreen => fixed(
                say("Works"),
                say("Fixed. Your second screen is back"),
                say("Your PC now uses its other graphics card for EternalMonitor."),
            ),
            Seen::Yes if run.froze() => fixed(
                say("Works"),
                say("Fixed. The picture is smooth again"),
                say("Your PC now uses its other graphics card for EternalMonitor."),
            ),
            Seen::Unsure if run.problem == Problem::SecondScreen => ask_the_person(say("It is on")),
            Seen::Yes | Seen::Unsure => ask_the_person(say("No stops for 30 seconds")),
            Seen::Gone => return run.card_back(Mark::Open, say("Not checked")),
            _ => return run.card_back(Mark::Bad, say("Didn't help")),
        };
        run.end_line(Mark::Good, fixed.result, None);
        let change = say("EternalMonitor now uses the {card}").with("card", card);
        run.show(|view| {
            view.kept = Some(Kept::Card(change));
            view.ran = seen == Seen::Yes || run.problem != Problem::SecondScreen;
        });
        run.done(fixed.title, fixed.body)?;
        if run.problem == Problem::SecondScreen && run.look()?.second.proven.is_some() {
            if let Some(advice) = on_the_home_page(run.what_they_see()?) {
                return run.needs_you(advice);
            }
        }
        run.show(|view| view.kept = None);
        run.card_back(Mark::Bad, say("Didn't help"))
    });
}

/// Runs `work`. However it ends, also in a panic, nothing stays that was
/// only being tried, and what does stay is shown.
fn guarded(
    pc: Box<dyn Pc>,
    link: Arc<Link>,
    answers: mpsc::Receiver<Answer>,
    problem: Problem,
    agreed: bool,
    work: impl FnOnce(&mut Run) -> Go<()>,
) {
    let mut run = Run {
        pc,
        link,
        answers,
        problem,
        agreed,
        trying: Vec::new(),
        kept: Vec::new(),
        started: false,
        weak: false,
        dark: false,
        since: Since::default(),
        was_on: false,
        mode: None,
        didnt_start: false,
    };
    let ended = catch_unwind(AssertUnwindSafe(|| match work(&mut run) {
        Err(End::Theirs(advice)) => run.stands_back(advice),
        ended => ended,
    }));
    let phase = run.link.view.lock().phase.clone();
    let shown = !matches!(phase, Phase::Checking | Phase::Ask(_));
    // Even when what failed fails again here.
    let _ = catch_unwind(AssertUnwindSafe(|| run.put_everything_back()));
    match ended {
        Ok(Ok(())) => info!("Fix it ended"),
        Ok(Err(_)) => {
            info!("Fix it stopped");
            if !shown && !run.kept.is_empty() {
                let _ = catch_unwind(AssertUnwindSafe(|| run.say_what_stays()));
            }
        }
        Err(_) => {
            tracing::error!("Fix it failed, and put back what it was trying");
            let _ = catch_unwind(AssertUnwindSafe(|| run.failed(false)));
        }
    }
    // Whoever left a page that said it is done has seen its Undo.
    if !matches!(phase, Phase::Done { .. }) {
        *run.link.left.lock() = run.kept;
    }
}

/// The second screen didn't start.
fn failed(facts: &Facts) -> bool {
    matches!(
        facts.second.status,
        VddStatus::Failed | VddStatus::TaskFailed
    )
}

/// Which problem it is, from what the person said and what is so.
fn which(problem: Problem, facts: &Facts) -> Problem {
    let cable = facts.reachable == 0 && facts.cabled > 0;
    match problem {
        // An iPad on a cable that doesn't work waits for the cable.
        Problem::Reach if cable && facts.ipad.is_none() => Problem::Cable,
        Problem::Unsure => {
            if facts.ipad.is_none() {
                which(Problem::Reach, facts)
            } else if facts.mode == Mode::Second && failed(facts) {
                Problem::SecondScreen
            } else {
                Problem::Picture
            }
        }
        problem => problem,
    }
}

/// What is checked and tried, in this order. What is certain and quick comes
/// first, then what changes the least.
fn steps(problem: Problem, facts: &Facts) -> Vec<Step> {
    use Step::*;
    let mut order = match problem {
        Problem::Reach | Problem::Unsure => vec![Running, Apps, Network, Firewall],
        Problem::Cable => vec![Running, Plugged, OnCable],
        Problem::SecondScreen => vec![Running, Driver, StartAgain, SmallerSize, OtherCard],
        Problem::Picture if facts.block == Some(CaptureBlock::UnsupportedOnThisGpu) => {
            vec![Running, OtherCard]
        }
        Problem::Picture => vec![
            Running,
            Sharing,
            Connection,
            Restart,
            LowerQuality,
            OtherFormat,
            OtherEncoder,
            OtherCard,
        ],
    };
    if facts.linux.is_some() {
        order.retain(|step| *step != OtherCard);
    }
    order
}

/// An iPad that shows none of its pictures needs them in another format next,
/// not fewer of them.
fn other_format_first(steps: &mut Vec<Step>, at: usize) {
    let ahead = steps.split_off(at);
    if !steps.contains(&Step::OtherFormat) {
        steps.push(Step::OtherFormat);
    }
    let left = |step: &Step| !matches!(step, Step::OtherFormat | Step::LowerQuality);
    steps.extend(ahead.into_iter().filter(left));
}

fn title(step: Step, encoder: &str, linux: bool) -> Text {
    say(match step {
        Step::Running => "EternalMonitor is running",
        Step::Apps => "The versions of both apps",
        Step::Network => "This PC is on a network",
        Step::Firewall if linux => "Wi-Fi discovery",
        Step::Firewall => "Windows Firewall",
        Step::Plugged => "The cable is plugged in",
        Step::OnCable => "Your iPad on the cable",
        Step::Driver if linux => "Virtual display",
        Step::Driver => "Second screen driver",
        Step::StartAgain => "Starting it again",
        Step::SmallerSize => "Starting it at a smaller size",
        Step::Sharing if linux => "Desktop sharing",
        Step::Sharing => "Windows shares the screen",
        Step::Connection => "Connection to the iPad",
        Step::Restart => "Restarting the picture",
        Step::LowerQuality => "Lowering the quality",
        Step::OtherFormat => "Another video format",
        Step::OtherEncoder if on_the_processor(encoder) => "Using the graphics card for the video",
        Step::OtherEncoder => "Using the processor for the video",
        Step::OtherCard => "The other graphics card",
        Step::Sees => "What do you see on your iPad?",
    })
}

fn on_the_processor(encoder: &str) -> bool {
    encoder.starts_with("lib")
}

impl Run {
    // ── What the window sees ────────────────────────────────────────────────

    fn show(&self, change: impl FnOnce(&mut super::View)) {
        change(&mut self.link.view.lock());
        (self.link.changed)();
    }

    /// The next line, for `steps[at]`.
    fn begin_line(&mut self, steps: &[Step], at: usize) {
        let facts = self.pc.look();
        let linux = facts.linux.is_some();
        let encoder = facts.encoder;
        let step = steps[at];
        self.show(|view| {
            view.phase = Phase::Checking;
            view.ahead = steps[at + 1..]
                .iter()
                .map(|&step| title(step, &encoder, linux))
                .collect();
            view.lines.push(Line {
                step,
                title: title(step, &encoder, linux),
                note: None,
                result: None,
            });
        });
    }

    fn note(&self, note: Text) {
        self.swap_note(Some(note));
    }

    /// The note from before.
    fn swap_note(&self, note: Option<Text>) -> Option<Text> {
        let mut before = None;
        self.show(|view| {
            if let Some(line) = view.lines.last_mut() {
                before = std::mem::replace(&mut line.note, note);
            }
        });
        before
    }

    fn end_line(&self, mark: Mark, result: Text, note: Option<Text>) {
        self.show(|view| {
            // What the person said isn't the end of a step.
            let mut steps = view.lines.iter_mut().rev();
            if let Some(line) = steps.find(|line| line.step != Step::Sees) {
                info!(step = ?line.step, ?mark, result = %result.english(), "Fix it");
                line.result = Some((mark, result));
                line.note = note;
            }
        });
    }

    fn drop_line(&self) {
        self.show(|view| {
            view.lines.pop();
        });
    }

    /// From here on it is trying, not only looking.
    fn changing(&self) {
        self.show(|view| view.changing = true);
    }

    fn froze(&self) -> bool {
        self.link.view.lock().froze
    }

    /// The line with Undo.
    fn show_kept(&self) {
        let mut texts: Vec<Text> = self
            .kept
            .iter()
            .chain(&self.trying)
            .map(|change| change.text.clone())
            .collect();
        texts.dedup();
        self.show(|view| view.kept = (!texts.is_empty()).then_some(Kept::Changes(texts)));
    }

    // ── Waiting ─────────────────────────────────────────────────────────────

    fn check_stop(&self) -> Go<()> {
        if self.link.stop.load(Ordering::SeqCst) {
            Err(Stopped)
        } else {
            Ok(())
        }
    }

    /// How it is now, without what is from before the last thing the repair
    /// did. Ends the repair when the person switched what it is about.
    fn look(&mut self) -> Go<Facts> {
        self.check_stop()?;
        let mut facts = self.pc.look();
        self.was_on |= facts.stream == Stream::On;
        if let Some(advice) = self.switched(&facts) {
            return Err(End::Theirs(advice));
        }
        facts.second.proven = facts
            .second
            .proven
            .filter(|&start| start >= self.since.start);
        if let Some(ipad) = &mut facts.ipad {
            ipad.motion = ipad.motion.filter(|motion| self.since.is_new(motion));
        }
        if facts.cable_looks < self.since.cable_looks {
            (facts.cabled, facts.reachable) = (0, 0);
        }
        Ok(facts)
    }

    /// What the person switched that the repair is about.
    fn switched(&self, facts: &Facts) -> Option<Advice> {
        if self.was_on && facts.stream == Stream::Off {
            return Some(Advice {
                title: say("Streaming is off"),
                body: say("Check again turns it on and starts over."),
                button: Button::Again,
            });
        }
        if self.mode.is_some_and(|mode| mode != facts.mode) {
            return Some(if self.problem == Problem::SecondScreen {
                not_chosen()
            } else {
                something_else()
            });
        }
        let theirs = self.trying.iter().any(|change| change.theirs(facts));
        theirs.then(something_else)
    }

    /// Looks for `time` at most, until `seen` has an answer. The clock stands
    /// while the PC is locked or Windows asks something.
    fn look_for<T>(
        &mut self,
        time: Duration,
        mut seen: impl FnMut(&mut Self, &Facts) -> Option<T>,
    ) -> Go<Option<T>> {
        let (mut left, mut locked_for) = (time, Duration::ZERO);
        let mut note = None;
        let found = loop {
            let facts = self.look()?;
            let found = seen(self, &facts);
            if found.is_some() || left.is_zero() {
                break found;
            }
            let before = self.pc.now();
            self.pc.sleep(LOOK.min(left));
            let passed = self.pc.now().saturating_sub(before);
            if is_locked(&facts) {
                locked_for += passed;
            } else {
                locked_for = Duration::ZERO;
                left = left.saturating_sub(passed);
            }
            // Windows' own question may be gone in a moment.
            let says_so = locked_for >= Duration::from_secs(1);
            if says_so && note.is_none() {
                note = Some(self.swap_note(Some(say("Your PC is locked or asks you something"))));
            } else if !says_so {
                if let Some(note) = note.take() {
                    self.swap_note(note);
                }
            }
        };
        if let Some(note) = note {
            self.swap_note(note);
        }
        Ok(found)
    }

    fn pause(&mut self, time: Duration) -> Go<()> {
        self.look_for(time, |_, _| None::<()>)?;
        Ok(())
    }

    /// Looks until `done` says so, for `time` at most.
    fn wait(&mut self, time: Duration, mut done: impl FnMut(&Facts) -> bool) -> Go<bool> {
        let found = self.look_for(time, |_, facts| done(facts).then_some(()))?;
        Ok(found.is_some())
    }

    /// [`Run::wait`] for what goes back, which Stop doesn't end.
    fn settles(&mut self, done: impl Fn(&Facts) -> bool) -> bool {
        let end = self.pc.now() + SOON;
        loop {
            if done(&self.pc.look()) {
                return true;
            }
            if self.pc.now() >= end {
                return false;
            }
            self.pc.sleep(LOOK);
        }
    }

    fn hear(&mut self) -> Go<Answer> {
        #[cfg(test)]
        self.link.unheard.fetch_sub(1, Ordering::SeqCst);
        // Dropping the session drops the other end.
        self.answers.recv().map_err(|_| Stopped)
    }

    fn answer(&mut self) -> Go<Answer> {
        let answer = self.hear()?;
        self.check_stop()?;
        Ok(answer)
    }

    /// Whether the person agrees to `ask`. No ends the repair.
    fn ask(&mut self, ask: Ask) -> Go<()> {
        self.show(|view| view.phase = Phase::Ask(ask));
        match self.answer()? {
            Answer::Yes => {
                self.show(|view| view.phase = Phase::Checking);
                Ok(())
            }
            _ => Err(Stopped),
        }
    }

    // ── Changing ────────────────────────────────────────────────────────────

    /// What was so until now proves nothing any more. `starts`: nor does
    /// anything before the stream's next start.
    fn only_from_now(&mut self, starts: bool) {
        let facts = self.pc.look();
        let motion = facts.ipad.and_then(|ipad| ipad.motion);
        let start = facts.starts + u64::from(starts);
        self.since = Since {
            start: self.since.start.max(start),
            reports: motion.map_or(self.since.reports, |motion| motion.reports),
            first: None,
            cable_looks: facts.cable_looks + 1,
        };
    }

    fn act(&mut self, act: Act) {
        let starts = matches!(act, Act::RestartStream | Act::StartSecondScreen);
        // Before it can begin.
        self.only_from_now(starts);
        self.pc.act(act);
    }

    /// Tries `now` in place of `before`.
    fn try_out(&mut self, before: Setting, now: Setting, text: Text) -> Result<(), Refused> {
        self.changing();
        let starts = now == Setting::Streaming(true);
        if starts {
            self.only_from_now(true);
        }
        self.pc.set(&now)?;
        if !starts {
            self.only_from_now(false);
        }
        self.trying.push(Change {
            before,
            now,
            text,
            saved: false,
        });
        Ok(())
    }

    fn restart_stream(&mut self) {
        self.changing();
        self.act(Act::RestartStream);
    }

    /// What was tried since the first `from` changes goes back.
    fn take_back(&mut self, from: usize) {
        let changes = self.trying.split_off(from.min(self.trying.len()));
        self.put_back(changes, false);
    }

    /// Without what the person has set differently since.
    fn ours(&mut self, mut changes: Vec<Change>) -> Vec<Change> {
        // What fails here by a bug must not keep a setting from going back.
        if let Ok(facts) = catch_unwind(AssertUnwindSafe(|| self.pc.look())) {
            changes.retain(|change| !change.theirs(&facts));
        }
        changes
    }

    /// Every one as before, the last first, and read again afterwards. One
    /// that Windows or the person refuses stays, with its Undo. `undo`: this
    /// is all of them, also what couldn't go back before.
    fn put_back(&mut self, changes: Vec<Change>, undo: bool) {
        if changes.is_empty() {
            return;
        }
        let changes = self.ours(changes);
        let (mut back, mut stay) = (Vec::new(), Vec::new());
        let (mut declined, mut stuck) = (false, false);
        for change in changes.into_iter().rev() {
            info!(before = ?change.before, now = ?change.now, "Fix it puts a setting back");
            let set = if declined {
                Err(Refused::Declined)
            } else {
                self.pc.set(&change.before)
            };
            match set {
                Ok(()) => back.push(change),
                Err(refused) => {
                    declined |= refused == Refused::Declined;
                    stuck |= refused == Refused::Failed;
                    stay.push(change);
                }
            }
        }
        let any = |of: fn(&Setting) -> bool| back.iter().any(|change| of(&change.before));
        // A second screen that failed to start has no size to change.
        let sized = any(|setting| matches!(setting, Setting::Size(_))) && !failed(&self.pc.look());
        let starts = sized || any(|setting| matches!(setting, Setting::Encoder(_)));
        if starts {
            self.act(Act::RestartStream);
        } else {
            self.only_from_now(false);
        }
        for change in back {
            if !self.is_so(&change.before) {
                stuck = true;
                stay.push(change);
            } else if change.saved {
                self.pc.save(&change.before);
            }
        }
        if stuck {
            tracing::warn!("Fix it couldn't put everything back");
        }
        stay.reverse();
        self.kept.extend(stay);
        self.show(|view| view.stuck = stuck || (view.stuck && !undo));
        self.show_kept();
    }

    /// Whether `setting` is how it is now.
    fn is_so(&mut self, setting: &Setting) -> bool {
        match setting {
            Setting::Streaming(on) => {
                let wanted = if *on { Stream::On } else { Stream::Off };
                self.settles(|facts| facts.stream == wanted)
            }
            Setting::Firewall { open, .. } => {
                self.pc.act(Act::ReadFirewall);
                self.settles(|facts| facts.firewall != Firewall::Unknown)
                    && (self.pc.look().firewall == Firewall::Open) == *open
            }
            // The size of an iPad that has left can't be looked at. What
            // set it made sure.
            setting => is_set(setting, &self.pc.look()) != Some(false),
        }
    }

    /// The repair ends. A change of the firewall can't go back without
    /// asking Windows again, so it stays until the person says so.
    fn put_everything_back(&mut self) {
        let (firewall, others) = std::mem::take(&mut self.trying)
            .into_iter()
            .partition(Change::firewall);
        if !Vec::is_empty(&firewall) {
            self.kept.extend(firewall);
            self.show_kept();
        }
        self.put_back(others, false);
    }

    /// What was tried stays, as if the person had chosen it.
    fn keep(&mut self) {
        if self.trying.is_empty() {
            return;
        }
        let trying = std::mem::take(&mut self.trying);
        for mut change in self.ours(trying) {
            let saved = match (&change.before, &change.now) {
                (Setting::Bitrate(before), Setting::Bitrate(now)) => {
                    Setting::Bitrate((*now).max(LOWEST_SAVED_BPS.min(*before)))
                }
                (_, now) => now.clone(),
            };
            if saved != change.before {
                self.pc.save(&saved);
                change.saved = true;
            }
            self.kept.push(change);
        }
        self.show_kept();
    }

    // ── The run ─────────────────────────────────────────────────────────────

    fn go(&mut self, mut steps: Vec<Step>) -> Go<()> {
        let mut at = 0;
        while at < steps.len() {
            self.check_stop()?;
            self.begin_line(&steps, at);
            let readable = self.pc.now() + READABLE;
            let tried = self.trying.len();
            let dark = self.dark;
            let found = self.step(steps[at])?;
            at += 1;
            while !matches!(found, Found::Skip) && self.pc.now() < readable {
                self.look()?;
                self.pc.sleep(LOOK);
            }
            match found {
                Found::Fine(result) => self.end_line(Mark::Good, result, None),
                Found::Started(note) => {
                    self.started = true;
                    self.end_line(Mark::Good, say("Now on"), Some(note));
                }
                Found::Weak(result) => {
                    self.weak = true;
                    self.end_line(Mark::Bad, result, None);
                    self.told(&weak());
                    self.ask(Ask::Connection(weak()))?;
                }
                Found::Unknown => self.end_line(Mark::Open, say("Not checked"), None),
                Found::Skip => {
                    self.take_back(tried);
                    self.drop_line();
                }
                Found::NoHelp(result) => {
                    self.take_back(tried);
                    self.end_line(Mark::Bad, result, None);
                }
                Found::You(advice) => {
                    self.take_back(tried);
                    self.end_line(Mark::Bad, say("Needs you"), None);
                    return self.needs_you(advice);
                }
                Found::Connected { usb } => {
                    self.end_line(Mark::Good, say("Yes"), None);
                    self.keep();
                    let how = if usb {
                        "It uses the cable."
                    } else {
                        "It uses your Wi-Fi."
                    };
                    self.done(say("Your iPad is connected"), say(how))?;
                    return self.failed(false);
                }
                Found::Fixed(fixed) => {
                    self.end_line(Mark::Good, fixed.result, fixed.note);
                    if fixed.sure {
                        self.keep();
                    }
                    self.done(fixed.title, fixed.body)?;
                    let second = matches!(steps[at - 1], Step::StartAgain | Step::SmallerSize);
                    if second && self.look()?.second.proven.is_some() {
                        // It is on. Another start or size wouldn't help.
                        self.keep();
                        steps.truncate(at);
                        let sees = self.what_they_see()?;
                        if let Some(advice) = on_the_home_page(sees) {
                            return self.needs_you(advice);
                        }
                        steps.extend(self.picture_steps(sees));
                    } else {
                        self.end_line(Mark::Bad, say("Didn't help"), None);
                        self.still_wrong();
                    }
                }
            }
            if self.dark && !dark {
                other_format_first(&mut steps, at);
            }
        }
        self.nothing_left()
    }

    /// Every step is done, and none of them was the end of it.
    fn nothing_left(&mut self) -> Go<()> {
        if self.weak {
            return self.needs_you(weak());
        }
        let lines = self.link.view.lock().lines.clone();
        let ended = |mark| {
            lines
                .iter()
                .filter(move |line| line.result.as_ref().is_some_and(|(is, _)| *is == mark))
        };
        if self.problem == Problem::Reach && ended(Mark::Bad).count() == 0 {
            if ended(Mark::Open).any(|line| line.step == Step::Firewall) {
                return self.needs_you(firewall_unclear());
            }
            if ended(Mark::Open).count() == 0 {
                if !self.started {
                    return self.failed(true);
                }
                self.keep();
                self.done(
                    say("Fixed. Your iPad can reach this PC"),
                    say("Tap this PC on your iPad to carry on."),
                )?;
            }
        }
        self.failed(false)
    }

    /// Shows how it is now. Returns when the person says that it's still not
    /// right.
    fn done(&mut self, title: Text, body: Text) -> Go<()> {
        if !self.trying.is_empty() {
            self.show_kept();
        }
        self.show(|view| {
            view.ahead.clear();
            view.phase = Phase::Done { title, body };
        });
        loop {
            let answer = self.hear()?;
            // It is right: whoever says so may leave with it.
            if answer == Answer::Yes {
                self.keep();
            }
            self.check_stop()?;
            match answer {
                Answer::Undo => self.undo()?,
                Answer::StillWrong => return Ok(()),
                Answer::Yes | Answer::No | Answer::Sees(_) => {}
            }
        }
    }

    /// The second screen is on, and still something isn't right.
    fn what_they_see(&mut self) -> Go<Sees> {
        self.show(|view| {
            view.ahead.clear();
            view.phase = Phase::Ask(Ask::Sees);
        });
        let Answer::Sees(sees) = self.answer()? else {
            return Err(Stopped);
        };
        self.show(|view| {
            view.phase = Phase::Checking;
            view.lines.push(Line {
                step: Step::Sees,
                title: title(Step::Sees, "", false),
                note: None,
                result: Some((Mark::Open, say(sees.label()))),
            });
        });
        Ok(sees)
    }

    /// From here on it is about the picture.
    fn picture_steps(&mut self, sees: Sees) -> Vec<Step> {
        self.problem = Problem::Picture;
        self.link.view.lock().problem = Problem::Picture;
        match sees {
            Sees::Nothing if self.pc.look().linux.is_some() => {
                vec![Step::OtherFormat, Step::OtherEncoder]
            }
            Sees::Nothing => vec![Step::OtherFormat, Step::OtherEncoder, Step::OtherCard],
            _ => {
                let mut steps = steps(Problem::Picture, &self.pc.look());
                steps.retain(|step| *step != Step::Running);
                steps
            }
        }
    }

    /// The person switched something that this was about. It stays, and what
    /// else was tried goes back.
    fn stands_back(&mut self, advice: Advice) -> Go<()> {
        let trying = std::mem::take(&mut self.trying);
        let (stay, back) = trying.into_iter().partition(Change::stays);
        self.trying = stay;
        self.put_back(back, false);
        self.show(|view| {
            if let Some(line) = view.lines.last_mut().filter(|line| line.result.is_none()) {
                line.note = None;
                line.result = Some((Mark::Open, say("Not checked")));
            }
        });
        self.needs_you(advice)
    }

    /// What only looked like the repair goes back.
    fn still_wrong(&mut self) {
        let mut changes = std::mem::take(&mut self.kept);
        changes.append(&mut self.trying);
        let (stay, back) = changes.into_iter().partition(Change::stays);
        self.kept = stay;
        self.put_back(back, true);
    }

    /// Undo was clicked. The firewall needs Windows' permission again.
    fn undo(&mut self) -> Go<()> {
        let phase = self.link.view.lock().phase.clone();
        if self.kept.iter().any(Change::firewall) {
            self.show(|view| view.phase = Phase::Ask(Ask::Permission));
            if self.answer()? != Answer::Yes {
                self.show(|view| view.phase = phase);
                return Ok(());
            }
            self.show(|view| {
                view.phase = Phase::Checking;
                view.finishing = true;
            });
        }
        let mut changes = std::mem::take(&mut self.kept);
        changes.append(&mut self.trying);
        self.put_back(changes, true);
        let undone = self.kept.is_empty();
        self.show(|view| {
            view.finishing = false;
            view.phase = if undone {
                Phase::Done {
                    title: say("Everything is back how it was"),
                    body: say("You can start this again any time."),
                }
            } else {
                phase
            };
        });
        Ok(())
    }

    /// It was stopped, and this can't go back by itself.
    fn say_what_stays(&mut self) -> Go<()> {
        self.link.stop.store(false, Ordering::SeqCst);
        while self.answers.try_recv().is_ok() {
            #[cfg(test)]
            self.link.unheard.fetch_sub(1, Ordering::SeqCst);
        }
        self.show(|view| {
            view.stays = true;
            // Nothing runs any more.
            if let Some(line) = view.lines.last_mut().filter(|line| line.result.is_none()) {
                line.note = None;
                line.result = Some((Mark::Open, say("Not checked")));
            }
        });
        self.done(
            say("You stopped, but one change stays"),
            say("Undo takes it back."),
        )?;
        self.failed(false)
    }

    fn told(&self, advice: &Advice) {
        let told = (advice.title.clone(), advice.body.clone());
        self.show(|view| view.told = Some(told));
    }

    /// The rest is for the person. What was started for it stays.
    fn needs_you(&mut self, advice: Advice) -> Go<()> {
        self.keep();
        self.told(&advice);
        self.show(|view| {
            view.ahead.clear();
            view.phase = Phase::You(advice);
        });
        loop {
            match self.answer()? {
                Answer::Undo => self.undo()?,
                Answer::StillWrong => return self.failed(false),
                Answer::Yes | Answer::No | Answer::Sees(_) => return Ok(()),
            }
        }
    }

    fn failed(&mut self, found_nothing: bool) -> Go<()> {
        self.keep();
        self.show(|view| {
            view.ahead.clear();
            view.phase = Phase::Failed { found_nothing };
        });
        while self.answer()? == Answer::Undo {
            self.undo()?;
            self.show(|view| view.phase = Phase::Failed { found_nothing });
        }
        Ok(())
    }

    fn step(&mut self, step: Step) -> Go<Found> {
        if self.problem == Problem::Reach {
            if let Some(ipad) = self.look()?.ipad {
                return Ok(Found::Connected { usb: ipad.usb });
            }
        }
        match step {
            Step::Running => self.running(),
            Step::Apps => Ok(apps(self.look()?.mismatch)),
            Step::Network => self.network(),
            Step::Firewall => self.firewall(),
            Step::Plugged => self.plugged(),
            Step::OnCable => self.on_cable(),
            Step::Driver => self.driver(),
            Step::StartAgain => self.start_again(),
            Step::SmallerSize => self.smaller_size(),
            Step::Sharing => self.sharing(),
            Step::Connection => self.connection(),
            Step::Restart => self.restart(),
            Step::LowerQuality => self.lower_quality(),
            Step::OtherFormat => self.other_format(),
            Step::OtherEncoder => self.other_encoder(),
            Step::OtherCard => self.other_card(),
            // It is an answer.
            Step::Sees => Ok(Found::Skip),
        }
    }

    // ── The iPad doesn't reach this PC ──────────────────────────────────────

    /// A stream that is off starts. For whoever can't reach this PC that is
    /// one reason of several.
    fn running(&mut self) -> Go<Found> {
        // A stream that starts or changes settles by itself.
        self.wait(SOON, |facts| facts.stream != Stream::Changing)?;
        let note = match self.look()?.stream {
            Stream::On => return Ok(Found::Fine(say("Yes"))),
            Stream::Changing => return Ok(Found::Unknown),
            Stream::Off => {
                let started = self.try_out(
                    Setting::Streaming(false),
                    Setting::Streaming(true),
                    say("Streaming is on"),
                );
                if started.is_err() {
                    return Ok(Found::NoHelp(say("Didn't start")));
                }
                say("It was turned off")
            }
            Stream::NoPort => {
                self.restart_stream();
                say("Another program was in the way")
            }
        };
        if self.wait(SOON, |facts| facts.stream == Stream::On)? {
            return Ok(Found::Started(note));
        }
        Ok(self
            .no_port()?
            .unwrap_or(Found::NoHelp(say("Didn't start"))))
    }

    /// Another program has the stream's port: only the person can quit it.
    fn no_port(&mut self) -> Go<Option<Found>> {
        let facts = self.look()?;
        let port = facts.port.filter(|_| facts.stream == Stream::NoPort);
        Ok(port.map(|(title, body)| {
            Found::You(Advice {
                title,
                body,
                button: Button::Again,
            })
        }))
    }

    fn network(&mut self) -> Go<Found> {
        let facts = self.look()?;
        Ok(if facts.stream != Stream::On {
            // Its address is the stream's.
            Found::Unknown
        } else if facts.online {
            Found::Fine(say("Yes"))
        } else {
            you(
                "This PC isn't on a network",
                "Connect it to Wi-Fi or Ethernet, or plug your iPad in with a cable.",
                Button::Network,
            )
        })
    }

    fn firewall(&mut self) -> Go<Found> {
        if let Some(desktop) = self.look()?.linux {
            if !desktop.advertising {
                // Re-register the service on the current set of interfaces.
                self.restart_stream();
                self.wait(SOON, |f| {
                    f.linux.is_some_and(|d| d.advertising) || f.ipad.is_some()
                })?;
            }
            let facts = self.look()?;
            if let Some(ipad) = facts.ipad {
                return Ok(Found::Connected { usb: ipad.usb });
            }
            return Ok(if facts.linux.is_some_and(|d| d.advertising) {
                you(
                    "This PC is announcing itself",
                    "Use the same Wi-Fi network, then try the QR code or address on the home page. If that also fails, Check connection shows the streaming port and a firewall rule for your iPad. Also check whether the router isolates devices.",
                    Button::ConnectionCheck,
                )
            } else {
                you(
                    "Your iPad may not find this PC automatically",
                    "Enter the address on the home page. For automatic discovery, check that the network allows multicast UDP on port 5353.",
                    Button::Home,
                )
            });
        }
        let (port, sure) = match self.read_firewall()? {
            Firewall::Unknown | Firewall::Unsure => return Ok(Found::Unknown),
            Firewall::Open => return Ok(Found::Fine(say("Lets your iPad in"))),
            Firewall::BlocksAll => {
                return Ok(you(
                    "Windows blocks every connection to this PC",
                    "Turn that off under Firewall & network protection, or use a cable.",
                    Button::Security,
                ))
            }
            Firewall::BlocksApp(port) => (port, true),
            Firewall::NoRule(port) => (port, false),
        };
        self.note(say(if sure {
            "It is blocking your iPad"
        } else {
            "It may be blocking your iPad"
        }));
        if !std::mem::take(&mut self.agreed) {
            self.ask(Ask::Permission)?;
        }
        self.show(|view| view.finishing = true);
        let blocked = Setting::Firewall { port, open: false };
        let open = Setting::Firewall { port, open: true };
        let changed = self.try_out(
            blocked,
            open,
            say("Windows Firewall now allows EternalMonitor"),
        );
        self.show(|view| view.finishing = false);
        let now = match changed {
            Err(Refused::Declined) => return Err(Stopped),
            // It took itself back.
            Err(Refused::Failed) => Firewall::BlocksApp(port),
            Ok(()) => self.read_firewall()?,
        };
        if now == Firewall::Open {
            let (note, title) = if sure {
                (
                    "It was blocking your iPad",
                    "Fixed. Your iPad can reach this PC",
                )
            } else {
                (
                    "It may have been blocking your iPad",
                    "Windows Firewall lets your iPad in now",
                )
            };
            return Ok(Found::Fixed(Fixed {
                note: Some(say(note)),
                ..fixed(
                    say("Now allowed"),
                    say(title),
                    say("Tap this PC on your iPad to carry on."),
                )
            }));
        }
        // What Windows did take stays, whatever is read now.
        self.keep();
        if matches!(now, Firewall::Unknown | Firewall::Unsure) {
            return Ok(Found::You(firewall_unclear()));
        }
        Ok(you(
            "Windows Firewall didn't take the change",
            "Run the EternalMonitor installer again. It sets up the firewall.",
            Button::Installer,
        ))
    }

    fn read_firewall(&mut self) -> Go<Firewall> {
        self.pc.act(Act::ReadFirewall);
        self.wait(SOON, |facts| facts.firewall != Firewall::Unknown)?;
        Ok(self.look()?.firewall)
    }

    // ── The cable ───────────────────────────────────────────────────────────

    fn plugged(&mut self) -> Go<Found> {
        // A stream that has just started looks at the cables afresh.
        let from = self.since.cable_looks;
        self.wait(SOON, |facts| facts.cable_looks >= from)?;
        let facts = self.look()?;
        if facts.cabled > 0 || facts.ipad.is_some_and(|ipad| ipad.usb) {
            return Ok(Found::Fine(say("Yes")));
        }
        if let Some(desktop) = facts.linux {
            return Ok(if desktop.usb {
                you(
                    "Linux doesn't see an iPad on a cable",
                    "Connect the device with a data cable, unlock it and tap Trust if asked.",
                    Button::Again,
                )
            } else {
                you("The USB service isn't available",
                    "Install and start usbmuxd, then reconnect your iPad. Wi-Fi works without this service.", Button::Again)
            });
        }
        Ok(you(
            "Windows doesn't see an iPad on a cable",
            "Plug it in and unlock it. If it is plugged in, try another cable: some only charge.",
            Button::Again,
        ))
    }

    fn on_cable(&mut self) -> Go<Found> {
        if self.look()?.reachable == 0 {
            self.changing();
            self.act(Act::TryCable);
            self.wait(COMES_BACK, |facts| {
                facts.reachable > 0 || facts.cable.in_window() || facts.cable == Say::GettingReady
            })?;
            // Its window goes on from here, until the cable works or the
            // person chooses Wi-Fi.
            self.wait(INSTALLS, |facts| {
                facts.reachable > 0 || !facts.cable.in_window()
            })?;
        }
        let facts = self.look()?;
        if facts.reachable > 0 {
            return Ok(Found::Fixed(fixed(
                say("Found"),
                say("Your cable is ready"),
                say("If your iPad asks, tap Trust. Then open EternalMonitor on it."),
            )));
        }
        if facts.linux.is_some() {
            return Ok(you("Linux can't reach your iPad over USB",
                "Unlock the computer and the iPad. Check that usbmuxd sees the device, tap Trust and open EternalMonitor.", Button::Again));
        }
        if facts.cable == Say::GettingReady {
            return Ok(you(
                "Windows is still getting ready for your iPad",
                "This needs the internet. Wi-Fi works meanwhile.",
                Button::Again,
            ));
        }
        Ok(you(
            "Windows can't talk to your iPad yet",
            "Unlock your iPad and tap Trust if it asks. Then unplug the cable and plug it in again.",
            Button::Again,
        ))
    }

    // ── The second screen ───────────────────────────────────────────────────

    /// Whether it is there, and what only the person or Setup can repair.
    fn driver(&mut self) -> Go<Found> {
        let facts = self.look()?;
        if facts.second.unsupported {
            return Ok(you(
                "This PC can't add a second screen",
                "It needs Windows 11 or a newer Windows 10. Mirror works as usual.",
                Button::Mirror,
            ));
        }
        if facts.mode != Mode::Second {
            return Ok(Found::You(not_chosen()));
        }
        if facts.ipad.is_none() {
            return Ok(you(
                "Your iPad isn't connected",
                "Connect your iPad first. The second screen starts with it.",
                Button::Again,
            ));
        }
        if let Some(desktop) = facts.linux {
            if desktop.wayland && facts.second.status == VddStatus::Attaching {
                return Ok(you("Approve the new screen",
                    "Choose Virtual Monitor or New Virtual Output in the desktop sharing dialog, then allow remote control if requested.", Button::Again));
            }
            return Ok(if desktop.sharing_failed {
                Found::NoHelp(say("The desktop couldn't create the second screen"))
            } else if facts.second.proven.is_some() {
                Found::Fine(say("It is on"))
            } else {
                Found::Unknown
            });
        }
        let second = facts.second;
        if lost_panel(&second) {
            return Ok(no_second_screen());
        }
        let reinstall = |title| {
            you(
                title,
                "Download the EternalMonitor installer and run it again. It puts the driver back.",
                Button::Installer,
            )
        };
        let restart = || {
            you(
                "The second screen's driver stopped answering",
                "Save your work and restart the PC. Then connect your iPad again.",
                Button::Again,
            )
        };
        if second.tasks == VddTaskHealth::NotResponding {
            return Ok(restart());
        }
        let missing = second.tasks == VddTaskHealth::TasksMissing
            || second.problem == Some(VddProblem::NotInstalled);
        let blocked = second.problem == Some(VddProblem::SignatureBlocked);
        let device = self.pc.driver();
        Ok(match device {
            _ if missing => reinstall("The second screen isn't installed"),
            Some(
                DeviceState::Missing | DeviceState::NoDriver | DeviceState::Problem(1 | 18 | 28),
            ) => reinstall("The second screen isn't installed"),
            _ if blocked => reinstall("Windows blocks the second screen's driver"),
            Some(DeviceState::Problem(52)) => {
                reinstall("Windows blocks the second screen's driver")
            }
            // 14: Windows says that it needs a restart. 22: turned off, as
            // always while no second screen is on.
            Some(DeviceState::Problem(14)) => restart(),
            Some(DeviceState::Problem(code)) if code != 22 => {
                reinstall("The second screen's driver has a problem")
            }
            None if second.proven.is_none() => Found::Unknown,
            _ => Found::Fine(say("Installed")),
        })
    }

    fn start_again(&mut self) -> Go<Found> {
        let starting = |facts: &Facts| {
            matches!(
                facts.second.status,
                VddStatus::Attaching | VddStatus::Active
            ) && facts.second.proven.is_none()
        };
        self.wait(SECOND_SCREEN, |facts| !starting(facts))?;
        let second = self.look()?.second;
        if lost_panel(&second) {
            return Ok(no_second_screen());
        }
        if second.proven.is_some() {
            if self.on_the_ipad()? == Seen::Dark {
                return Ok(Found::NoHelp(say("No picture on your iPad")));
            }
            return Ok(Found::Fixed(fixed(
                say("It is on"),
                say("Your second screen is on"),
                say("Move the pointer past the edge of this screen to get to it."),
            )));
        }
        if self.look()?.linux.is_none() && second.problem == Some(VddProblem::NotExtended) {
            self.note(say("Press Windows key + P now and choose Extend."));
        }
        let seen = self.second_screen_starts()?;
        self.didnt_start = seen == Seen::No;
        Ok(screen_seen(
            seen,
            fixed(
                say("Works"),
                say("Fixed. Your second screen is back"),
                say("Move windows across the edge of this screen."),
            ),
        ))
    }

    /// For a second screen that didn't start. One that did needs no other
    /// size.
    fn smaller_size(&mut self) -> Go<Found> {
        let second = self.look()?.second;
        let (Some(before), Some(&size), true) =
            (second.size, second.smaller.first(), self.didnt_start)
        else {
            return Ok(Found::Skip);
        };
        let shown = format!("{} × {}", size.0, size.1);
        let text = say("Second screen size is now {size}").with("size", shown.clone());
        if self
            .try_out(Setting::Size(before), Setting::Size(size), text)
            .is_err()
        {
            return Ok(Found::Skip);
        }
        let seen = self.second_screen_starts()?;
        Ok(screen_seen(
            seen,
            Fixed {
                note: Some(say("The larger one didn't start")),
                ..fixed(
                    say("{size}").with("size", shown),
                    say("Fixed. Your second screen is back"),
                    say("Text is a little larger, so there is less room than before."),
                )
            },
        ))
    }

    /// Starts it, and waits until the iPad shows it.
    fn second_screen_starts(&mut self) -> Go<Seen> {
        self.changing();
        self.act(Act::StartSecondScreen);
        // The last failure still stands until the restart is on its way.
        if !self.wait(SOON, |facts| !failed(facts))? {
            return Ok(Seen::No);
        }
        self.second_screen_comes()
    }

    fn second_screen_comes(&mut self) -> Go<Seen> {
        self.wait(SECOND_SCREEN, |facts| {
            facts.second.proven.is_some() || failed(facts)
        })?;
        let facts = self.look()?;
        if lost_panel(&facts.second) {
            Ok(Seen::LostPanel)
        } else if facts.second.proven.is_some() {
            self.on_the_ipad()
        } else if facts.ipad.is_none() {
            Ok(Seen::Gone)
        } else {
            Ok(Seen::No)
        }
    }

    /// The PC has a picture of the second screen: whether the iPad shows it.
    /// Its reports may still be about what came before.
    fn on_the_ipad(&mut self) -> Go<Seen> {
        let mut stops = Stops::default();
        let mut first = None;
        let seen = self.look_for(ARRIVES, |run, facts| {
            let motion = facts.ipad.as_ref().and_then(|ipad| ipad.motion);
            let motion = motion.filter(|motion| {
                let about_it = facts.second.proven.is_some() && motion.start >= facts.second.proven;
                about_it && motion.reports >= *first.get_or_insert(motion.reports) + LATE
            });
            stops.note(run.pc.now(), motion);
            if motion.is_some_and(|motion| motion.decoding) {
                return Some(Seen::Yes);
            }
            stops.dark().then_some(Seen::Dark)
        })?;
        if seen == Some(Seen::Dark) {
            self.is_dark();
        }
        let facts = self.look()?;
        Ok(match seen {
            Some(seen) => seen,
            None if facts.ipad.is_none() => Seen::Gone,
            None if facts.second.proven.is_none() => Seen::No,
            None => Seen::Unsure,
        })
    }

    // ── The picture ─────────────────────────────────────────────────────────

    /// How good the connection is, and whether the picture stops or is black
    /// before anything is changed.
    fn connection(&mut self) -> Go<Found> {
        // The counts go up while a stream lasts: the change says how it is now.
        let link = |facts: Facts| facts.ipad.and_then(|ipad| ipad.link);
        let end = self.pc.now() + LISTEN;
        let before = link(self.look()?);
        if self.watch(LISTEN)? == Seen::Gone {
            return Ok(Found::You(not_connected()));
        }
        self.pause(end.saturating_sub(self.pc.now()))?;
        let (Some(before), Some(now)) = (before, link(self.look()?)) else {
            return Ok(Found::Unknown);
        };
        let received = now.0.saturating_sub(before.0);
        let repaired = now.1.saturating_sub(before.1);
        let (lost, rtt) = (now.2.saturating_sub(before.2), now.3);
        Ok(
            match crate::gui::connection_quality(received, repaired, lost, rtt) {
                "Excellent" | "Good" => Found::Fine(say("Strong")),
                "Measuring" => Found::Unknown,
                _ => Found::Weak(say("Weak")),
            },
        )
    }

    fn restart(&mut self) -> Go<Found> {
        self.restart_stream();
        self.proves(say("It started over, nothing else changed."))
    }

    fn lower_quality(&mut self) -> Go<Found> {
        let facts = self.look()?;
        // On a weak connection the stream is far below its limit.
        let used = facts.used_bps.min(facts.bitrate_bps);
        let lower = (used / 2).max(LOWEST_BPS);
        if lower >= used {
            return Ok(Found::Skip);
        }
        let text = || say("The picture quality is lower now");
        // Twice the pictures in half the data would be the worse repair.
        if facts.target_fps > DEFAULT_TARGET_FPS
            && self
                .try_out(
                    Setting::Fps(facts.target_fps),
                    Setting::Fps(DEFAULT_TARGET_FPS),
                    text(),
                )
                .is_err()
        {
            return Ok(Found::Skip);
        }
        if self
            .try_out(
                Setting::Bitrate(facts.bitrate_bps),
                Setting::Bitrate(lower),
                text(),
            )
            .is_err()
        {
            return Ok(Found::Skip);
        }
        self.proves(say("It is a little less sharp than before."))
    }

    fn other_format(&mut self) -> Go<Found> {
        let facts = self.look()?;
        let hevc = crate::encoder::is_hevc_encoder(&facts.encoder);
        let decodes = facts.ipad.is_some_and(|ipad| ipad.decodes_hevc);
        if facts.encoder.is_empty() || hevc != facts.prefers_hevc || !(hevc || decodes) {
            return Ok(Found::Skip);
        }
        if self
            .try_out(
                Setting::Hevc(hevc),
                Setting::Hevc(!hevc),
                say("EternalMonitor uses another video format now"),
            )
            .is_err()
        {
            return Ok(Found::Skip);
        }
        let other = |encoder: &str| crate::encoder::is_hevc_encoder(encoder) != hevc;
        self.proves_with(other, say("It looks the same as before."))
    }

    /// The processor in place of the graphics card, or the automatic choice
    /// in place of the processor the person chose.
    fn other_encoder(&mut self) -> Go<Found> {
        let facts = self.look()?;
        let software = on_the_processor(&facts.encoder);
        let to = match (&facts.encoder_choice, software) {
            _ if facts.encoder.is_empty() => return Ok(Found::Skip),
            (None, true) => return Ok(Found::Skip),
            (Some(_), true) => None,
            (_, false) => Some(SOFTWARE.to_string()),
        };
        let (text, body) = match &to {
            Some(_) => (
                say("Your processor makes the video now"),
                say("Your PC works a little harder for it now."),
            ),
            None => (
                say("Your graphics card makes the video now"),
                say("It looks the same as before."),
            ),
        };
        if self
            .try_out(
                Setting::Encoder(facts.encoder_choice),
                Setting::Encoder(to),
                text,
            )
            .is_err()
        {
            return Ok(Found::Skip);
        }
        self.restart_stream();
        self.proves_with(|encoder| on_the_processor(encoder) != software, body)
    }

    /// [`Run::proves`], once `other` says that the encoder in use is the one
    /// that was asked for. A PC without it goes on with what it has.
    fn proves_with(&mut self, other: impl Fn(&str) -> bool, body: Text) -> Go<Found> {
        let uses_it = |facts: &Facts| !facts.encoder.is_empty() && other(&facts.encoder);
        let changed = self.wait(COMES_BACK, uses_it)?;
        if self.look()?.ipad.is_none() {
            return Ok(Found::You(not_connected()));
        }
        if changed {
            self.only_from_now(false);
            let found = self.proves(body)?;
            if !matches!(found, Found::Fixed(_)) || uses_it(&self.look()?) {
                return Ok(found);
            }
        }
        Ok(Found::NoHelp(say("Not possible on this PC")))
    }

    /// Whether the picture is right for a while, as what a step changed left
    /// it.
    fn proves(&mut self, body: Text) -> Go<Found> {
        self.note(say("Watching the picture for 30 seconds"));
        let (froze, dark) = (self.froze(), self.dark);
        Ok(match self.smooth()? {
            Seen::Yes if dark => Found::Fixed(fixed(
                say("Smooth for 30 seconds"),
                say("Fixed. Your iPad shows the picture again"),
                body,
            )),
            Seen::Yes if froze => Found::Fixed(fixed(
                say("Smooth for 30 seconds"),
                say("Fixed. The picture is smooth again"),
                body,
            )),
            Seen::Yes | Seen::Unsure => {
                Found::Fixed(ask_the_person(say("No stops for 30 seconds")))
            }
            Seen::Dark => Found::NoHelp(say("No picture on your iPad")),
            Seen::Gone => Found::You(not_connected()),
            Seen::No | Seen::LostPanel => Found::NoHelp(say("Froze again")),
        })
    }

    fn smooth(&mut self) -> Go<Seen> {
        self.pause(SETTLES)?;
        let there = |facts: &Facts| {
            let motion = facts.ipad.as_ref().and_then(|ipad| ipad.motion);
            facts.block.is_none() && motion.is_some_and(|motion| motion.arrived > 0)
        };
        if !self.wait(COMES_BACK, there)? {
            return Ok(if self.look()?.ipad.is_none() {
                Seen::Gone
            } else {
                self.show(|view| view.froze = true);
                Seen::No
            });
        }
        self.watch(SMOOTH)
    }

    /// Watches the iPad's picture for `time`, or until it stops.
    fn watch(&mut self, time: Duration) -> Go<Seen> {
        let mut stops = Stops::default();
        let (mut away, mut moved) = (false, false);
        let seen = self.look_for(time, |run, facts| {
            if is_locked(facts) {
                stops = Stops::default();
                return None;
            }
            let now = run.pc.now();
            let motion = facts.ipad.as_ref().and_then(|ipad| ipad.motion);
            away |= motion.is_none();
            stops.note(now, motion);
            moved |= stops.moved();
            if stops.dark() {
                return Some(Seen::Dark);
            }
            (stops.last_minute(now) > 0 || facts.block.is_some()).then_some(Seen::No)
        })?;
        match seen {
            Some(Seen::Dark) => self.is_dark(),
            Some(_) => self.show(|view| view.froze = true),
            None => {}
        }
        Ok(match seen {
            Some(seen) => seen,
            None if self.look()?.ipad.is_none() => Seen::Gone,
            None if moved && !away => Seen::Yes,
            None => Seen::Unsure,
        })
    }

    fn is_dark(&mut self) {
        self.dark = true;
        self.show(|view| view.froze = true);
    }

    // ── The other graphics card ─────────────────────────────────────────────

    /// The window restarts the app on it, which ends this run; the next
    /// start goes on in [`resume`].
    fn other_card(&mut self) -> Go<Found> {
        let Some(card) = self.pc.other_card() else {
            if self.look()?.block == Some(CaptureBlock::UnsupportedOnThisGpu) {
                return Ok(you(
                    "Windows won't share the screen from this graphics card",
                    "In Windows' settings, open System, Display, Graphics. Choose EternalMonitor there and pick the other graphics card.",
                    Button::Again,
                ));
            }
            return Ok(Found::Skip);
        };
        self.note(say("This PC has two"));
        let blocked = self.look()?.block.is_some();
        self.show(|view| {
            view.froze |= blocked;
            view.phase = Phase::Ask(Ask::Card(card));
        });
        match self.answer()? {
            // The window restarts the app. If that fails, it says No.
            Answer::Yes => match self.answer()? {
                Answer::No => Ok(Found::NoHelp(say("Windows didn't change it"))),
                _ => Err(Stopped),
            },
            _ => {
                self.show(|view| view.phase = Phase::Checking);
                Ok(Found::NoHelp(say("Not tried")))
            }
        }
    }

    fn on_the_other_card(&mut self) -> Go<Seen> {
        if !self.wait(COMES_BACK, |facts| facts.ipad.is_some())? {
            return Ok(Seen::Gone);
        }
        if self.problem != Problem::SecondScreen {
            return self.smooth();
        }
        let facts = self.look()?;
        if failed(&facts) && !lost_panel(&facts.second) {
            // It may be the failure on the card from before.
            self.second_screen_starts()
        } else {
            self.second_screen_comes()
        }
    }

    /// The window puts it back, which restarts the app.
    fn card_back(&mut self, mark: Mark, result: Text) -> Go<()> {
        self.end_line(mark, result, None);
        self.show(|view| view.phase = Phase::PutCardBack);
        Ok(())
    }

    /// Whether Windows lets the app see the screen, and what the person does
    /// when it doesn't.
    fn sharing(&mut self) -> Go<Found> {
        let facts = self.look()?;
        if facts.ipad.is_none() {
            return Ok(Found::You(not_connected()));
        }
        if let Some(desktop) = facts.linux {
            if desktop.sharing {
                return Ok(Found::Fine(say("Yes")));
            }
            if desktop.wayland && !desktop.sharing_failed {
                return Ok(you(
                    "Approve screen sharing",
                    "Choose the screen in the desktop sharing dialog and approve the request.",
                    Button::Again,
                ));
            }
            return Ok(Found::NoHelp(say("The desktop isn't sharing a picture")));
        }
        Ok(facts.block.map_or(Found::Fine(say("Yes")), blocked))
    }
}

/// The PC is locked, or Windows asks something. Nothing is shown meanwhile.
fn is_locked(facts: &Facts) -> bool {
    facts.block == Some(CaptureBlock::SecureDesktop)
}

fn lost_panel(second: &Second) -> bool {
    matches!(second.failure, Some("panel_lost" | "panel_lost_before"))
}

fn no_second_screen() -> Found {
    you(
        "A second screen turns this PC's own screen off",
        "Restart the PC if its screen is still dark. Until this is solved, use Mirror.",
        Button::Mirror,
    )
}

/// How a start of the second screen ended. It works when the iPad shows it.
fn screen_seen(seen: Seen, works: Fixed) -> Found {
    match seen {
        Seen::Yes => Found::Fixed(works),
        Seen::Unsure => Found::Fixed(Fixed {
            note: works.note,
            ..ask_the_person(say("It is on"))
        }),
        Seen::Dark => Found::NoHelp(say("No picture on your iPad")),
        Seen::Gone => Found::You(not_connected()),
        // It would only turn the PC's screen off again.
        Seen::LostPanel => no_second_screen(),
        Seen::No => Found::NoHelp(say("No picture")),
    }
}

impl Sees {
    /// As the person picks it, and as the list says it afterwards.
    pub fn label(self) -> &'static str {
        match self {
            Self::Nothing => "Nothing, it stays black",
            Self::Size => "Everything is too small or too large",
            Self::Side => "It's on the wrong side",
            Self::Frozen => "The picture is frozen",
        }
    }
}

/// What the person sets themselves, and where.
fn on_the_home_page(sees: Sees) -> Option<Advice> {
    let (title, body) = match sees {
        Sees::Size => (
            "Pick another text size",
            "It is on the home page, under the picture of your desk.",
        ),
        Sees::Side => (
            "Put your iPad on the other side",
            "Drag it there in the picture of your desk on the home page.",
        ),
        Sees::Nothing | Sees::Frozen => return None,
    };
    Some(Advice {
        title: say(title),
        body: say(body),
        button: Button::Home,
    })
}

fn not_chosen() -> Advice {
    Advice {
        title: say("Second screen isn't chosen"),
        body: say("This PC shows your iPad something else now."),
        button: Button::SecondScreen,
    }
}

fn something_else() -> Advice {
    Advice {
        title: say("You changed something yourself"),
        body: say("It stays as you want it. Check again if something is still wrong."),
        button: Button::Again,
    }
}

fn not_connected() -> Advice {
    Advice {
        title: say("Your iPad isn't connected"),
        body: say("Connect your iPad first, then try again."),
        button: Button::Again,
    }
}

fn weak() -> Advice {
    Advice {
        title: say("The connection to your iPad is weak"),
        body: say("Move closer to your Wi-Fi router, or plug the iPad in with a cable."),
        button: Button::Again,
    }
}

fn firewall_unclear() -> Advice {
    Advice {
        title: say("We couldn't check Windows Firewall"),
        body: say("Look under Firewall & network protection whether EternalMonitor is allowed."),
        button: Button::Security,
    }
}

fn apps(mismatch: Option<OlderSide>) -> Found {
    match mismatch {
        None => Found::Fine(say("No problem seen")),
        Some(OlderSide::Pc) => you(
            "EternalMonitor on this PC is too old for your iPad",
            "Update it here, then connect again.",
            Button::Update,
        ),
        Some(OlderSide::Ipad) => you(
            "EternalMonitor on your iPad is too old for this PC",
            "Update it on the iPad, then connect again.",
            Button::Again,
        ),
    }
}

/// Windows keeps the screen from the app.
fn blocked(block: CaptureBlock) -> Found {
    let (title, body) = match block {
        CaptureBlock::SecureDesktop => (
            "Your PC is locked or asks you something",
            "Unlock it or answer the question. The picture comes back by itself.",
        ),
        CaptureBlock::DisplayChanging | CaptureBlock::UnsupportedOnThisGpu => (
            "Windows is changing the display",
            "Wait a moment. The picture comes back by itself.",
        ),
        CaptureBlock::NoDisplay => (
            "No display is on",
            "Open the laptop or turn a screen on. The picture comes back by itself.",
        ),
        CaptureBlock::TooManyCaptureApps => (
            "Other apps are recording this screen",
            "Close the screen recorder or the meeting. The picture comes back by itself.",
        ),
        CaptureBlock::SessionDisconnected => (
            "Someone uses this PC from afar",
            "Sign in at the PC itself. The picture comes back by itself.",
        ),
        CaptureBlock::DriverNotResponding => (
            "The graphics driver isn't responding",
            "Save your work and restart the PC.",
        ),
        // The home screen of a Mac says it, with the button that helps. A Mac
        // has no "Fix it".
        #[cfg(target_os = "macos")]
        CaptureBlock::ScreenRecordingDenied => (
            "Windows is changing the display",
            "Wait a moment. The picture comes back by itself.",
        ),
    };
    you(title, body, Button::Again)
}
