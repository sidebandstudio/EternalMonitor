//! "Fix it": finds what is wrong, repairs what it can, and puts everything
//! back when it can't. No window and no Windows in here: a [`Pc`] says what
//! is so and makes the changes, and the window shows the [`View`].
//!
//! One repair runs at a time, on a thread of its own ([`Session`]). Each
//! check reads evidence first. A repair says what it changes, makes the
//! change, proves that it helped, and otherwise takes it back.
//!
//! A setting that is only being tried is never saved: it lives in the running
//! stream alone, and is saved once it helped. An app that ends in the middle
//! therefore starts again with the person's own settings. The graphics card
//! is the exception, because Windows applies it when the app starts: what is
//! left to do is kept in the settings ([`Resume`]).

mod run;
#[cfg(debug_assertions)]
#[doc(hidden)]
pub mod stand_in;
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
use crate::updates::OlderSide;
use crate::vdd::VddTaskHealth;
use crate::vdd_device::{DeviceState, VddProblem};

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
    Store,
    AppleDevices,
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
    fn with(mut self, name: &str, value: impl Into<String>) -> Self {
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
    /// The same check once more.
    Again,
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
    /// The Microsoft Store opens next.
    Store,
    /// The app restarts on the other graphics card.
    Card(Card),
}

/// The graphics card EternalMonitor doesn't use now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub preference: Preference,
    pub name: String,
}

/// A repair that stays, for the line with Undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Put back by the engine.
    Change(Text),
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
}

/// What the person says to the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// "It's still not right."
    StillWrong,
    Undo,
}

/// What a graphics card change leaves for the app's next start, kept in
/// settings.json.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub problem: Problem,
    pub lines: Vec<Line>,
    pub card: String,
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
    Open,
    /// A rule for this app, on the stream's port.
    BlocksApp(u16),
    /// The person's own switch in Windows Security.
    BlocksAll,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Mirror,
    Second,
    Tablet,
}

/// How far the connected iPad got with the stream's pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Motion {
    /// The stream these counts are for.
    pub stream: u32,
    pub sent: u64,
    pub shown: u32,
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
    /// It showed its first picture.
    pub proven: bool,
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

/// Everything that can be read without waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub stream: Stream,
    pub port: Option<(String, String)>,
    pub online: bool,
    pub firewall: Firewall,
    pub mismatch: Option<OlderSide>,
    pub ipad: Option<Ipad>,
    pub mode: Mode,
    /// Apple's service answers.
    pub apple_service: bool,
    pub apple_devices: bool,
    /// iPads and iPhones on a cable, whether or not the service sees them,
    /// and those the service sees.
    pub cabled: usize,
    pub reachable: usize,
    pub cabled_ipads: usize,
    pub second: Second,
    pub block: Option<CaptureBlock>,
    pub target_fps: u32,
    pub bitrate_bps: u32,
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
    /// The stream once more, and the second screen if it failed.
    RestartStream,
    OpenStore,
    OpenAppleDevices,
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
    fn act(&mut self, act: Act);
    /// Changes the running app, not what is saved.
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
    /// that the Store opens. `after`: the repair before this one, which may
    /// still be putting something back. `changed` is called after every
    /// change of the view.
    pub fn start(
        problem: Problem,
        agreed: bool,
        pc: Box<dyn Pc>,
        after: Option<Session>,
        changed: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::spawn(problem, Vec::new(), after, changed, move |link, answers| {
            run::run(pc, link, answers, agreed)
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
            stage,
            ..
        } = resume;
        Self::spawn(problem, lines, None, changed, move |link, answers| {
            run::resume(pc, link, answers, card, stage)
        })
    }

    fn spawn(
        problem: Problem,
        lines: Vec<Line>,
        after: Option<Session>,
        changed: impl Fn() + Send + Sync + 'static,
        work: impl FnOnce(Arc<Link>, mpsc::Receiver<Answer>) + Send + 'static,
    ) -> Self {
        let link = Arc::new(Link {
            view: Mutex::new(View {
                problem,
                phase: Phase::Checking,
                lines,
                ahead: Vec::new(),
                kept: None,
                finishing: false,
            }),
            stop: AtomicBool::new(false),
            changed: Box::new(changed),
        });
        let (answers, heard) = mpsc::channel();
        let thread = std::thread::Builder::new().name("fix-it".into()).spawn({
            let link = link.clone();
            move || {
                if let Some(mut before) = after {
                    before.stop();
                    if let Some(thread) = before.thread.take() {
                        let _ = thread.join();
                    }
                }
                work(link, heard);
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
        let _ = self.answers.send(answer);
    }

    /// Ends the repair. What it was trying is put back on its thread.
    pub fn stop(&mut self) {
        self.link.stop.store(true, Ordering::SeqCst);
        // A repair waiting for an answer hears that none will come.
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
        self.stop();
    }
}

#[cfg(test)]
mod tests;
