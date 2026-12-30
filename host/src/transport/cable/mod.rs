//! The iPad on the cable without Apple Devices.
//!
//! Windows shows the iPad's second interface, the one apps are reached
//! through, only while a certain event exists ([`undocumented`]). Apple
//! Devices makes that event while it is open. With it closed we hold the
//! event ourselves and speak to the iPad directly ([`mux`]). [`way`] decides
//! who gets the iPad; a thread of its own does what it says. When our way
//! doesn't work, Apple Devices is the fallback, installed on request
//! ([`store`]).

// On a Mac the system reaches the iPad by itself; only the tests run this.
#![cfg_attr(not(any(windows, test)), allow(dead_code))]

mod interface;
mod known;
pub mod mux;
#[cfg(test)]
mod stand_in;
#[cfg(any(windows, test))]
mod store;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(windows)]
mod undocumented;
pub mod way;
#[cfg(windows)]
mod windows;

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use tokio::sync::Notify;
use tracing::{info, warn};

use super::usbmuxd::{BoxedTunnel, Error, APP_PORT};
use known::Known;
use mux::{Mux, Pipe};
pub use way::Wish;
use way::{Act, NotInstalled, Order, Plugged, Say, Service, Told, Trouble, Ways};

/// How long the iPad may take to answer once its interface is open.
const ANSWERS: Duration = Duration::from_secs(3);
/// How long its app may take to take the call.
const TAKES_CALL: Duration = Duration::from_secs(2);
/// Between two looks: while something is about to change, and otherwise.
const SOON: Duration = Duration::from_millis(250);
const CALM: Duration = Duration::from_secs(1);
/// The numbers of our own cables, far away from those Apple's service gives.
const FIRST_NUMBER: u32 = 0x4000_0000;

/// What installing something from the Microsoft Store agrees to: the terms of
/// a transaction, of the licence, and a warning about seizures. The Store has
/// the same three for every free app.
pub const STORE_TERMS: [&str; 3] = [
    "https://aka.ms/microsoft-store-terms-of-transaction",
    "https://aka.ms/microsoft-store-license",
    "https://aka.ms/microsoft-store-seizure-warning",
];

/// What there is to say, and how far an installation is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub say: Say,
    pub told: Told,
    pub progress: Progress,
    /// Apple Devices is on this PC.
    pub apple_devices: bool,
    /// An iPad on a cable is being connected.
    pub trying: bool,
    /// All of this is about an iPhone.
    pub iphone: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Progress {
    #[default]
    Starting,
    /// Of the download, from 0 to 1.
    Getting(f32),
    Installing,
}

type OpenPipe = Arc<dyn Fn(&str) -> io::Result<Arc<dyn Pipe>> + Send + Sync>;

/// This PC, or a stand-in for one.
trait Pc: Send {
    fn plugged(&mut self) -> Vec<Plugged>;
    fn hold(&mut self) -> io::Result<()>;
    fn let_go(&mut self);
    /// Opens the interface at a path. Runs on a thread of its own, because
    /// a driver may never answer.
    fn open(&self) -> OpenPipe;
    fn start_service(&mut self);
    fn leave_service(&mut self);
    fn open_app(&mut self);
    fn apple_devices(&mut self) -> bool;
    /// Whether somebody has just signed in and Apple's service comes up by
    /// itself.
    fn service_comes(&mut self) -> bool;
    /// Our way is about to take an iPad: somebody may look whether it has
    /// been turned off for everyone.
    fn ask_for_settings(&mut self);
    /// Installs Apple Devices, on a thread of its own, until `install` says
    /// to stop.
    fn install(&mut self, install: Install);
}

/// An installation that runs.
#[derive(Clone)]
pub struct Install(Arc<InstallState>);

struct InstallState {
    progress: Mutex<Progress>,
    stop: AtomicBool,
    done: mpsc::Sender<News>,
}

impl Install {
    fn new(done: mpsc::Sender<News>) -> Self {
        Self(Arc::new(InstallState {
            progress: Mutex::default(),
            stop: false.into(),
            done,
        }))
    }

    fn progress(&self, progress: Progress) {
        *self.0.progress.lock() = progress;
    }

    fn stopped(&self) -> bool {
        self.0.stop.load(Ordering::Relaxed)
    }

    fn done(&self, result: Result<(), NotInstalled>) {
        let _ = self.0.done.send(News::Installed(result));
    }
}

/// What comes back from the threads the runner starts.
enum News {
    /// With the number of the try, because an answer may come after the iPad
    /// was plugged in again.
    Opened(String, u64, io::Result<Mux>),
    Closed(String, u64),
    Installed(Result<(), NotInstalled>),
}

/// The cables that go our own way, and the thread that looks after them.
pub struct Cable {
    state: Mutex<State>,
    /// The thread has something to look at.
    wake: Condvar,
    /// An iPad came or went our way.
    changed: Notify,
    /// Our way isn't turned off for everyone.
    on: AtomicBool,
}

#[derive(Default)]
struct State {
    service: Service,
    /// The iPads with tunnels through it.
    tunnels: HashSet<String>,
    wish: Wish,
    orders: Vec<Order>,
    /// Our app has answered on these.
    answered: Vec<String>,
    forget: bool,
    woken: bool,
    /// By our number.
    own: HashMap<u32, Own>,
    here: HashMap<String, u64>,
    // When Windows last saw each plug disappear. A service poll can finish
    // much later, even on the other side of the tunnel closing.
    removed: HashMap<u64, Instant>,
    iphones: HashMap<String, bool>,
}

struct Own {
    key: String,
    mux: Arc<Mux>,
}

static CABLE: OnceLock<Arc<Cable>> = OnceLock::new();
/// Our own way was turned off for everyone since the app started.
static TURNED_OFF: AtomicBool = AtomicBool::new(false);

#[cfg(any(test, debug_assertions))]
thread_local! {
    /// Tests: the cable of the thread that runs one.
    static FOR_TEST: std::cell::RefCell<Option<Arc<Cable>>> = const { std::cell::RefCell::new(None) };
}

/// The cable of this PC, if it is looked after yet.
fn this() -> Option<Arc<Cable>> {
    #[cfg(any(test, debug_assertions))]
    if let Some(cable) = FOR_TEST.with_borrow(Clone::clone) {
        return Some(cable);
    }
    CABLE.get().cloned()
}

/// Our own way, on a PC that has one. Its thread starts with the first call.
pub fn start() -> Option<&'static Arc<Cable>> {
    #[cfg(windows)]
    {
        let start = || {
            let own = crate::remote_config::current().cable_without_apple_devices();
            let show = |view| crate::stats::PIPELINE_STATS.lock().cable = view;
            let file = |dir: std::path::PathBuf| dir.join("cable.json");
            let known = Known::load(crate::settings::app_data_dir().map(file));
            Cable::start(windows::ThisPc::default(), own, known, show)
        };
        let cable = CABLE.get_or_init(start);
        if TURNED_OFF.load(Ordering::SeqCst) {
            cable.turn_off();
        }
        Some(cable)
    }
    #[cfg(not(windows))]
    None
}

/// Whether this PC can reach an iPad on the cable without Apple Devices.
pub fn without_apple_devices() -> bool {
    this().is_some_and(|cable| cable.is_on())
}

/// Our own way is turned off for everyone, while the app runs: from now on no
/// iPad goes it. One that does stays until its cable ends. It is back with
/// the next start of the app, if it is on again then.
pub fn turn_off() {
    TURNED_OFF.store(true, Ordering::SeqCst);
    if let Some(cable) = this() {
        cable.turn_off();
    }
}

/// The user's answer in the window.
pub fn order(order: Order) {
    info!(?order, "Asked about the cable");
    if let Some(cable) = this() {
        cable.state.lock().orders.push(order);
        cable.wake();
    }
}

/// Who wants the cable now. To be told whenever that may have changed.
pub fn wish(wish: Wish) {
    if let Some(cable) = this() {
        cable.wish(wish);
    }
}

/// Our app has answered on the iPad whose cable is kept by `key`: from now on
/// it goes our own way without being asked.
pub fn answered(key: &str) {
    if let Some(cable) = this() {
        cable.answered(key);
    }
}

/// No iPad is known any more. One that is here stays until it is unplugged.
pub fn forget() {
    if let Some(cable) = this() {
        let mut state = cable.state.lock();
        state.forget = true;
        state.answered.clear();
        drop(state);
        cable.wake();
    }
}

/// What a cable is kept by: the iPad's serial number as Windows and Apple's
/// service both have it, but for the dash and the case.
pub fn key(serial: &str) -> String {
    serial.replace('-', "").to_ascii_lowercase()
}

#[cfg(any(test, debug_assertions))]
#[doc(hidden)]
impl Cable {
    /// Tests: a cable nobody looks after, which this thread takes for the
    /// one of the PC.
    pub fn for_test() -> Arc<Self> {
        let cable = Arc::new(Self::new(true));
        cable.is_this_thread_s();
        cable
    }

    fn is_this_thread_s(self: &Arc<Self>) {
        FOR_TEST.set(Some(Arc::clone(self)));
    }

    /// Tests: who wants the cable, and whether all iPads are to be forgotten.
    pub fn heard(&self) -> (Wish, bool) {
        let state = self.state.lock();
        (state.wish, state.forget)
    }
}

impl Cable {
    fn new(on: bool) -> Self {
        Self {
            state: Mutex::default(),
            wake: Condvar::new(),
            changed: Notify::new(),
            on: on.into(),
        }
    }

    fn turn_off(&self) {
        if self.on.swap(false, Ordering::SeqCst) {
            info!("Our own way over the cable was turned off");
            self.wake();
        }
    }

    /// `show` gets what there is to say, whenever that changes.
    fn start(
        pc: impl Pc + 'static,
        own: bool,
        known: Known,
        show: impl Fn(View) + Send + 'static,
    ) -> Arc<Self> {
        let cable = Arc::new(Self::new(own));
        let runner = Runner::new(Arc::clone(&cable), pc, known, show);
        let started = std::thread::Builder::new()
            .name("cable".into())
            .spawn(move || runner.run());
        if let Err(error) = started {
            warn!(%error, "Can't look after the cable");
        }
        cable
    }

    fn wake(&self) {
        self.state.lock().woken = true;
        self.wake.notify_all();
    }

    /// What Apple's service said last: the iPads it lists, or that it isn't
    /// there.
    pub fn service(&self, listed: Option<HashSet<String>>) {
        let service = listed.map_or(Service::Away, Service::Lists);
        let mut state = self.state.lock();
        if state.service != service {
            state.service = service;
            drop(state);
            self.wake();
        }
    }

    /// Our own way isn't turned off, so an iPad goes it once Apple's service
    /// has been gone for [`way::SERVICE_GONE`].
    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// The iPads with tunnels through Apple's service, after its last answer.
    /// None of them goes our own way before these are closed.
    pub fn tunnels(&self, tunnels: HashSet<String>) {
        let mut state = self.state.lock();
        if state.tunnels != tunnels {
            state.tunnels = tunnels;
            drop(state);
            self.wake();
        }
    }

    fn wish(&self, wish: Wish) {
        let mut state = self.state.lock();
        if state.wish != wish {
            state.wish = wish;
            drop(state);
            self.wake();
        }
    }

    fn answered(&self, key: &str) {
        self.state.lock().answered.push(key.into());
        self.wake();
    }

    /// The iPads that go our own way, by number, with what their cables are
    /// kept by.
    pub fn own(&self) -> HashMap<u32, String> {
        let state = self.state.lock();
        let own = state.own.iter();
        own.map(|(number, own)| (*number, own.key.clone()))
            .collect()
    }

    /// Every iPad Windows sees on a cable, however it is reached, with a
    /// number that changes when somebody plugs it in again.
    pub fn here(&self) -> HashMap<String, u64> {
        self.state.lock().here.clone()
    }

    pub(super) fn recent_removals(&self) -> HashMap<u64, Instant> {
        self.state.lock().removed.clone()
    }

    /// The iPhones among them, and whether our app has answered on each. The
    /// others may only charge.
    pub fn iphones(&self) -> HashMap<String, bool> {
        self.state.lock().iphones.clone()
    }

    /// Returns when an iPad has come or gone our way.
    pub async fn changed(&self) {
        self.changed.notified().await;
    }

    /// Calls the app on the iPad with this number.
    pub async fn connect(&self, number: u32) -> Result<BoxedTunnel, Error> {
        let mux = {
            let state = self.state.lock();
            state.own.get(&number).map(|own| Arc::clone(&own.mux))
        };
        let Some(mux) = mux else {
            let away = io::Error::new(io::ErrorKind::NotConnected, "the cable is out");
            return Err(Error::Io(away));
        };
        match tokio::time::timeout(TAKES_CALL, mux.connect(APP_PORT)).await {
            Ok(stream) => Ok(Box::new(stream?)),
            Err(_) => {
                let late = io::Error::new(io::ErrorKind::TimedOut, "the app doesn't answer");
                Err(Error::Io(late))
            }
        }
    }
}

struct Runner<P> {
    cable: Arc<Cable>,
    pc: P,
    ways: Ways,
    since: Instant,
    news: (mpsc::Sender<News>, mpsc::Receiver<News>),
    tries: u64,
    /// A driver that doesn't answer keeps its thread, and no second one
    /// starts for the same iPad while its cable is in. By the number of the
    /// try, with the time it began.
    opening: HashMap<String, (u64, Duration)>,
    /// The same for the closing: until it is done the old connection may take
    /// the answers of the next.
    closing: HashMap<String, (u64, Duration)>,
    /// Of the look that runs.
    now: Duration,
    /// The event can't be held, and the log says so.
    cant_hold: bool,
    known: Known,
    /// Apple's service has come up, or isn't waited for any more.
    settled: bool,
    install: Option<Install>,
    last: View,
    show: Box<dyn Fn(View) + Send>,
}

impl<P: Pc> Runner<P> {
    fn new(cable: Arc<Cable>, pc: P, known: Known, show: impl Fn(View) + Send + 'static) -> Self {
        Self {
            ways: Ways::new(cable.is_on()),
            cable,
            pc,
            since: Instant::now(),
            news: mpsc::channel(),
            tries: 0,
            opening: HashMap::new(),
            closing: HashMap::new(),
            now: Duration::ZERO,
            cant_hold: false,
            known,
            settled: false,
            install: None,
            last: View::default(),
            show: Box::new(show),
        }
    }

    fn run(mut self) {
        loop {
            self.look(self.since.elapsed());
            let pause = if self.ways.busy() { SOON } else { CALM };
            let mut state = self.cable.state.lock();
            if !state.woken {
                self.cable.wake.wait_for(&mut state, pause);
            }
            state.woken = false;
        }
    }

    fn look(&mut self, now: Duration) {
        self.now = now;
        if !self.cable.is_on() {
            self.ways.turn_off();
        }
        let mut plugged = self.pc.plugged();
        let (service, wish, orders) = self.hear(&mut plugged);
        // Whatever hangs for one that was pulled out belongs to that time.
        let here = |key: &String| plugged.iter().any(|seen| seen.key == *key);
        self.opening.retain(|key, _| here(key));
        self.closing.retain(|key, _| here(key));
        self.check();
        let service = self.settle(service, wish, !orders.is_empty());
        let mut acts = self.ways.look(now, service, wish, &plugged);
        for order in orders {
            acts.extend(self.ways.order(order));
        }
        while let Ok(news) = self.news.1.try_recv() {
            match news {
                News::Opened(key, number, result) => self.opened(key, number, result),
                News::Closed(key, number) => {
                    if self.closing.get(&key).is_some_and(|(of, _)| *of == number) {
                        self.closing.remove(&key);
                    }
                }
                News::Installed(result) => {
                    match result {
                        Ok(()) => info!("Apple Devices is installed"),
                        Err(why) => warn!(reason = why.as_str(), "Apple Devices isn't installed"),
                    }
                    self.install = None;
                    acts.extend(self.ways.installed(result));
                }
            }
        }
        for act in acts {
            self.act(act);
        }
        self.publish();
    }

    /// What the others have said since the last look, and what is known of
    /// the iPads that are here.
    fn hear(&mut self, plugged: &mut [Plugged]) -> (Service, Wish, Vec<Order>) {
        let mut state = self.cable.state.lock();
        if std::mem::take(&mut state.forget) {
            self.known.forget();
        }
        let answered = std::mem::take(&mut state.answered);
        let orders = std::mem::take(&mut state.orders);
        for seen in &mut *plugged {
            seen.tunnels = state.tunnels.contains(&seen.key);
        }
        let heard = (state.service.clone(), state.wish, orders);
        drop(state);
        for key in answered {
            self.known.add(&key);
        }
        for seen in &mut *plugged {
            seen.known = self.known.has(&seen.key);
        }
        let iphones = plugged.iter().filter(|seen| seen.iphone);
        let iphones = iphones.map(|seen| (seen.key.clone(), seen.known));
        self.cable.state.lock().iphones = iphones.collect();
        heard
    }

    /// Right after somebody has signed in, Apple's service may only be on its
    /// way: until then nobody knows whether it is there, unless they ask.
    fn settle(&mut self, service: Service, wish: Wish, asked: bool) -> Service {
        if self.settled || service == Service::Unknown {
            return service;
        }
        let person = matches!(wish, Wish::Person { .. });
        let waits = service == Service::Away && !person && !asked && self.pc.service_comes();
        if waits {
            return Service::Unknown;
        }
        self.settled = true;
        service
    }

    /// Lets go of the cables nothing goes over any more.
    fn check(&mut self) {
        let now = Instant::now();
        let mut state = self.cable.state.lock();
        let mut ended = Vec::new();
        for (number, own) in &state.own {
            own.mux.check(now);
            self.ways.mute(&own.key, own.mux.is_silent());
            if own.mux.answers() {
                self.ways.answers(&own.key);
            }
            if own.mux.dead().is_some() {
                ended.push(*number);
            }
        }
        let ended: Vec<Own> = ended.iter().filter_map(|n| state.own.remove(n)).collect();
        drop(state);
        for own in ended {
            let why = own.mux.dead().unwrap_or_default();
            info!(%why, "The cable ended");
            self.ways.ended(&own.key, self.now);
            self.close(own.key, own.mux);
            self.cable.changed.notify_one();
        }
    }

    fn opened(&mut self, key: String, number: u64, result: io::Result<Mux>) {
        if (self.opening.get(&key)).is_none_or(|(of, _)| *of != number) {
            // Its iPad was pulled out meanwhile.
            if let Ok(mux) = result {
                self.close(String::new(), Arc::new(mux));
            }
            return;
        }
        self.opening.remove(&key);
        let (mux, result) = match result {
            Ok(mux) => (Some(Arc::new(mux)), Ok(())),
            Err(error) => {
                info!(%error, "The iPad on the cable doesn't answer");
                let trouble = if mux::is_silent(&error) {
                    Trouble::Silent
                } else {
                    Trouble::Refused
                };
                (None, Err(trouble))
            }
        };
        let keep = self.ways.opened(&key, result);
        let Some(mux) = mux else {
            return;
        };
        if !keep {
            self.close(key, mux);
            return;
        }
        static NEXT: AtomicU32 = AtomicU32::new(FIRST_NUMBER);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        self.cable.state.lock().own.insert(number, Own { key, mux });
        self.cable.changed.notify_one();
    }

    /// Closes a cable on a thread of its own, because a driver may never
    /// answer that either.
    fn close(&mut self, key: String, mux: Arc<Mux>) {
        self.tries += 1;
        let number = self.tries;
        self.closing.insert(key.clone(), (number, self.now));
        let (news, cable) = (self.news.0.clone(), Arc::clone(&self.cable));
        let about = key.clone();
        let started = std::thread::Builder::new()
            .name("cable-close".into())
            .spawn(move || {
                mux.close();
                let _ = news.send(News::Closed(about, number));
                cable.wake();
            });
        if let Err(error) = started {
            warn!(%error, "Can't close the cable");
            self.closing.remove(&key);
        }
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Hold => match self.pc.hold() {
                Ok(()) => {
                    // The iPad comes up a few seconds after this.
                    self.pc.ask_for_settings();
                    info!("Holding the event that brings up the iPad's second interface");
                    self.cant_hold = false;
                }
                Err(error) => {
                    // Tried again and again, and said once.
                    if !std::mem::replace(&mut self.cant_hold, true) {
                        warn!(%error, "Can't hold the event for the iPad's second interface");
                    }
                    self.ways.cant_hold();
                }
            },
            Act::LetGo => {
                info!("Let go of the event for the iPad's second interface");
                self.pc.let_go();
            }
            Act::Open { key, path } => self.open(key, path),
            Act::Close(key) => {
                let mut state = self.cable.state.lock();
                let number = (state.own.iter())
                    .find(|(_, own)| own.key == key)
                    .map(|(number, _)| *number);
                let own = number.and_then(|number| state.own.remove(&number));
                drop(state);
                if let Some(own) = own {
                    self.close(own.key, own.mux);
                    self.cable.changed.notify_one();
                }
            }
            Act::StartService => {
                info!("Starting Apple's service for the cable");
                self.pc.start_service();
            }
            Act::LeaveService => self.pc.leave_service(),
            Act::OpenApp => {
                info!("Opening Apple Devices for the cable");
                self.pc.open_app();
            }
            Act::Install => {
                info!("Installing Apple Devices from the Microsoft Store");
                let install = Install::new(self.news.0.clone());
                self.pc.install(install.clone());
                self.install = Some(install);
            }
            Act::StopInstall => {
                if let Some(install) = self.install.take() {
                    install.0.stop.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    fn open(&mut self, key: String, path: String) {
        // The last try hasn't come back, or its end.
        let runs = [&self.opening, &self.closing].map(|which| which.get(&key));
        if let Some((_, since)) = runs.into_iter().flatten().min_by_key(|(_, since)| *since) {
            if self.now.saturating_sub(*since) < way::HANGS {
                self.ways.not_yet(&key);
            } else {
                self.ways.opened(&key, Err(Trouble::Stuck));
            }
            return;
        }
        self.tries += 1;
        let number = self.tries;
        self.opening.insert(key.clone(), (number, self.now));
        let open = self.pc.open();
        let (news, cable) = (self.news.0.clone(), Arc::clone(&self.cable));
        let about = key.clone();
        let started = std::thread::Builder::new()
            .name("cable-open".into())
            .spawn(move || {
                let result = open(&path).and_then(|pipe| Mux::start(pipe, ANSWERS));
                let _ = news.send(News::Opened(about, number, result));
                cable.wake();
            });
        if let Err(error) = started {
            let _ = self.news.0.send(News::Opened(key, number, Err(error)));
        }
    }

    fn publish(&mut self) {
        let say = self.ways.say();
        let progress = self
            .install
            .as_ref()
            .map(|install| *install.0.progress.lock());
        let view = View {
            say,
            told: self.ways.told(),
            progress: progress.unwrap_or_default(),
            // Only asked for when it is said.
            apple_devices: say != Say::Nothing && self.pc.apple_devices(),
            trying: self.ways.trying(),
            iphone: self.ways.about_iphone(),
        };
        if view.told != self.last.told {
            info!(
                usb_way = view.told.way.as_str(),
                usb_took_ms = view.told.took.as_millis() as u64,
                usb_trouble = view.told.trouble(),
                "The iPad on the cable"
            );
        }
        if view.say != self.last.say {
            info!(say = ?view.say, "The cable's state");
        }
        if view != self.last {
            (self.show)(view);
        }
        self.last = view;
        let here = self.ways.here();
        let now = Instant::now();
        let mut state = self.cable.state.lock();
        state
            .removed
            .retain(|_, at| now.saturating_duration_since(*at) < Duration::from_secs(30));
        for (key, plug) in std::mem::replace(&mut state.here, here) {
            if state.here.get(&key) != Some(&plug) {
                state.removed.insert(plug, now);
            }
        }
    }
}
