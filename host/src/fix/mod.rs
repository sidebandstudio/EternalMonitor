//! "Fix it": finds what is wrong, repairs what it can, and puts everything
//! back when it can't. No window and no Windows in here: a [`Pc`] says what
//! is so and makes the changes, and the window shows the [`View`].
//!
//! One repair runs at a time, on a thread of its own ([`Session`]). Each
//! check reads evidence first. A repair says what it changes, makes the
//! change, proves that it helped, and otherwise takes it back. What can't be
//! taken back, or only with Windows' permission, is shown with its Undo. Only
//! what is newer than the last change proves anything: every start of the
//! stream, report of the iPad and look at the cables has a number that goes
//! up. What the person switches meanwhile is theirs, and stays.
//!
//! A setting that is only being tried is never saved: it lives in the running
//! stream alone, and is saved once it helped. An app that ends in the middle
//! therefore starts again with the person's own settings. The graphics card
//! is the exception, because Windows applies it when the app starts: what is
//! left to do is kept in the settings ([`Resume`]).

mod run;
#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
pub mod stand_in;
mod start;
pub mod stops;
mod this_pc;

pub mod report;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::capture::recovery::CaptureBlock;
use crate::control::VddStatus;
use crate::gpu_preference::{Preference, SwitchRecord};
use crate::transport::cable::way::Say;
use crate::updates::OlderSide;
use crate::vdd::VddTaskHealth;
use crate::vdd_device::{DeviceState, VddProblem};

pub use start::{before_any_graphics, tries_the_card};
pub(crate) use this_pc::motion;
pub use this_pc::ThisPc;

/// What doesn't work.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Problem {
    /// The iPad doesn't find or reach this PC.
    Reach,
    Cable,
    SecondScreen,
    /// The picture freezes, lags, is black or looks wrong.
    Picture,
    /// The evidence decides which of the others it is.
    Unsure,
}

/// One line in the list: what is checked, or tried.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    /// EternalMonitor streams, and has its port.
    Running,
    Apps,
    Network,
    Firewall,
    Plugged,
    OnCable,
    Driver,
    StartAgain,
    SmallerSize,
    Sharing,
    Connection,
    Restart,
    LowerQuality,
    OtherFormat,
    OtherEncoder,
    OtherCard,
    /// Not a check: what the person said they see.
    Sees,
}

/// Words for the window and the report: an English key with its values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    key: String,
    values: Vec<(String, String)>,
}

/// `key` is in the translation tables, as for [`crate::i18n::tr`].
pub(crate) fn say(key: &str) -> Text {
    Text {
        key: key.into(),
        values: Vec::new(),
    }
}

impl Text {
    /// The value for `{name}`.
    pub(crate) fn with(mut self, name: &str, value: impl Into<String>) -> Self {
        self.values.push((name.into(), value.into()));
        self
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    /// In the window's language.
    pub fn shown(&self) -> String {
        let values: Vec<(&str, &str)> = self
            .values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        crate::i18n::trf(&self.key, &values)
    }

    /// For the report.
    pub fn english(&self) -> String {
        self.values
            .iter()
            .fold(self.key.clone(), |text, (name, value)| {
                text.replace(&format!("{{{name}}}"), value)
            })
    }
}

/// How a line ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mark {
    Good,
    /// Broken, or tried without helping.
    Bad,
    /// It couldn't be checked, or was passed over.
    Open,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub step: Step,
    pub title: Text,
    /// Under the title, while it matters.
    pub note: Option<Text>,
    /// None while it runs.
    pub result: Option<(Mark, Text)>,
}

/// What the person does, as one button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Installer,
    Security,
    Network,
    Update,
    SecondScreen,
    Mirror,
    /// The home page, where the text size and the iPad's side are.
    Home,
    /// The same check once more.
    Again,
    /// Check connection, which on Linux shows the streaming port and how to
    /// let one device through a firewall.
    ConnectionCheck,
}

/// The one thing only the person can do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub title: Text,
    pub body: Text,
    pub button: Button,
}

/// Something Windows or the person has to agree to first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ask {
    /// Windows shows its permission window next.
    Permission,
    /// The connection is weak: whether to try the rest all the same.
    Connection(Advice),
    /// The app restarts on the other graphics card.
    Card(Card),
    /// The second screen is on, and something about it isn't right.
    Sees,
}

/// What isn't right about a second screen that is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sees {
    Nothing,
    Size,
    Side,
    Frozen,
}

impl Sees {
    pub const ALL: [Self; 4] = [Self::Nothing, Self::Size, Self::Side, Self::Frozen];
}

/// The graphics card EternalMonitor doesn't use now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub preference: Preference,
    pub name: String,
}

/// What is different and stays, for the line with Undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Put back by the engine, all of it.
    Changes(Vec<Text>),
    /// Put back by the window, which restarts the app.
    Card(Text),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    Checking,
    Ask(Ask),
    Done {
        title: Text,
        body: Text,
    },
    You(Advice),
    /// Nothing helped, or nothing was wrong on this PC.
    Failed {
        found_nothing: bool,
    },
    /// The app has to restart once more to be as it was.
    PutCardBack,
}

/// What the window shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// Never [`Problem::Unsure`] once the first look is done.
    pub problem: Problem,
    pub phase: Phase,
    pub lines: Vec<Line>,
    /// What still comes, unless something is found first.
    pub ahead: Vec<Text>,
    pub kept: Option<Kept>,
    /// Windows is changing the firewall, which nothing can interrupt.
    pub finishing: bool,
    /// It has begun to change something, if only to restart the picture.
    pub changing: bool,
    /// The picture was seen to stop, or wasn't there. Only then can a repair
    /// say that it repaired it.
    pub froze: bool,
    /// Something in `kept` couldn't be put back.
    pub stuck: bool,
    /// It was stopped, and something stays: the page has to say so.
    pub stays: bool,
    /// The other graphics card showed the picture: it stays also when the
    /// page closes without an answer.
    pub ran: bool,
    /// The last thing it asked the person to do, for the report.
    pub told: Option<(Text, Text)>,
}

impl View {
    fn new(problem: Problem, lines: Vec<Line>, froze: bool) -> Self {
        Self {
            problem,
            phase: Phase::Checking,
            lines,
            ahead: Vec::new(),
            kept: None,
            finishing: false,
            changing: false,
            froze,
            stuck: false,
            stays: false,
            ran: false,
            told: None,
        }
    }
}

/// What the person says to the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// "It's still not right."
    StillWrong,
    Undo,
    Sees(Sees),
}

/// What a graphics card change leaves for the app's next start, kept in
/// settings.json.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub problem: Problem,
    pub lines: Vec<Line>,
    pub card: String,
    /// [`View::froze`].
    #[serde(default)]
    pub froze: bool,
    #[serde(default)]
    pub before: Before,
    pub stage: ResumeStage,
}

/// EternalMonitor's graphics card setting in Windows before a repair changed
/// it, with the record of an earlier switch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    pub value: Option<String>,
    pub switch: Option<SwitchRecord>,
    /// What the repair wrote in its place. Any other value there now is the
    /// person's choice, or is back already.
    #[serde(default)]
    pub wrote: Option<String>,
}

impl Before {
    /// Whether Windows still has what the repair wrote.
    pub fn is_ours(&self) -> bool {
        crate::gpu_preference::read_value().is_ok_and(|value| value == self.wrote)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResumeStage {
    /// The next start runs on the other card and looks whether it helps.
    Prove,
    /// A start is looking. Another start finding this means the app ended
    /// before it knew: the card goes back.
    Proving,
    /// The card is back as it was, and the report is next.
    Back,
}

// ── The PC ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Off,
    Changing,
    /// Another program has the port; [`Facts::port`] says which.
    NoPort,
    On,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Firewall {
    /// Being read, or it can't be.
    Unknown,
    /// Read, and it isn't certain whether it lets an iPad in.
    Unsure,
    Open,
    /// A rule for this app, or none that lets it in, on the stream's port.
    BlocksApp(u16),
    /// A network in use has no rule for this app.
    NoRule(u16),
    /// The person's own switch in Windows Security.
    BlocksAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Mirror,
    Second,
    Tablet,
}

/// How far the connected iPad got with the stream's pictures, as of its last
/// report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Motion {
    /// Which iPad it is.
    pub ipad: u64,
    /// The report's number.
    pub reports: u32,
    /// The stream these counts are for, and which start of it that was: see
    /// [`Facts::starts`]. None for one before the last.
    pub stream: u32,
    pub start: Option<u64>,
    pub sent: u64,
    pub arrived: u32,
    /// It decoded at least two of them in the second before.
    pub decoding: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ipad {
    pub usb: bool,
    pub motion: Option<Motion>,
    /// Fragments that arrived, were repaired, and were lost, with the round
    /// trip in tenths of a millisecond.
    pub link: Option<(u32, u32, u32, u16)>,
    pub decodes_hevc: bool,
}

/// The second screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Second {
    pub status: VddStatus,
    /// The start of the stream that showed its first picture.
    pub proven: Option<u64>,
    pub tasks: VddTaskHealth,
    pub problem: Option<VddProblem>,
    /// Why the last start failed: `second_screen::notice_failure`.
    pub failure: Option<&'static str>,
    /// This Windows can't have one.
    pub unsupported: bool,
    /// The size the next start asks for, and the smaller ones, largest first.
    pub size: Option<(u32, u32)>,
    pub smaller: Vec<(u32, u32)>,
}

/// Status of services supplied by a Linux desktop. A successful
/// announcement is not proof that the iPad can reach the host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinuxDesktop {
    pub advertising: bool,
    pub usb: bool,
    pub wayland: bool,
    pub sharing_failed: bool,
    pub sharing: bool,
}

/// Everything that can be read without waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub linux: Option<LinuxDesktop>,
    pub stream: Stream,
    /// How often it was started, a restart included.
    pub starts: u64,
    pub port: Option<(Text, Text)>,
    pub online: bool,
    pub firewall: Firewall,
    pub mismatch: Option<OlderSide>,
    pub ipad: Option<Ipad>,
    pub mode: Mode,
    /// iPads on a cable, and those the PC reaches over it.
    pub cabled: usize,
    pub reachable: usize,
    /// What the PC says about the cable.
    pub cable: Say,
    /// How often the cables were looked at for these.
    pub cable_looks: u64,
    pub second: Second,
    pub block: Option<CaptureBlock>,
    pub target_fps: u32,
    /// The most the stream may use, and what it uses on this connection.
    pub bitrate_bps: u32,
    pub used_bps: u32,
    /// FFmpeg's name for the encoder in use, empty for none.
    pub encoder: String,
    pub encoder_choice: Option<String>,
    pub prefers_hevc: bool,
}

/// Something that can be set, and set back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Setting {
    Streaming(bool),
    /// How many pictures a second the stream aims for.
    Fps(u32),
    /// The most the stream may use, in bits per second.
    Bitrate(u32),
    Encoder(Option<String>),
    Hevc(bool),
    /// The second screen's size for the connected iPad.
    Size((u32, u32)),
    /// EternalMonitor may be reached. Windows asks for permission.
    Firewall {
        port: u16,
        open: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Read the firewall again; [`Facts::firewall`] is unknown until then.
    ReadFirewall,
    /// The stream once more, unless the person turned it off. A second screen
    /// that failed isn't tried again.
    RestartStream,
    /// The same, and the second screen if it failed.
    StartSecondScreen,
    /// The cable once more. Its own window comes up when that doesn't work.
    TryCable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The person said No to Windows.
    Declined,
    Failed,
}

/// The PC as "Fix it" sees and changes it. [`ThisPc`] is the real one.
pub trait Pc: Send {
    /// The time since any fixed moment.
    fn now(&self) -> Duration;
    fn sleep(&mut self, time: Duration);
    fn look(&mut self) -> Facts;
    /// The second screen's device. Windows can take seconds.
    fn driver(&mut self) -> Option<DeviceState>;
    /// Another graphics card the stream could run on.
    fn other_card(&mut self) -> Option<Card>;
    /// The name of the one it runs on.
    fn card(&mut self) -> Option<String>;
    fn act(&mut self, act: Act);
    /// Changes the running app, not what is saved. Ok once it is so.
    fn set(&mut self, setting: &Setting) -> Result<(), Refused>;
    /// Saves a setting that stays.
    fn save(&mut self, setting: &Setting);
}

// ── Running one ─────────────────────────────────────────────────────────────

/// Between the engine's thread and the window.
struct Link {
    view: Mutex<View>,
    stop: AtomicBool,
    changed: Box<dyn Fn() + Send + Sync>,
    /// What stays of a repair that is over, for the one that takes its place.
    left: Mutex<Vec<run::Change>>,
    /// Answers given, less those waited for: -1 while the engine waits.
    #[cfg(test)]
    unheard: std::sync::atomic::AtomicI32,
}

/// A repair on its thread. Dropping it stops the repair, which first puts
/// back whatever it was trying.
pub struct Session {
    link: Arc<Link>,
    answers: mpsc::Sender<Answer>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    /// `agreed`: the button that started this said that Windows will ask, or
    /// that the Store opens. `froze`: the iPad's picture stopped in the last
    /// minute. `after`: the repair before this one, which may still be
    /// putting something back: what stays of it keeps its Undo. `changed` is
    /// called after every change of the view.
    pub fn start(
        problem: Problem,
        agreed: bool,
        froze: bool,
        pc: Box<dyn Pc>,
        after: Option<Session>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let view = View::new(problem, Vec::new(), froze);
        Self::spawn(view, after, changed, move |link, answers, left| {
            run::run(pc, link, answers, agreed, left)
        })
    }

    /// Goes on after the restart a graphics card change needs.
    pub fn resume(
        resume: Resume,
        pc: Box<dyn Pc>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let Resume {
            problem,
            lines,
            card,
            froze,
            stage,
            ..
        } = resume;
        let view = View::new(problem, lines, froze);
        Self::spawn(view, None, changed, move |link, answers, _| {
            run::resume(pc, link, answers, card, stage)
        })
    }

    fn spawn(
        view: View,
        after: Option<Session>,
        changed: impl Fn() + Send + Sync + 'static,
        work: impl FnOnce(Arc<Link>, mpsc::Receiver<Answer>, Vec<run::Change>) + Send + 'static,
    ) -> Self {
        let link = Arc::new(Link {
            view: Mutex::new(view),
            stop: AtomicBool::new(false),
            changed: Box::new(changed),
            left: Default::default(),
            #[cfg(test)]
            unheard: Default::default(),
        });
        let (answers, heard) = mpsc::channel();
        let thread = std::thread::Builder::new().name("fix-it".into()).spawn({
            let link = link.clone();
            move || {
                let mut left = Vec::new();
                if let Some(mut before) = after {
                    before.end();
                    if let Some(thread) = before.thread.take() {
                        let _ = thread.join();
                    }
                    left = std::mem::take(&mut *before.link.left.lock());
                }
                work(link, heard, left);
            }
        });
        if let Err(error) = &thread {
            tracing::warn!(%error, "Fix it could not start");
            link.view.lock().phase = Phase::Failed {
                found_nothing: false,
            };
        }
        Self {
            link,
            answers,
            thread: thread.ok(),
        }
    }

    pub fn view(&self) -> View {
        self.link.view.lock().clone()
    }

    pub fn answer(&self, answer: Answer) {
        #[cfg(test)]
        self.link.unheard.fetch_add(1, Ordering::SeqCst);
        let _ = self.answers.send(answer);
    }

    /// Ends the repair. What it was trying is put back on its thread. It goes
    /// on only to say what stays: [`View::stays`].
    pub fn stop(&mut self) {
        self.link.stop.store(true, Ordering::SeqCst);
        // Wakes one that waits for an answer.
        self.answer(Answer::No);
    }

    /// [`Session::stop`], and nobody is there to be told anything.
    fn end(&mut self) {
        self.stop();
        self.answers = mpsc::channel().0;
    }

    /// The thread has ended: nothing is being tried any more.
    pub fn ended(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests;
