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

pub mod mux;
#[cfg(test)]
mod stand_in;
#[cfg(any(windows, test))]
mod store;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod undocumented;
pub mod way;
#[cfg(windows)]
mod windows;

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use tokio::sync::Notify;
use tracing::{info, warn};

use super::usbmuxd::{BoxedTunnel, Error, APP_PORT};
use mux::{Mux, Pipe};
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

/// What there is to say, and how far an installation is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub say: Say,
    pub told: Told,
    pub progress: Progress,
    /// Apple Devices is on this PC.
    pub apple_devices: bool,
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
    /// Installs Apple Devices, on a thread of its own, until `install` says
    /// to stop.
    fn install(&mut self, install: Install);
}

/// An installation that runs.
#[derive(Clone)]
pub struct Install(Arc<InstallState>);

struct InstallState {
    progress: Mutex<Progress>,
    stop: std::sync::atomic::AtomicBool,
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
    Opened(String, io::Result<Mux>),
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
    on: bool,
}

#[derive(Default)]
struct State {
    service: Service,
    orders: Vec<Order>,
    woken: bool,
    /// By our number.
    own: HashMap<u32, Own>,
    here: HashSet<String>,
}

struct Own {
    key: String,
    mux: Arc<Mux>,
}

static CABLE: OnceLock<Arc<Cable>> = OnceLock::new();

/// Our own way, on a PC that has one. Its thread starts with the first call.
pub fn start() -> Option<&'static Arc<Cable>> {
    #[cfg(windows)]
    {
        let start = || {
            let own = crate::remote_config::current().cable_without_apple_devices();
            let show = |view| crate::stats::PIPELINE_STATS.lock().cable = view;
            Cable::start(windows::ThisPc::default(), own, show)
        };
        Some(CABLE.get_or_init(start))
    }
    #[cfg(not(windows))]
    None
}

/// Whether this PC can reach an iPad on the cable without Apple Devices.
pub fn without_apple_devices() -> bool {
    CABLE.get().is_some_and(|cable| cable.on)
}

/// The user's answer in the window.
pub fn order(order: Order) {
    info!(?order, "Asked about the cable");
    if let Some(cable) = CABLE.get() {
        cable.state.lock().orders.push(order);
        cable.wake();
    }
}

/// What a cable is kept by: the iPad's serial number as Windows and Apple's
/// service both have it, but for the dash and the case.
pub fn key(serial: &str) -> String {
    serial.replace('-', "").to_ascii_lowercase()
}

impl Cable {
    /// `show` gets what there is to say, whenever that changes.
    fn start(pc: impl Pc + 'static, own: bool, show: impl Fn(View) + Send + 'static) -> Arc<Self> {
        let cable = Arc::new(Self {
            state: Mutex::default(),
            wake: Condvar::new(),
            changed: Notify::new(),
            on: own,
        });
        let runner = Runner {
            cable: Arc::clone(&cable),
            pc,
            ways: Ways::new(own),
            since: Instant::now(),
            news: mpsc::channel(),
            opening: HashSet::new(),
            install: None,
            last: View::default(),
            show: Box::new(show),
        };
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

    /// The iPads that go our own way, by number, with what their cables are
    /// kept by.
    pub fn own(&self) -> HashMap<u32, String> {
        let state = self.state.lock();
        let own = state.own.iter();
        own.map(|(number, own)| (*number, own.key.clone()))
            .collect()
    }

    /// Every iPad Windows sees on a cable, however it is reached.
    pub fn here(&self) -> HashSet<String> {
        self.state.lock().here.clone()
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
    /// A driver that doesn't answer keeps its thread, and no second one
    /// starts for the same iPad.
    opening: HashSet<String>,
    install: Option<Install>,
    last: View,
    show: Box<dyn Fn(View) + Send>,
}

impl<P: Pc> Runner<P> {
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
        let plugged = self.pc.plugged();
        let (service, orders) = {
            let mut state = self.cable.state.lock();
            (state.service.clone(), std::mem::take(&mut state.orders))
        };
        self.ended();
        let mut acts = self.ways.look(now, service, &plugged);
        for order in orders {
            acts.extend(self.ways.order(order));
        }
        while let Ok(news) = self.news.1.try_recv() {
            match news {
                News::Opened(key, result) => acts.extend(self.opened(key, result)),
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
        self.publish(&plugged);
    }

    /// Lets go of the cables nothing goes over any more.
    fn ended(&mut self) {
        let mut state = self.cable.state.lock();
        let ended: Vec<u32> = (state.own.iter())
            .filter(|(_, own)| own.mux.dead().is_some())
            .map(|(number, _)| *number)
            .collect();
        let ended: Vec<Own> = ended.iter().filter_map(|n| state.own.remove(n)).collect();
        drop(state);
        for own in ended {
            let why = own.mux.dead().unwrap_or_default();
            info!(%why, "The cable ended");
            own.mux.close();
            self.ways.ended(&own.key);
            self.cable.changed.notify_one();
        }
    }

    fn opened(&mut self, key: String, result: io::Result<Mux>) -> Option<Act> {
        self.opening.remove(&key);
        let (mux, result) = match result {
            Ok(mux) => (Some(mux), Ok(())),
            Err(error) => {
                let silent = error.kind() == io::ErrorKind::TimedOut;
                info!(%error, "The iPad on the cable doesn't answer");
                let trouble = if silent {
                    Trouble::Silent
                } else {
                    Trouble::Refused
                };
                (None, Err(trouble))
            }
        };
        // Dropping it lets go of the interface.
        let keep = self.ways.opened(&key, result);
        let mux = mux.filter(|_| keep)?;
        static NEXT: AtomicU32 = AtomicU32::new(FIRST_NUMBER);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let mux = Arc::new(mux);
        self.cable.state.lock().own.insert(number, Own { key, mux });
        self.cable.changed.notify_one();
        None
    }

    fn act(&mut self, act: Act) {
        match act {
            Act::Hold => match self.pc.hold() {
                Ok(()) => info!("Holding the event that brings up the iPad's second interface"),
                Err(error) => {
                    warn!(%error, "Can't hold the event for the iPad's second interface");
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
                    own.mux.close();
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
        if !self.opening.insert(key.clone()) {
            // The last try hasn't come back.
            self.ways.opened(&key, Err(Trouble::Refused));
            return;
        }
        let open = self.pc.open();
        let (news, cable) = (self.news.0.clone(), Arc::clone(&self.cable));
        let about = key.clone();
        let started = std::thread::Builder::new()
            .name("cable-open".into())
            .spawn(move || {
                let result = open(&path).and_then(|pipe| Mux::start(pipe, ANSWERS));
                let _ = news.send(News::Opened(about, result));
                cable.wake();
            });
        if let Err(error) = started {
            let _ = self.news.0.send(News::Opened(key, Err(error)));
        }
    }

    fn publish(&mut self, plugged: &[Plugged]) {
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
        let here = plugged.iter().map(|seen| seen.key.clone()).collect();
        self.cable.state.lock().here = here;
    }
}
