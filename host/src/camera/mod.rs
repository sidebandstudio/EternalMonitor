//! The camera of an iPad or iPhone, for the programs on this PC.
//!
//! Windows 11 only. Programs see a camera called EternalMonitor, made with
//! Windows' own virtual cameras: no driver, only the small DLL in `camera/`,
//! which Setup registers. The host hands it pictures through shared memory,
//! and learns from it when a program wants some.
//!
//! One thread does it all: it watches for a program, tells the devices, and
//! decodes the pictures of the one that said yes. Whoever carries the messages
//! hands them over with [`Camera`] and never waits.

pub mod fit;
pub mod pc_camera;
pub mod receiver;
pub mod wishes;

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{channel, Receiver as Inbox, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eternal_wire::camera::feed::SIZES;
use eternal_wire::camera::wire::{State, PIECE, STATE, WANTED};
use ffmpeg_next::frame::Video;
use tracing::{info, warn};

use fit::Fit;
use pc_camera::Problem;
use receiver::Receiver;
use wishes::{Device, Status, Wishes};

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
/// How long to go on telling that nothing is wanted.
const TELL_END_FOR: Duration = Duration::from_secs(2);
/// How soon to try again to make the camera, for example after somebody
/// switched camera access on in Windows.
const TRY_AGAIN: Duration = Duration::from_secs(10);

/// Sends one message, its type and body, to a device. Must not wait.
pub type SendTo = Box<dyn Fn(u8, &[u8]) + Send>;

/// The camera as the programs have it. [`pc_camera::PcCamera`], or a test's.
pub trait Programs {
    /// The size a program takes now, if one does.
    fn wanted(&mut self) -> Option<usize>;
    /// Shows a picture: `draw` fills it in NV12.
    fn show(&mut self, size: usize, draw: &mut dyn FnMut(&mut [u8]));
    /// Shows the still picture.
    fn clear(&mut self);
}

/// What the window shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shown {
    pub status: Status,
    /// Why programs don't have the camera now.
    pub problem: Option<Problem>,
}

enum Event {
    Came(Device, String, SendTo),
    Left(Device),
    Heard(Device, u8, Vec<u8>),
    /// The first piece of a picture waits.
    Pieces,
    Stop,
    AskAgain,
}

/// Pieces of pictures that wait, each with when it came. They have a line of
/// their own, so that Stop and everything else goes past them.
type Pieces = Arc<Mutex<VecDeque<(Device, Instant, Vec<u8>)>>>;

/// The running camera service. It ends when the last of these is gone.
#[derive(Clone)]
pub struct Camera {
    events: Sender<Event>,
    pieces: Pieces,
    shown: Arc<Mutex<Shown>>,
}

impl Camera {
    /// `open` makes the camera for programs, on the service's thread.
    pub fn start<P: Programs + 'static>(
        open: impl FnMut() -> Result<P, Problem> + Send + 'static,
    ) -> std::io::Result<Self> {
        let (events, inbox) = channel();
        let shown = Arc::new(Mutex::new(Shown::default()));
        let pieces = Pieces::default();
        let camera = Self {
            events,
            pieces: pieces.clone(),
            shown: shown.clone(),
        };
        std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || Service::new(open, pieces, shown).run(&inbox))?;
        Ok(camera)
    }

    /// A device that can be a camera connected, over a private connection.
    pub fn came(&self, device: Device, name: String, send: SendTo) {
        self.tell(Event::Came(device, name, send));
    }

    pub fn left(&self, device: Device) {
        self.tell(Event::Left(device));
    }

    /// The body of a record from this device, with its inner type.
    pub fn heard(&self, device: Device, kind: u8, body: &[u8]) {
        if kind != PIECE {
            return self.tell(Event::Heard(device, kind, body.to_vec()));
        }
        let mut pieces = lock(&self.pieces);
        if pieces.len() < MOST_WAITING {
            pieces.push_back((device, Instant::now(), body.to_vec()));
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

struct Service<P, O> {
    open: O,
    programs: Option<P>,
    open_at: Instant,
    problem: Option<Problem>,
    shown: Arc<Mutex<Shown>>,

    pieces: Pieces,
    wishes: Wishes,
    devices: BTreeMap<Device, SendTo>,
    /// When a program last took a picture.
    taken_at: Option<Instant>,
    look_at: Instant,
    tell_at: Instant,
    /// How often to tell it again soon.
    tell_soon: u32,
    tell_until: Option<Instant>,

    receiver: Option<(Device, Receiver)>,
    /// When the camera was turned on or a program got its picture last.
    picture_at: Instant,
    tick_at: Instant,
    picture: Video,
    fit: Fit,
}

impl<P: Programs, O: FnMut() -> Result<P, Problem>> Service<P, O> {
    fn new(open: O, pieces: Pieces, shown: Arc<Mutex<Shown>>) -> Self {
        let now = Instant::now();
        Self {
            open,
            programs: None,
            open_at: now,
            problem: None,
            shown,
            pieces,
            wishes: Wishes::new(),
            devices: BTreeMap::new(),
            taken_at: None,
            look_at: now,
            tell_at: now,
            tell_soon: 0,
            tell_until: None,
            receiver: None,
            picture_at: now,
            tick_at: now,
            picture: Video::empty(),
            fit: Fit::default(),
        }
    }

    fn run(mut self, inbox: &Inbox<Event>) {
        loop {
            let now = Instant::now();
            if self.programs.is_none() && now >= self.open_at && !self.open(now) {
                return;
            }
            if now >= self.look_at {
                self.look_at = now + LOOK_EVERY;
                self.look(now);
            }
            if now >= self.tell_at {
                self.tell_devices(now);
            }
            if self.receiver.is_some() && now >= self.tick_at {
                self.tick_at = now + TICK;
                // What still waits here came in time.
                let at = lock(&self.pieces).front().map_or(now, |(_, came, _)| *came);
                self.receive(at, |receiver, picture| receiver.tick(at, picture));
                if now.duration_since(self.picture_at) >= NO_PICTURE_FOR {
                    warn!("The camera gave no picture, so it is off");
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
            let piece = lock(&self.pieces).pop_front();
            if let Some((device, came, body)) = piece {
                self.piece(device, came, &body);
                continue;
            }
            let mut next = self.look_at.min(self.tell_at);
            if self.receiver.is_some() {
                next = next.min(self.tick_at);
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
    fn open(&mut self, now: Instant) -> bool {
        self.open_at = now + TRY_AGAIN;
        let problem = match (self.open)() {
            Ok(programs) => {
                info!("Programs on this PC can use the camera");
                self.programs = Some(programs);
                None
            }
            Err(problem) => Some(problem),
        };
        if problem != self.problem {
            if let Some(problem) = problem {
                info!(?problem, "Programs on this PC can't use the camera");
            }
            self.problem = problem;
            self.publish();
        }
        !matches!(problem, Some(Problem::NotHere | Problem::Arm))
    }

    /// Whether a program wants the camera.
    fn look(&mut self, now: Instant) {
        let taken = self.programs.as_mut().and_then(P::wanted);
        if taken.is_some() {
            self.taken_at = Some(now);
        }
        let holds_on = self
            .taken_at
            .is_some_and(|at| now.duration_since(at) < LET_GO_AFTER);
        if (taken.is_some() || !holds_on) && self.wishes.program_wants(taken) {
            self.changed(now);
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
                self.devices.insert(device, send);
                self.wishes.came(device, name);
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
                self.wishes.begin();
                self.changed(now);
            }
        }
    }

    fn piece(&mut self, device: Device, came: Instant, body: &[u8]) {
        let Some((from, receiver)) = &mut self.receiver else {
            return;
        };
        if *from != device {
            return;
        }
        if came.elapsed() >= TOO_FAR_BEHIND {
            let mut pieces = lock(&self.pieces);
            receiver.start_over(pieces.len() as u32 + 1);
            pieces.clear();
            return;
        }
        self.receive(came, |receiver, picture| {
            receiver.piece(body, came, picture)
        });
    }

    /// Follows the wishes: takes the pictures of the one that said yes, or
    /// nobody's, and tells every device at once.
    fn changed(&mut self, now: Instant) {
        let camera = self.wishes.camera();
        if camera.map(|(device, _)| device) != self.receiver.as_ref().map(|(device, _)| *device) {
            self.receiver = camera.and_then(|(device, epoch)| {
                let receiver = Receiver::new(epoch, now)
                    .inspect_err(|error| warn!(%error, "The camera's pictures can't be decoded"))
                    .ok()?;
                Some((device, receiver))
            });
            self.picture_at = now;
            // Nor does the last picture stay in this app's memory.
            self.picture = Video::empty();
            self.fit = Fit::default();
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

    /// Shows the picture that `step` gives at `at`, and passes on what it asks
    /// for.
    fn receive(&mut self, at: Instant, step: impl FnOnce(&mut Receiver, &mut Video) -> bool) {
        let Some((device, receiver)) = &mut self.receiver else {
            return;
        };
        let shown = step(receiver, &mut self.picture);
        if let Some(send) = self.devices.get(device) {
            for (kind, body) in receiver.messages() {
                send(kind, &body);
            }
        }
        let (Some(size), Some(programs), true) = (self.wishes.size(), &mut self.programs, shown)
        else {
            return;
        };
        if at.elapsed() >= OVERDUE && self.picture_at.elapsed() < OVERDUE {
            return;
        }
        self.picture_at = Instant::now();
        let (picture, fit) = (&self.picture, &mut self.fit);
        programs.show(size, &mut |to| {
            if let Err(error) = fit.draw(picture, SIZES[size], to) {
                warn!(%error, "A picture of the camera could not be drawn");
            }
        });
    }

    fn publish(&self) {
        let shown = Shown {
            status: self.wishes.status(),
            problem: self.problem,
        };
        *lock(&self.shown) = shown;
    }
}

#[cfg(test)]
mod tests;
