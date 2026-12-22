//! The checks and repairs, one after the other, on the repair's thread.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::Duration;

use tracing::info;

use super::stops::Stops;
use super::{
    say, Act, Advice, Answer, Ask, Button, Facts, Firewall, Kept, Line, Link, Mark, Mode, Pc,
    Phase, Problem, Refused, ResumeStage, Setting, Step, Stream, Text,
};
use crate::capture::recovery::CaptureBlock;
use crate::control::{VddStatus, DEFAULT_TARGET_FPS};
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
/// Apple Devices starts its service.
const APPLE_OPENS: Duration = Duration::from_secs(60);
/// Someone finds the button in the Microsoft Store and waits for the
/// download.
const INSTALLS: Duration = Duration::from_secs(30 * 60);
/// The picture stays without a stop for this long.
const SMOOTH: Duration = Duration::from_secs(30);
/// Enough reports to say how good the connection is.
const LISTEN: Duration = Duration::from_secs(3);
/// Half of the quality, but never less than this.
const LOWEST_BPS: u32 = 5_000_000;
const SOFTWARE: &str = "libx264";

/// The person stopped it, or the window is gone.
struct Stopped;
type Go<T> = Result<T, Stopped>;

/// What a step found.
enum Found {
    /// Nothing is wrong here.
    Fine(Text),
    /// Broken, and not the last word: another step deals with it.
    Weak(Text),
    /// It couldn't be told.
    Unknown,
    /// There is nothing to check or try here.
    Skip,
    Fixed(Fixed),
    /// It was tried and didn't help, and is back as it was.
    NoHelp(Text),
    You(Advice),
}

struct Fixed {
    result: Text,
    note: Option<Text>,
    title: Text,
    body: Text,
    /// What changed, for Undo.
    change: Option<Text>,
}

fn fixed(result: Text, title: Text, body: Text) -> Fixed {
    Fixed {
        result,
        note: None,
        title,
        body,
        change: None,
    }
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
    /// What is being tried now, and how each was before.
    trying: Vec<(Setting, Setting)>,
    /// What the last repair that helped changed, likewise.
    kept: Vec<(Setting, Setting)>,
}

/// A repair from its start.
pub(super) fn run(pc: Box<dyn Pc>, link: Arc<Link>, answers: mpsc::Receiver<Answer>, agreed: bool) {
    let problem = link.view.lock().problem;
    info!(?problem, "Fix it started");
    guarded(pc, link, answers, problem, agreed, |run| {
        let facts = run.pc.look();
        run.problem = which(problem, &facts);
        let steps = steps(run.problem, &facts);
        run.link.view.lock().problem = run.problem;
        run.go(&steps, 0)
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
        let helped = run.card_helped()?;
        if !helped {
            run.end_line(Mark::Bad, say("Didn't help"), None);
            run.show(|view| view.phase = Phase::PutCardBack);
            return Ok(());
        }
        run.end_line(Mark::Good, say("Works"), None);
        let title = match run.problem {
            Problem::SecondScreen => say("Fixed. Your second screen is back"),
            _ => say("Fixed. The picture is smooth again"),
        };
        let change = say("EternalMonitor now uses the {card}").with("card", card);
        run.show(|view| {
            view.kept = Some(Kept::Card(change));
            view.phase = Phase::Done {
                title,
                body: say("Your PC now uses its other graphics card for EternalMonitor."),
            };
        });
        match run.answer()? {
            Answer::StillWrong => {
                run.end_line(Mark::Bad, say("Didn't help"), None);
                run.show(|view| {
                    view.kept = None;
                    view.phase = Phase::PutCardBack;
                });
                Ok(())
            }
            _ => Ok(()),
        }
    });
}

/// Runs `work`. However it ends, also in a panic, nothing stays that was
/// only being tried.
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
    };
    let ended = catch_unwind(AssertUnwindSafe(|| work(&mut run)));
    // Even when what failed fails again here.
    let _ = catch_unwind(AssertUnwindSafe(|| run.take_back()));
    match ended {
        Ok(Ok(())) => info!("Fix it ended"),
        Ok(Err(Stopped)) => info!("Fix it stopped"),
        Err(_) => {
            tracing::error!("Fix it failed, and put back what it was trying");
            run.show(|view| {
                view.phase = Phase::Failed {
                    found_nothing: false,
                }
            });
        }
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
    let cable = !facts.apple_service && facts.cabled_ipads > 0;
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
    match problem {
        Problem::Reach | Problem::Unsure => vec![Running, Apps, Network, Firewall],
        Problem::Cable => vec![Running, Plugged, Store, AppleDevices, OnCable],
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
    }
}

fn title(step: Step) -> Text {
    say(match step {
        Step::Running => "EternalMonitor is running",
        Step::Apps => "The two apps fit together",
        Step::Network => "This PC is on a network",
        Step::Firewall => "Windows Firewall",
        Step::Plugged => "The cable is plugged in",
        Step::Store => "Apple Devices is installed",
        Step::AppleDevices => "Apple Devices is open",
        Step::OnCable => "Your iPad on the cable",
        Step::Driver => "Second screen driver",
        Step::StartAgain => "Starting it again",
        Step::SmallerSize => "Starting it at a smaller size",
        Step::Sharing => "Windows shares the screen",
        Step::Connection => "Connection to the iPad",
        Step::Restart => "Restarting the picture",
        Step::LowerQuality => "Lowering the quality",
        Step::OtherFormat => "Another video format",
        Step::OtherEncoder => "Another way to make the video",
        Step::OtherCard => "The other graphics card",
    })
}

impl Run {
    // ── What the window sees ────────────────────────────────────────────────

    fn show(&self, change: impl FnOnce(&mut super::View)) {
        change(&mut self.link.view.lock());
        (self.link.changed)();
    }

    fn begin_line(&self, step: Step) {
        self.show(|view| {
            view.phase = Phase::Checking;
            view.lines.push(Line {
                step,
                title: title(step),
                note: None,
                result: None,
            });
        });
    }

    fn note(&self, note: Text) {
        self.show(|view| {
            if let Some(line) = view.lines.last_mut() {
                line.note = Some(note);
            }
        });
    }

    fn end_line(&self, mark: Mark, result: Text, note: Option<Text>) {
        self.show(|view| {
            if let Some(line) = view.lines.last_mut() {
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

    // ── Waiting ─────────────────────────────────────────────────────────────

    fn check_stop(&self) -> Go<()> {
        if self.link.stop.load(Ordering::SeqCst) {
            Err(Stopped)
        } else {
            Ok(())
        }
    }

    fn pause(&mut self, time: Duration) -> Go<()> {
        let end = self.pc.now() + time;
        while self.pc.now() < end {
            self.check_stop()?;
            self.pc.sleep(LOOK.min(time));
        }
        self.check_stop()
    }

    /// Looks until `done` says so, for `time` at most.
    fn wait(&mut self, time: Duration, mut done: impl FnMut(&Facts) -> bool) -> Go<bool> {
        let end = self.pc.now() + time;
        loop {
            self.check_stop()?;
            if done(&self.pc.look()) {
                return Ok(true);
            }
            if self.pc.now() >= end {
                return Ok(false);
            }
            self.pc.sleep(LOOK);
        }
    }

    fn answer(&mut self) -> Go<Answer> {
        // Dropping the session drops the other end.
        let answer = self.answers.recv().map_err(|_| Stopped)?;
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

    /// Tries `to` in place of `before`.
    fn try_out(&mut self, before: Setting, to: Setting) -> Result<(), Refused> {
        self.pc.set(&to)?;
        self.trying.push((before, to));
        Ok(())
    }

    /// What was tried didn't help: everything as before, last change first.
    fn take_back(&mut self) {
        let trying = std::mem::take(&mut self.trying);
        for (before, tried) in trying.iter().rev() {
            info!(?before, ?tried, "Fix it puts a setting back");
            let _ = self.pc.set(before);
        }
        self.apply(&trying);
    }

    /// Restarts the stream when a setting that went back needs it.
    fn apply(&mut self, changes: &[(Setting, Setting)]) {
        let any = |of: fn(&Setting) -> bool| changes.iter().any(|(before, _)| of(before));
        // A second screen that failed to start has no size to change.
        let sized = any(|setting| matches!(setting, Setting::Size(_))) && !failed(&self.pc.look());
        if sized || any(|setting| matches!(setting, Setting::Encoder(_))) {
            self.pc.act(Act::RestartStream);
        }
    }

    /// What was tried helped, and stays.
    fn keep(&mut self) {
        self.kept = std::mem::take(&mut self.trying);
        for (_, now) in &self.kept {
            self.pc.save(now);
        }
    }

    /// Undo of what [`Run::keep`] kept. False when Windows refused.
    fn undo(&mut self) -> bool {
        for (before, _) in self.kept.iter().rev() {
            if self.pc.set(before).is_err() {
                return false;
            }
            self.pc.save(before);
        }
        let kept = std::mem::take(&mut self.kept);
        self.apply(&kept);
        true
    }

    // ── The run ─────────────────────────────────────────────────────────────

    fn go(&mut self, steps: &[Step], from: usize) -> Go<()> {
        let mut weak = false;
        for (at, &step) in steps.iter().enumerate().skip(from) {
            self.check_stop()?;
            self.show(|view| {
                view.ahead = steps[at + 1..].iter().map(|&step| title(step)).collect()
            });
            self.begin_line(step);
            let readable = self.pc.now() + READABLE;
            let found = self.step(step)?;
            let left = readable.saturating_sub(self.pc.now());
            if !left.is_zero() && !matches!(found, Found::Skip) {
                self.pause(left)?;
            }
            match found {
                Found::Fine(result) => self.end_line(Mark::Good, result, None),
                Found::Weak(result) => {
                    weak = true;
                    self.end_line(Mark::Bad, result, None);
                }
                Found::Unknown => self.end_line(Mark::Open, say("Not checked"), None),
                Found::Skip => self.drop_line(),
                Found::NoHelp(result) => {
                    self.take_back();
                    self.end_line(Mark::Bad, result, None);
                }
                Found::You(advice) => {
                    self.take_back();
                    self.end_line(Mark::Bad, say("Needs you"), None);
                    return self.needs_you(advice);
                }
                Found::Fixed(fixed) => {
                    self.keep();
                    let last = at + 1 == steps.len();
                    if self.done(fixed, last)? {
                        return Ok(());
                    }
                }
            }
        }
        if weak {
            return self.needs_you(Advice {
                title: say("The connection to your iPad is weak"),
                body: say("Move closer to your Wi-Fi router, or plug the iPad in with a cable."),
                button: Button::Again,
            });
        }
        let helpless = matches!(self.problem, Problem::Reach | Problem::Cable);
        self.failed(helpless)
    }

    /// Shows that it works. True when that is the end, false when the person
    /// says it doesn't and there is more to try.
    fn done(&mut self, fixed: Fixed, last: bool) -> Go<bool> {
        let Fixed {
            result,
            note,
            title,
            body,
            change,
        } = fixed;
        self.end_line(Mark::Good, result, note);
        let can_undo = !self.kept.is_empty();
        self.show(|view| {
            view.ahead.clear();
            view.kept = change.filter(|_| can_undo).map(Kept::Change);
            view.phase = Phase::Done { title, body };
        });
        loop {
            match self.answer()? {
                Answer::Undo => self.undo_kept()?,
                Answer::StillWrong => break,
                Answer::Yes | Answer::No => {}
            }
        }
        self.end_line(Mark::Bad, say("Didn't help"), None);
        // These did what they were for, though something else is wrong too:
        // they stay, with their Undo.
        let stays = self
            .kept
            .iter()
            .any(|(_, now)| matches!(now, Setting::Firewall { .. } | Setting::Streaming(_)));
        if !stays {
            self.undo();
            self.show(|view| view.kept = None);
        }
        if last {
            self.failed(false)?;
        }
        Ok(last)
    }

    /// Undo was clicked. The firewall needs Windows' permission again.
    fn undo_kept(&mut self) -> Go<()> {
        let firewall = self
            .kept
            .iter()
            .any(|(before, _)| matches!(before, Setting::Firewall { .. }));
        let (phase, kept) = {
            let view = self.link.view.lock();
            (view.phase.clone(), view.kept.clone())
        };
        if firewall {
            self.show(|view| view.phase = Phase::Ask(Ask::Permission));
            if self.answer()? != Answer::Yes {
                self.show(|view| view.phase = phase);
                return Ok(());
            }
            self.show(|view| view.finishing = true);
        }
        let undone = self.undo();
        self.show(|view| {
            view.finishing = false;
            view.phase = phase;
            view.kept = if undone { None } else { kept };
            if undone {
                view.phase = Phase::Done {
                    title: say("Everything is back how it was"),
                    body: say("You can start this again any time."),
                };
            }
        });
        Ok(())
    }

    fn needs_you(&mut self, advice: Advice) -> Go<()> {
        self.show(|view| {
            view.ahead.clear();
            view.phase = Phase::You(advice);
        });
        match self.answer()? {
            Answer::StillWrong => self.failed(false),
            _ => Ok(()),
        }
    }

    fn failed(&mut self, found_nothing: bool) -> Go<()> {
        self.show(|view| {
            view.ahead.clear();
            view.phase = Phase::Failed { found_nothing };
        });
        while self.answer()? == Answer::Undo {
            self.undo_kept()?;
            self.show(|view| view.phase = Phase::Failed { found_nothing });
        }
        Ok(())
    }

    fn step(&mut self, step: Step) -> Go<Found> {
        if self.problem == Problem::Reach {
            if let Some(usb) = self.pc.look().ipad.map(|ipad| ipad.usb) {
                return Ok(Found::Fixed(fixed(
                    say("Yes"),
                    say("Your iPad is connected"),
                    say(if usb {
                        "It uses the cable."
                    } else {
                        "It uses your Wi-Fi."
                    }),
                )));
            }
        }
        match step {
            Step::Running => self.running(),
            Step::Apps => Ok(apps(self.pc.look().mismatch)),
            Step::Network => Ok(self.network()),
            Step::Firewall => self.firewall(),
            Step::Plugged => Ok(self.plugged()),
            Step::Store => self.store(),
            Step::AppleDevices => self.apple_devices(),
            Step::OnCable => self.on_cable(),
            Step::Driver => Ok(self.driver()),
            Step::StartAgain => self.start_again(),
            Step::SmallerSize => self.smaller_size(),
            Step::Sharing => Ok(sharing(&self.pc.look())),
            Step::Connection => self.connection(),
            Step::Restart => self.restart(),
            Step::LowerQuality => self.lower_quality(),
            Step::OtherFormat => self.other_format(),
            Step::OtherEncoder => self.other_encoder(),
            Step::OtherCard => self.other_card(),
        }
    }

    // ── The iPad doesn't reach this PC ──────────────────────────────────────

    fn running(&mut self) -> Go<Found> {
        // A stream that starts or changes settles by itself.
        self.wait(SOON, |facts| facts.stream != Stream::Changing)?;
        let facts = self.pc.look();
        match facts.stream {
            Stream::On | Stream::Changing => Ok(Found::Fine(say("Yes"))),
            Stream::Off => {
                let started = self
                    .try_out(Setting::Streaming(false), Setting::Streaming(true))
                    .is_ok()
                    && self.wait(SOON, |facts| facts.stream == Stream::On)?;
                if !started {
                    return Ok(self.no_port().unwrap_or(Found::NoHelp(say("Didn't start"))));
                }
                if self.problem != Problem::Reach {
                    self.keep();
                    self.note(say("It was turned off"));
                    return Ok(Found::Fine(say("Now on")));
                }
                Ok(Found::Fixed(Fixed {
                    note: Some(say("It was turned off")),
                    change: Some(say("Streaming is on")),
                    ..fixed(
                        say("Now on"),
                        say("Fixed. Your iPad can reach this PC"),
                        say("Tap this PC on your iPad to carry on."),
                    )
                }))
            }
            Stream::NoPort => {
                self.pc.act(Act::RestartStream);
                if self.wait(SOON, |facts| facts.stream == Stream::On)? {
                    return Ok(Found::Fixed(Fixed {
                        note: Some(say("Another program was in the way")),
                        ..fixed(
                            say("Now on"),
                            say("Fixed. Your iPad can reach this PC"),
                            say("Tap this PC on your iPad to carry on."),
                        )
                    }));
                }
                Ok(self.no_port().unwrap_or(Found::NoHelp(say("Didn't start"))))
            }
        }
    }

    /// Another program has the stream's port: only the person can quit it.
    fn no_port(&mut self) -> Option<Found> {
        let facts = self.pc.look();
        let (title, body) = facts.port.filter(|_| facts.stream == Stream::NoPort)?;
        Some(you(&title, &body, Button::Again))
    }

    fn network(&mut self) -> Found {
        if self.pc.look().online {
            return Found::Fine(say("Yes"));
        }
        you(
            "This PC isn't on a network",
            "Connect it to Wi-Fi or Ethernet, or plug your iPad in with a cable.",
            Button::Network,
        )
    }

    fn firewall(&mut self) -> Go<Found> {
        let port = match self.read_firewall()? {
            Firewall::Unknown => return Ok(Found::Unknown),
            Firewall::Open => return Ok(Found::Fine(say("Lets your iPad in"))),
            Firewall::BlocksAll => {
                return Ok(you(
                    "Windows blocks every connection to this PC",
                    "Turn that off under Firewall & network protection, or use a cable.",
                    Button::Security,
                ))
            }
            Firewall::BlocksApp(port) => port,
        };
        self.note(say("It is blocking your iPad"));
        if !std::mem::take(&mut self.agreed) {
            self.ask(Ask::Permission)?;
        }
        self.show(|view| view.finishing = true);
        let open = Setting::Firewall { port, open: true };
        let answer = self.pc.set(&open);
        self.show(|view| view.finishing = false);
        if answer == Err(Refused::Declined) {
            return Err(Stopped);
        }
        // A change that failed took itself back, and one that worked is
        // whole: Stop never leaves half of it, nor asks Windows again.
        if answer.is_ok() && self.read_firewall()? == Firewall::Open {
            let blocked = Setting::Firewall { port, open: false };
            self.trying.push((blocked, open));
            return Ok(Found::Fixed(Fixed {
                note: Some(say("It was blocking your iPad")),
                change: Some(say("Windows Firewall now allows EternalMonitor")),
                ..fixed(
                    say("Now allowed"),
                    say("Fixed. Your iPad can reach this PC"),
                    say("Tap this PC on your iPad to carry on."),
                )
            }));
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
        Ok(self.pc.look().firewall)
    }

    // ── The cable ───────────────────────────────────────────────────────────

    fn plugged(&mut self) -> Found {
        let facts = self.pc.look();
        if facts.cabled > 0 || facts.ipad.is_some_and(|ipad| ipad.usb) {
            return Found::Fine(say("Yes"));
        }
        you(
            "Windows doesn't see an iPad on a cable",
            "Plug it in and unlock it. If it is plugged in, try another cable: some only charge.",
            Button::Again,
        )
    }

    fn store(&mut self) -> Go<Found> {
        let there = |facts: &Facts| facts.apple_devices || facts.apple_service;
        if there(&self.pc.look()) {
            return Ok(Found::Fine(say("Yes")));
        }
        if !std::mem::take(&mut self.agreed) {
            self.ask(Ask::Store)?;
        }
        self.pc.act(Act::OpenStore);
        self.note(say(
            "Install it from the page that opened. This goes on by itself.",
        ));
        if self.wait(INSTALLS, there)? {
            return Ok(Found::Fine(say("Installed")));
        }
        Ok(you(
            "Your cable needs one free app",
            "Get Apple Devices from the Microsoft Store, then try again.",
            Button::Again,
        ))
    }

    fn apple_devices(&mut self) -> Go<Found> {
        if self.pc.look().apple_service {
            return Ok(Found::Fine(say("Yes")));
        }
        self.pc.act(Act::OpenAppleDevices);
        if self.wait(APPLE_OPENS, |facts| facts.apple_service)? {
            return Ok(Found::Fine(say("Now open")));
        }
        Ok(you(
            "Apple Devices didn't open",
            "Open Apple Devices from the Start menu and keep it open. Then try again.",
            Button::Again,
        ))
    }

    fn on_cable(&mut self) -> Go<Found> {
        if self.wait(COMES_BACK, |facts| facts.reachable > 0)? {
            return Ok(Found::Fixed(fixed(
                say("Found"),
                say("Your cable is ready"),
                say("If your iPad asks, tap Trust. Then open EternalMonitor on it."),
            )));
        }
        Ok(you(
            "Windows can't talk to your iPad yet",
            "Unlock your iPad and tap Trust if it asks. Then unplug the cable and plug it in again.",
            Button::Again,
        ))
    }

    // ── The second screen ───────────────────────────────────────────────────

    /// Whether it is there, and what only the person or Setup can repair.
    fn driver(&mut self) -> Found {
        let facts = self.pc.look();
        if facts.second.unsupported {
            return you(
                "This PC can't add a second screen",
                "It needs Windows 11 or a newer Windows 10. Mirror works as usual.",
                Button::Mirror,
            );
        }
        if facts.mode != Mode::Second {
            return you(
                "Second screen isn't chosen",
                "This PC shows your iPad something else now.",
                Button::SecondScreen,
            );
        }
        if facts.ipad.is_none() {
            return you(
                "Your iPad isn't connected",
                "Connect your iPad first. The second screen starts with it.",
                Button::Again,
            );
        }
        let second = facts.second;
        if matches!(second.failure, Some("panel_lost" | "panel_lost_before")) {
            return you(
                "This PC turns its own screen off for a second one",
                "Restart the PC if its screen is still dark. Until this is solved, use Mirror.",
                Button::Mirror,
            );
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
            return restart();
        }
        let missing = second.tasks == VddTaskHealth::TasksMissing
            || second.problem == Some(VddProblem::NotInstalled);
        let blocked = second.problem == Some(VddProblem::SignatureBlocked);
        let device = self.pc.driver();
        match device {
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
            _ => Found::Fine(say("Installed")),
        }
    }

    fn start_again(&mut self) -> Go<Found> {
        let facts = self.pc.look();
        if facts.second.proven {
            return Ok(Found::Fixed(fixed(
                say("It is on"),
                say("Your second screen is on"),
                say("Move the pointer past the edge of this screen to get to it."),
            )));
        }
        if facts.second.problem == Some(VddProblem::NotExtended) {
            self.note(say("Press Windows key + P now and choose Extend."));
        }
        if self.second_screen_starts()? {
            return Ok(Found::Fixed(fixed(
                say("Works"),
                say("Fixed. Your second screen is back"),
                say("Move windows across the edge of this screen."),
            )));
        }
        Ok(Found::NoHelp(say("No picture")))
    }

    fn smaller_size(&mut self) -> Go<Found> {
        let second = self.pc.look().second;
        let (Some(before), Some(&size)) = (second.size, second.smaller.first()) else {
            return Ok(Found::Skip);
        };
        if self
            .try_out(Setting::Size(before), Setting::Size(size))
            .is_err()
        {
            return Ok(Found::Skip);
        }
        if !self.second_screen_starts()? {
            return Ok(Found::NoHelp(say("No picture")));
        }
        let shown = format!("{} × {}", size.0, size.1);
        Ok(Found::Fixed(Fixed {
            note: Some(say("The larger one didn't start")),
            change: Some(say("Second screen size is now {size}").with("size", shown.clone())),
            ..fixed(
                say("{size}").with("size", shown),
                say("Fixed. Your second screen is back"),
                say("Text is a little larger than before."),
            )
        }))
    }

    /// Starts it, and waits for its first picture.
    fn second_screen_starts(&mut self) -> Go<bool> {
        self.pc.act(Act::RestartStream);
        // The last failure still stands until the restart is on its way.
        if !self.wait(SOON, |facts| !failed(facts))? {
            return Ok(false);
        }
        self.wait(SECOND_SCREEN, |facts| facts.second.proven || failed(facts))?;
        Ok(self.pc.look().second.proven)
    }

    // ── The picture ─────────────────────────────────────────────────────────

    fn connection(&mut self) -> Go<Found> {
        // The counts go up while a stream lasts: the change says how it is now.
        let link = |facts: Facts| facts.ipad.and_then(|ipad| ipad.link);
        let before = link(self.pc.look());
        self.pause(LISTEN)?;
        let (Some(before), Some(now)) = (before, link(self.pc.look())) else {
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
        self.pc.act(Act::RestartStream);
        self.smooth_with(None, say("It started over, nothing else changed."))
    }

    fn lower_quality(&mut self) -> Go<Found> {
        let facts = self.pc.look();
        let now = facts.bitrate_bps;
        let lower = (now / 2).max(LOWEST_BPS);
        if lower >= now {
            return Ok(Found::Skip);
        }
        // Twice the pictures in half the data would be the worse repair.
        if facts.target_fps > DEFAULT_TARGET_FPS
            && self
                .try_out(
                    Setting::Fps(facts.target_fps),
                    Setting::Fps(DEFAULT_TARGET_FPS),
                )
                .is_err()
        {
            return Ok(Found::Skip);
        }
        if self
            .try_out(Setting::Bitrate(now), Setting::Bitrate(lower))
            .is_err()
        {
            return Ok(Found::Skip);
        }
        self.smooth_with(
            Some(say("The picture quality is lower now")),
            say("It is a little less sharp than before."),
        )
    }

    fn other_format(&mut self) -> Go<Found> {
        let facts = self.pc.look();
        let hevc = crate::encoder::is_hevc_encoder(&facts.encoder);
        let decodes = facts.ipad.is_some_and(|ipad| ipad.decodes_hevc);
        if facts.encoder.is_empty() || hevc != facts.prefers_hevc || !(hevc || decodes) {
            return Ok(Found::Skip);
        }
        if self
            .try_out(Setting::Hevc(hevc), Setting::Hevc(!hevc))
            .is_err()
        {
            return Ok(Found::Skip);
        }
        self.smooth_with(
            Some(say("EternalMonitor uses another video format now")),
            say("It looks the same as before."),
        )
    }

    /// The processor in place of the graphics card, or the automatic choice
    /// in place of the processor the person chose.
    fn other_encoder(&mut self) -> Go<Found> {
        let facts = self.pc.look();
        let software = facts.encoder.starts_with("lib");
        let to = match (&facts.encoder_choice, software) {
            _ if facts.encoder.is_empty() => return Ok(Found::Skip),
            (None, true) => return Ok(Found::Skip),
            (Some(_), true) => None,
            (_, false) => Some(SOFTWARE.to_string()),
        };
        let body = match &to {
            Some(_) => say("Your PC works a little harder for it now."),
            None => say("Your graphics card makes the video again."),
        };
        if self
            .try_out(Setting::Encoder(facts.encoder_choice), Setting::Encoder(to))
            .is_err()
        {
            return Ok(Found::Skip);
        }
        self.pc.act(Act::RestartStream);
        self.smooth_with(
            Some(say("EternalMonitor makes the video another way now")),
            body,
        )
    }

    /// Whether the picture is right for a while, as what a step changed
    /// (`change`) left it.
    fn smooth_with(&mut self, change: Option<Text>, body: Text) -> Go<Found> {
        self.note(say("Watching the picture for 30 seconds"));
        let seen = self.smooth()?;
        Ok(match seen {
            Smooth::Yes => Found::Fixed(Fixed {
                change,
                ..fixed(
                    say("Smooth for 30 seconds"),
                    say("Fixed. The picture is smooth again"),
                    body,
                )
            }),
            // Nothing moved on the screen the iPad shows.
            Smooth::Still => Found::Fixed(Fixed {
                change,
                ..fixed(
                    say("No stops for 30 seconds"),
                    say("Is the picture right now?"),
                    say("Look at your iPad and move something on it."),
                )
            }),
            Smooth::No => Found::NoHelp(say("Froze again")),
        })
    }

    fn smooth(&mut self) -> Go<Smooth> {
        let there = |facts: &Facts| {
            facts.block.is_none()
                && facts
                    .ipad
                    .as_ref()
                    .is_some_and(|ipad| ipad.motion.is_some_and(|motion| motion.shown > 0))
        };
        if !self.wait(COMES_BACK, there)? {
            return Ok(Smooth::No);
        }
        let mut stops = Stops::default();
        let end = self.pc.now() + SMOOTH;
        while self.pc.now() < end {
            self.check_stop()?;
            let facts = self.pc.look();
            let now = self.pc.now();
            stops.note(now, facts.ipad.as_ref().and_then(|ipad| ipad.motion));
            if stops.last_minute(now) > 0 || facts.block.is_some() {
                return Ok(Smooth::No);
            }
            self.pc.sleep(LOOK);
        }
        Ok(match (self.pc.look().ipad.is_some(), stops.moved()) {
            (false, _) => Smooth::No,
            (true, true) => Smooth::Yes,
            (true, false) => Smooth::Still,
        })
    }

    // ── The other graphics card ─────────────────────────────────────────────

    /// The window restarts the app on it, which ends this run; the next
    /// start goes on in [`resume`].
    fn other_card(&mut self) -> Go<Found> {
        let Some(card) = self.pc.other_card() else {
            if self.pc.look().block == Some(CaptureBlock::UnsupportedOnThisGpu) {
                return Ok(you(
                    "Windows won't share the screen from this graphics card",
                    "In Windows' settings, open System, Display, Graphics. Choose EternalMonitor there and pick the other graphics card.",
                    Button::Again,
                ));
            }
            return Ok(Found::Skip);
        };
        self.note(say("This PC has two"));
        self.show(|view| view.phase = Phase::Ask(Ask::Card(card)));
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

    fn card_helped(&mut self) -> Go<bool> {
        self.show(|view| view.phase = Phase::Checking);
        if !self.wait(COMES_BACK, |facts| facts.ipad.is_some())? {
            return Ok(false);
        }
        if self.problem == Problem::SecondScreen {
            self.wait(SECOND_SCREEN, |facts| facts.second.proven || failed(facts))?;
            return Ok(self.pc.look().second.proven);
        }
        Ok(!matches!(self.smooth()?, Smooth::No))
    }
}

enum Smooth {
    Yes,
    /// No stop, but nothing moved either.
    Still,
    No,
}

fn apps(mismatch: Option<OlderSide>) -> Found {
    match mismatch {
        None => Found::Fine(say("Yes")),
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

/// Whether Windows lets the app see the screen, and what the person does
/// when it doesn't.
fn sharing(facts: &Facts) -> Found {
    if facts.ipad.is_none() {
        return you(
            "Your iPad isn't connected",
            "Connect your iPad first, then try again.",
            Button::Again,
        );
    }
    let Some(block) = facts.block else {
        return Found::Fine(say("Yes"));
    };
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
    };
    you(title, body, Button::Again)
}
