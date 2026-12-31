//! The camera of an iPad or iPhone, for the programs on this PC.
//!
//! On Linux the host publishes a PipeWire video source. On Windows 11,
//! programs see a camera called EternalMonitor, made with
//! Windows' own virtual cameras: no driver, only the small DLL in `camera/`,
//! which Setup registers. The host hands it pictures through shared memory,
//! and learns from it when a program wants some. Until a person said yes, the
//! picture says what to do.
//!
//! One thread does it all: it watches for a program, tells the devices, and
//! decodes the pictures of the one that said yes. Whoever carries the messages
//! hands them over with [`Camera`] and never waits.

pub mod fit;
#[cfg(target_os = "linux")]
mod linux;
mod pacing;
pub mod pc_camera;
pub mod receiver;
pub mod wishes;
#[cfg(windows)]
mod words;

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver as Inbox, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eternal_wire::camera::feed::SIZES;
use eternal_wire::camera::wire::{State, PIECE, SPARE, STATE, WANTED};
use ffmpeg_next::frame::Video;
use tracing::{info, warn};

#[cfg(any(windows, test))]
use crate::settings::SettingsFile;
use fit::Fit;
use pc_camera::Problem;
use receiver::{Counts, Receiver};
use wishes::{Device, Other, Status, Wishes};

/// Whether this app offers the camera at all. Off, nothing starts it, no
/// program sees one, and the window says nothing about it.
pub const IS_OFFERED: bool = true;

// One virtual camera service per host. Keep only delivery timestamps and size.
#[cfg(any(windows, target_os = "linux"))]
static DELIVERY: Mutex<VecDeque<(Instant, usize)>> = Mutex::new(VecDeque::new());

#[cfg(any(windows, target_os = "linux"))]
fn note_delivery(at: Instant, size: usize) {
    let mut frames = lock(&DELIVERY);
    // PipeWire can ask for the same picture several times.
    if frames.back() == Some(&(at, size)) {
        return;
    }
    if frames.len() == 90 {
        frames.pop_front();
    }
    frames.push_back((at, size));
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn delivered() -> Option<(u32, u32, usize)> {
    let recent = lock(&DELIVERY);
    let size = SIZES[recent.back()?.1];
    let fps = recent
        .iter()
        .rev()
        .take_while(|(at, _)| at.elapsed() < Duration::from_secs(1))
        .count();
    (fps > 0).then_some((size.width, size.height, fps))
}

/// The most pieces of pictures that wait. A device never sends as much in
/// [`TOO_FAR_BEHIND`].
const MOST_WAITING: usize = 4096;
/// A picture that waited this long for this PC isn't shown any more: a newer
/// one is close behind it.
const OVERDUE: Duration = Duration::from_millis(100);
/// With pieces that waited this long, the PC doesn't even keep up with taking
/// pictures in. It goes on with the next one that stands alone.
const TOO_FAR_BEHIND: Duration = Duration::from_millis(250);
/// A camera that shows nothing for this long is turned off.
const NO_PICTURE_FOR: Duration = Duration::from_secs(5);
/// How often to see whether a program wants the camera.
const LOOK_EVERY: Duration = Duration::from_millis(100);
/// How often to see whether a piece is missing, while a camera runs.
const TICK: Duration = Duration::from_millis(4);
/// How often a wish is repeated. A device that hears none for a few of these
/// stops its camera.
const TELL_EVERY: Duration = Duration::from_millis(500);
/// Something new is told this many times more, this soon: the first one may
/// get lost, and Stop doesn't wait for the next.
const TELL_AGAIN: (u32, Duration) = (2, Duration::from_millis(30));
/// Programs let go of a camera for a moment, for example between the preview
/// and the call. The person isn't asked twice for that.
const LET_GO_AFTER: Duration = Duration::from_secs(3);
/// A program that only looks at the cameras, or tries one, takes no pictures
/// for this long. Nobody is asked for that.
const ASK_AFTER: Duration = Duration::from_secs(1);
/// A program that wants the camera leaves no longer gap between two pictures.
const STEADY: Duration = Duration::from_millis(300);
/// How long to go on telling that nothing is wanted.
const TELL_END_FOR: Duration = Duration::from_secs(2);
/// How soon to try again to make the camera, for example after somebody
/// switched camera access on in Windows.
const TRY_AGAIN: Duration = Duration::from_secs(10);

/// Sends one message, its type and body, to a device. Must not wait.
pub type SendTo = Box<dyn Fn(u8, &[u8]) + Send>;

/// In the program's own picture, while it doesn't show the camera. Everybody
/// in a call may see it, so it names nobody.
const NOBODY_THERE: &str = "Open EternalMonitor on your iPad";
const ASKING: &str = "Choose a camera on your iPad";
const OFF: &str = "The camera is off";
const SWITCHED_OFF: &str = "The camera is switched off on your iPad";
/// Another program takes the pictures too, and the question about it is on
/// the device, or it got a no.
const OTHER_ASKS: &str = "Answer the question on your iPad";
const OTHER_STAYS: &str = "Close the other program to go on";

/// A program taking pictures, as identified by the camera backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    /// Its executable on Windows or its PipeWire reader on Linux.
    pub id: String,
    /// What it calls itself. Not for logs.
    pub name: Option<String>,
    /// Its file's own name, which is harder to make up. Not for logs either.
    pub file: Option<String>,
}

/// Programs take pictures.
#[derive(Debug, Clone)]
pub struct Taken {
    /// Which of [`SIZES`].
    pub size: usize,
    /// When they took the last one.
    pub at: Instant,
    /// All that take them, one at least. They get the same pictures.
    pub programs: Vec<Program>,
}

/// The camera as the programs have it. [`pc_camera::PcCamera`], or a test's.
pub trait Programs {
    /// What programs take now, if any does. What was shown before is gone when
    /// they aren't the same ones any more.
    fn wanted(&mut self) -> Option<Taken>;
    /// Shows a picture: `draw` fills it in NV12.
    fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8]));
    /// Shows this English text of the tables in the window's language, under
    /// the still picture. Again every [`LOOK_EVERY`] while it holds.
    fn say(&mut self, size: usize, words: &'static str);
    /// Shows the still picture.
    fn clear(&mut self);
}

/// What the window shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub status: Status,
    /// Why programs don't have the camera now.
    pub problem: Option<Problem>,
    /// The program that wants it.
    pub program: Option<Program>,
    /// Another one that takes its pictures too, so that nobody sees them.
    pub other: Option<Other>,
}

enum Event {
    Came(Device, String, SendTo),
    Left(Device),
    Heard(Device, u8, Vec<u8>),
    /// The first piece of a picture waits.
    Pieces,
    Stop,
    AskAgain,
    SwitchedOn(bool),
}

/// Pieces of pictures that wait, each with when it came and its type. They
/// have a line of their own, so that Stop and everything else goes past them.
type Pieces = Arc<Mutex<VecDeque<(Device, Instant, u8, Vec<u8>)>>>;

/// The running camera service. It ends when the last of these is gone.
#[derive(Clone)]
pub struct Camera {
    events: Sender<Event>,
    pieces: Pieces,
    shown: Arc<Mutex<Shown>>,
    only_deck: Arc<AtomicBool>,
}

impl Camera {
    /// `make` makes the camera for programs, or with `false` takes it out of
    /// their lists. It runs on the service's thread. `is_on` is the switch in
    /// Settings.
    pub fn start<P: Programs + 'static>(
        is_on: bool,
        make: impl FnMut(bool) -> Result<Option<P>, Problem> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (events, inbox) = channel();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let pieces = Pieces::default();
        let only_deck = Arc::new(AtomicBool::new(false));
        let camera = Self {
            events,
            pieces: pieces.clone(),
            shown: shown.clone(),
            only_deck: only_deck.clone(),
        };
        std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || Service::new(is_on, make, pieces, shown, only_deck).run(&inbox))?;
        Ok(camera)
    }

    #[cfg(target_os = "linux")]
    pub fn on_linux(enabled: bool) -> std::io::Result<Self> {
        Self::start(enabled, linux::make)
    }

    /// The camera for the programs on this PC.
    #[cfg(windows)]
    pub fn on_this_pc(settings: &SettingsFile) -> std::io::Result<Self> {
        Self::as_left(settings, pc_camera::make)
    }

    /// With the switch as it was left.
    #[cfg(any(windows, test))]
    fn as_left<P: Programs + 'static>(
        settings: &SettingsFile,
        make: impl FnMut(bool) -> Result<Option<P>, Problem> + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::start(settings.camera_for_calls, make)
    }

    /// A device that can be a camera connected, over a private connection, or
    /// has a new one in place of its last.
    pub fn came(&self, device: Device, name: String, send: SendTo) {
        self.tell(Event::Came(device, name, send));
    }

    /// The connected device shows only its buttons, or the PC's screen too.
    /// For the log.
    pub fn is_with_only_deck(&self, only: bool) {
        self.only_deck.store(only, Ordering::Relaxed);
    }

    pub fn left(&self, device: Device) {
        self.tell(Event::Left(device));
    }

    /// The body of a record from this device, with its inner type.
    pub fn heard(&self, device: Device, kind: u8, body: &[u8]) {
        if !matches!(kind, PIECE | SPARE) {
            return self.tell(Event::Heard(device, kind, body.to_vec()));
        }
        let mut pieces = lock(&self.pieces);
        if pieces.len() < MOST_WAITING {
            pieces.push_back((device, Instant::now(), kind, body.to_vec()));
        }
        if pieces.len() == 1 {
            self.tell(Event::Pieces);
        }
    }

    /// The person stops the camera on this PC.
    pub fn stop(&self) {
        self.tell(Event::Stop);
    }

    /// The person wants to be asked on the devices again.
    pub fn ask_again(&self) {
        self.tell(Event::AskAgain);
    }

    /// The switch in Settings. While it is off, no program sees the camera.
    pub fn switch(&self, on: bool) {
        self.tell(Event::SwitchedOn(on));
    }

    pub fn shown(&self) -> Shown {
        lock(&self.shown).clone()
    }

    fn tell(&self, event: Event) {
        // The thread is gone when this PC can't have the camera.
        let _ = self.events.send(event);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Which programs take pictures now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takers {
    /// Only those that may see the camera of the wish, or none.
    LetIn,
    /// Another one, too.
    Both,
    /// Only others, for which there is no wish yet.
    Others,
}

struct Service<P, M> {
    make: M,
    is_on: bool,
    /// Whether the programs' lists are as the switch says.
    is_made: bool,
    make_at: Instant,
    programs: Option<P>,
    problem: Option<Problem>,
    shown: Arc<Mutex<Shown>>,
    only_deck: Arc<AtomicBool>,

    pieces: Pieces,
    wishes: Wishes,
    devices: BTreeMap<Device, SendTo>,
    /// Since when and until when each program took pictures, by its id.
    taking: BTreeMap<String, (Instant, Instant)>,
    takers: Takers,
    look_at: Instant,
    /// The program's picture says something.
    says: bool,
    tell_at: Instant,
    /// How often to tell it again soon.
    tell_soon: u32,
    tell_until: Option<Instant>,

    /// The device whose camera is on, and what takes its pictures in.
    on: Option<Device>,
    receiver: Option<Receiver>,
    /// When the camera was turned on or a program got its picture last.
    picture_at: Instant,
    /// For how long there was none since, while this app ran.
    dark_for: Duration,
    tick_at: Instant,
    pace: pacing::Pacer,
    decoding: Video,
    picture: Video,
    fit: Fit,
}

impl<P: Programs, M: FnMut(bool) -> Result<Option<P>, Problem>> Service<P, M> {
    fn new(
        is_on: bool,
        make: M,
        pieces: Pieces,
        shown: Arc<Mutex<Shown>>,
        only_deck: Arc<AtomicBool>,
    ) -> Self {
        let now = Instant::now();
        Self {
            make,
            is_on,
            is_made: false,
            make_at: now,
            programs: None,
            problem: None,
            shown,
            only_deck,
            pieces,
            wishes: Wishes::new(),
            devices: BTreeMap::new(),
            taking: BTreeMap::new(),
            takers: Takers::LetIn,
            look_at: now,
            says: false,
            tell_at: now,
            tell_soon: 0,
            tell_until: None,
            on: None,
            receiver: None,
            picture_at: now,
            dark_for: Duration::ZERO,
            tick_at: now,
            pace: pacing::Pacer::default(),
            decoding: Video::empty(),
            picture: Video::empty(),
            fit: Fit::default(),
        }
    }

    fn run(mut self, inbox: &Inbox<Event>) {
        loop {
            let now = Instant::now();
            if !self.is_made && now >= self.make_at && !self.make(now) {
                return;
            }
            if now >= self.look_at {
                self.look_at = now + LOOK_EVERY;
                self.look(now);
            }
            if now >= self.tell_at {
                self.tell_devices(now);
            }
            if self.on.is_some() && now >= self.tick_at {
                // While this app stands still the pictures wait, so that time
                // hardly counts.
                let late = now.duration_since(self.tick_at);
                self.dark_for += TICK + late.min(OVERDUE);
                self.tick_at = now + TICK;
                // What still waits here came in time.
                let at = lock(&self.pieces)
                    .front()
                    .map_or(now, |(_, came, ..)| *came);
                self.receive(at, |receiver, picture| receiver.tick(at, picture));
                if self.dark_for >= NO_PICTURE_FOR {
                    self.wishes.gave_no_picture();
                    self.changed(now);
                }
            }
            // One piece at a time, and only when nothing else waits.
            match inbox.try_recv() {
                Ok(event) => {
                    self.on(event, Instant::now());
                    continue;
                }
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) => {}
            }
            // Stop and permission changes above take priority over a queued
            // picture. Never sleep in the decoder or on the network thread.
            if self.pace.take(Instant::now()) {
                self.present();
                continue;
            }
            let piece = lock(&self.pieces).pop_front();
            if let Some((device, came, kind, body)) = piece {
                self.piece(device, came, kind, &body);
                continue;
            }
            let mut next = self.look_at.min(self.tell_at);
            if self.on.is_some() {
                next = next.min(self.tick_at);
            }
            if let Some(due) = self.pace.due {
                next = next.min(due);
                // On Windows a channel timeout can take a whole 15.6 ms
                // clock tick. Sleep on the thread's high-resolution timer
                // only with an early picture and no work queued. Recheck
                // control events and repairs at least every TICK.
                #[cfg(windows)]
                {
                    let remaining = next.saturating_duration_since(Instant::now());
                    if !remaining.is_zero() {
                        std::thread::sleep(remaining.min(TICK));
                    }
                    continue;
                }
            }
            match inbox.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(event) => self.on(event, Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        if let Some(programs) = &mut self.programs {
            programs.clear();
        }
    }

    /// False when this PC can't have the camera at all.
    fn make(&mut self, now: Instant) -> bool {
        self.make_at = now + TRY_AGAIN;
        let problem = match (self.make)(self.is_on) {
            Ok(programs) => {
                info!(on = self.is_on, "The camera for programs on this PC");
                self.programs = programs;
                self.is_made = true;
                None
            }
            Err(problem) => Some(problem),
        };
        let never = matches!(problem, Some(Problem::NotHere | Problem::Arm));
        // Nobody who switched the camera off misses it.
        let problem = problem.filter(|_| self.is_on || never);
        if problem != self.problem {
            if let Some(problem) = problem {
                info!(?problem, "Programs on this PC can't use the camera");
            }
            self.problem = problem;
            self.publish();
        }
        !never
    }

    /// Whether programs want the camera. A yes is for one program: while
    /// another one takes pictures, there are none, and it is asked about once
    /// it took them for a while.
    fn look(&mut self, now: Instant) {
        let taken = self.programs.as_mut().and_then(P::wanted);
        let mut changed = false;
        if let Some(Taken { size, at, programs }) = &taken {
            for program in programs {
                let taking = self.taking.entry(program.id.clone());
                let (since, until) = taking.or_insert((*at, *at));
                if at.duration_since(*until) >= STEADY {
                    *since = *at;
                }
                *until = *at;
            }
            changed = self.wishes.taken(*size, programs, |program| {
                let (since, until) = self.taking[&program.id];
                until.duration_since(since) >= ASK_AFTER
            });
        }
        self.taking
            .retain(|_, (_, until)| now.duration_since(*until) < LET_GO_AFTER);
        let ended = self
            .wishes
            .keep(|program| self.taking.contains_key(&program.id));

        let let_in = |program: &Program| self.wishes.is_let_in(program);
        let programs = taken.map(|taken| taken.programs).unwrap_or_default();
        self.takers = if programs.iter().all(let_in) {
            Takers::LetIn
        } else if programs.iter().any(let_in) {
            Takers::Both
        } else {
            Takers::Others
        };
        if self.takers != Takers::LetIn {
            self.pace = pacing::Pacer::default();
        }
        if changed || ended {
            self.changed(now);
        }
        self.say();
    }

    /// Says in the program's picture why there is no camera, and what the
    /// person can do.
    fn say(&mut self) {
        let other = self.wishes.other();
        let words = match (self.wishes.status(), self.takers) {
            // Nobody asked about these yet.
            (_, Takers::Others) => None,
            (Status::NoDevice, _) => Some(NOBODY_THERE),
            (Status::Asking, _) => Some(ASKING),
            (Status::Off | Status::NoPicture { .. }, _) => Some(OFF),
            (Status::SwitchedOff { .. } | Status::NotAllowed { .. }, _) => Some(SWITCHED_OFF),
            (Status::On { .. }, Takers::Both) => other.map(|other| match other.is_refused {
                true => OTHER_STAYS,
                false => OTHER_ASKS,
            }),
            (Status::Idle | Status::On { .. }, _) => None,
        };
        let Some(programs) = &mut self.programs else {
            return;
        };
        let said = std::mem::replace(&mut self.says, words.is_some());
        match (self.wishes.size(), words) {
            (Some(size), Some(words)) => programs.say(size, words),
            _ if said => programs.clear(),
            _ => {}
        }
    }

    fn on(&mut self, event: Event, now: Instant) {
        match event {
            Event::Heard(device, STATE, body) => {
                let Ok(state) = State::read(&body) else {
                    return;
                };
                if self.wishes.answered(device, state) {
                    self.changed(now);
                } else {
                    self.publish();
                }
            }
            Event::Heard(..) | Event::Pieces => {}
            Event::Came(device, name, send) => {
                // Or it has a new connection. What it said still counts.
                if self.devices.insert(device, send).is_none() {
                    self.wishes.came(device, name);
                }
                self.changed(now);
            }
            Event::Left(device) => {
                self.devices.remove(&device);
                self.wishes.left(device);
                self.changed(now);
            }
            Event::Stop => {
                self.wishes.stop();
                self.changed(now);
            }
            Event::AskAgain => {
                self.wishes.ask_again();
                self.changed(now);
            }
            Event::SwitchedOn(on) if on != self.is_on => {
                (self.is_on, self.is_made, self.make_at) = (on, false, now);
                self.taking.clear();
                self.takers = Takers::LetIn;
                self.wishes.end();
                self.changed(now);
                if let Some(mut programs) = self.programs.take() {
                    programs.clear();
                }
            }
            Event::SwitchedOn(_) => {}
        }
    }

    fn piece(&mut self, device: Device, came: Instant, kind: u8, body: &[u8]) {
        let Some(receiver) = self.receiver.as_mut().filter(|_| self.on == Some(device)) else {
            return;
        };
        if came.elapsed() >= TOO_FAR_BEHIND {
            self.pace = pacing::Pacer::default();
            let mut pieces = lock(&self.pieces);
            receiver.start_over(pieces.len() as u32 + 1);
            pieces.clear();
            return;
        }
        self.receive(came, |receiver, picture| {
            receiver.piece(kind, body, came, picture)
        });
    }

    /// Follows the wishes: takes the pictures of the one that said yes, or
    /// nobody's, and tells every device at once.
    fn changed(&mut self, now: Instant) {
        self.pace = pacing::Pacer::default();
        let camera = self.wishes.camera();
        let on = camera.map(|(device, _)| device);
        if on != self.on {
            self.log_end();
            self.on = on;
            #[cfg(windows)]
            lock(&DELIVERY).clear();
            self.receiver = camera.and_then(|(_, epoch)| {
                Receiver::new(epoch, now)
                    .inspect_err(|error| warn!(%error, "The camera's pictures can't be decoded"))
                    .ok()
            });
            (self.picture_at, self.dark_for) = (now, Duration::ZERO);
            // Nor does the last picture stay in this app's memory.
            self.decoding = Video::empty();
            self.picture = Video::empty();
            self.fit = Fit::default();
            self.says = false;
            if let Some(programs) = &mut self.programs {
                programs.clear();
            }
        }
        let wanted = self.wishes.size().is_some();
        self.tell_until = (!wanted).then(|| now + TELL_END_FOR);
        self.tell_soon = TELL_AGAIN.0;
        self.tell_devices(now);
        self.publish();
    }

    /// Says how far the pictures of the camera came that ends now. Only
    /// numbers: whose it was and which program had it stay out of the log.
    fn log_end(&self) {
        let Some(receiver) = &self.receiver else {
            return;
        };
        let Counts {
            pieces,
            complete,
            decoded,
            failed,
        } = receiver.counts();
        let (width, height) = (self.picture.width(), self.picture.height());
        let epoch = receiver.epoch();
        let only_deck = self.only_deck.load(Ordering::Relaxed);
        let none_for = self.dark_for;
        // The device says so, or this PC waited in vain.
        if matches!(self.wishes.status(), Status::NoPicture { .. }) {
            warn!(
                pieces,
                complete,
                decoded,
                failed,
                width,
                height,
                epoch,
                only_deck,
                ?none_for,
                "The camera gave no picture, so it is off"
            );
        } else {
            info!(
                pieces,
                complete,
                decoded,
                failed,
                width,
                height,
                epoch,
                only_deck,
                ?none_for,
                "The camera is off"
            );
        }
    }

    fn tell_devices(&mut self, now: Instant) {
        let again = self.tell_soon > 0;
        self.tell_soon = self.tell_soon.saturating_sub(1);
        self.tell_at = now + if again { TELL_AGAIN.1 } else { TELL_EVERY };
        if self.tell_until.is_some_and(|until| now >= until) {
            return;
        }
        for (device, send) in &self.devices {
            send(WANTED, &self.wishes.wanted(*device).write());
        }
    }

    /// Schedule only complete pictures. Repairs and feedback go out immediately.
    fn receive(&mut self, at: Instant, step: impl FnOnce(&mut Receiver, &mut Video) -> bool) {
        let Some(receiver) = &mut self.receiver else {
            return;
        };
        let epoch = receiver.epoch();
        let shown = step(receiver, &mut self.decoding);
        if receiver.epoch() != epoch {
            self.pace = pacing::Pacer::default();
        }
        if let Some(send) = self.on.and_then(|device| self.devices.get(&device)) {
            for (kind, body) in receiver.messages() {
                send(kind, &body);
            }
        }
        if !shown || self.wishes.size().is_none() || self.programs.is_none() {
            return;
        };
        if at.elapsed() >= OVERDUE && self.picture_at.elapsed() < OVERDUE {
            return;
        }
        (self.picture_at, self.dark_for) = (Instant::now(), Duration::ZERO);
        std::mem::swap(&mut self.picture, &mut self.decoding);
        if self.takers == Takers::LetIn {
            self.pace.ready(self.picture_at);
        }
    }

    fn present(&mut self) {
        let (Some(size), Some(programs)) = (self.wishes.size(), &mut self.programs) else {
            return;
        };
        // Re-check consent at publication, including after a stalled worker.
        if self.takers != Takers::LetIn || self.on.is_none() || self.picture_at.elapsed() >= OVERDUE
        {
            return;
        }
        let (picture, fit) = (&self.picture, &mut self.fit);
        programs.show(size, &mut |to| {
            if let Err(error) = fit.draw(picture, SIZES[size], to) {
                warn!(%error, "A picture of the camera could not be drawn");
            } else {
                #[cfg(windows)]
                note_delivery(Instant::now(), size);
            }
        });
    }

    fn publish(&self) {
        let shown = Shown {
            status: self.wishes.status(),
            problem: self.problem,
            program: self.wishes.program().cloned(),
            other: self.wishes.other().cloned(),
        };
        *lock(&self.shown) = shown;
    }
}

#[cfg(test)]
mod tests;
