//! Device discovery and USB tunnel lifetime, independent of video pacing.

mod end;

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::Mutex;

use eternal_wire::v2::control::CallWish;
use eternal_wire::v2::{classify, Classified};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::task::{AbortHandle, JoinSet};
use tracing::{debug, info};

use super::apple_usb::{self, AppleUsbState};
#[cfg(feature = "browser-viewer")]
use super::browser::{AccessUnit, BrowserLinks, BrowserPort};
use super::cable::{self, Cable as OwnCable};
use super::congestion::{is_no_buffer_space, SendCongestion};
use super::link::{CloseReport, FramedLink, Line, Link, LinkId, PeerId, UdpLink};
use super::usbmuxd::{self, BoxedTunnel, Client};
use super::v3::Seal;
use crate::control::SharedControl;
use crate::stats::{PipelineStats, PIPELINE_STATS};

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static HUB: OnceLock<UsbHub> = OnceLock::new();

pub enum LinkEvent {
    Datagram(PeerId, Vec<u8>),
    Closed(LinkId),
}

/// A device worker opened a tunnel; it closes when the worker drops its guard.
struct UsbEvent {
    generation: u64,
    link: FramedLink,
    opened: Opened,
    /// What the cable is kept by, if it is a device's.
    key: Option<String>,
}

/// How a tunnel came to be, for its connected line.
#[derive(Clone, Debug, Default)]
struct Opened {
    /// The service's Connect and the preamble.
    connect: Duration,
    /// Since the device was listed, or since its last tunnel closed.
    waited: Duration,
    /// Connects that failed in that time, and the last one's error.
    failed: u32,
    last_error: Option<String>,
}

impl Opened {
    fn failed_with(&mut self, error: String) {
        self.failed += 1;
        self.last_error = Some(error);
    }
}

/// What the hub reports to the pipeline generation that currently owns it.
enum HubEvent {
    Connected {
        generation: u64,
        link: Arc<FramedLink>,
    },
    Datagram {
        generation: u64,
        peer: PeerId,
        bytes: Vec<u8>,
    },
    Closed {
        generation: u64,
        id: LinkId,
    },
}

/// `PipelineStats::usb_link_state` while an iPad is on its cable: it uses the
/// cable, it is disconnected and holds the line, or its app is yet to answer.
pub const LINK_USED: &str = "Connected";
pub const LINK_QUIET: &str = "Disconnected on the iPad";
pub const LINK_WAITS: &str = "Waiting for the iPad app";

/// How long an iPad has to hear why it was disconnected and close its end of
/// the tunnel, before the PC does.
const LAST_WORD: Duration = Duration::from_secs(1);

/// Once Apple's service has started or the PC has woken, a device that is on
/// its cable can be missing from the list for a moment. Only after this long
/// does a missing one mean a cable that was pulled out.
const LIST_SETTLES: Duration = Duration::from_secs(10);

/// The cables of this launch, and whether the PC leaves the iPad on each
/// alone. An open iPad app takes every call, so after Disconnect on the PC
/// only the PC can keep that iPad's cable quiet. It does until the cable goes
/// out and in again, the user asks for the iPad on the PC, or that iPad
/// connects over Wi-Fi.
///
/// An iPad that answers for itself (`FEATURE_SCREEN_CONTROLS`) keeps being
/// called instead: it holds the line without a session, says it is
/// disconnected ([`CallWish::Quiet`]) and comes back with a tap. The user can
/// ask for it on the PC too, or take its cable out and put it back in
/// ([`CallWish::Connect`]). A cable that was in when this launch began, or
/// stayed in while the PC slept, asks for nothing.
///
/// By the device's own serial number, because Apple's service gives a new
/// number when it restarts. No `Debug`: the serial number stays in here.
#[derive(Default)]
pub struct Cables(Mutex<HashMap<String, Cable>>);

struct Cable {
    history: end::History,
    /// What Apple's service calls it, while it is in.
    number: Option<u32>,
    /// Which time it was plugged in, as Windows sees it.
    plug: Option<u64>,
    /// The iPad that has connected over it, by the id it gives itself.
    ipad: Option<u64>,
    alone: watch::Sender<bool>,
    /// The iPad on it is disconnected and answers for itself.
    quiet: bool,
    /// The user asks for that iPad, or took its cable out to put it back
    /// in, until it tries to connect.
    wanted: bool,
    /// It has yet to be told so.
    call: bool,
}

impl Cables {
    /// The cable is in. Whether to leave it alone, now and from now on.
    fn plugged_in(&self, serial: &str, number: u32) -> watch::Receiver<bool> {
        let mut cables = self.0.lock();
        // A restarted service can give a number to a different device.
        // The first device's Disconnect choice stays with its own cable.
        for (key, prior) in cables.iter_mut() {
            if key != serial && prior.number == Some(number) {
                prior.number = None;
            }
        }
        let cable = cables.entry(serial.into()).or_insert_with(|| Cable {
            history: end::History::default(),
            number: None,
            plug: None,
            ipad: None,
            alone: watch::channel(false).0,
            quiet: false,
            wanted: false,
            call: false,
        });
        cable.number = Some(number);
        cable.alone.subscribe()
    }

    /// Every cable that isn't listed was pulled out: also one that is back
    /// already, under a new number. But one that Windows has seen all the
    /// time is `here`, under the number of the time it was plugged in, and
    /// only changes the way it is reached or starts anew.
    fn keep(&self, listed: &HashMap<u32, String>, here: &HashMap<String, u64>) {
        for (serial, cable) in self.0.lock().iter_mut() {
            let plug = here.get(serial).copied();
            let still_in = match (plug, cable.plug) {
                (Some(now), Some(before)) => now == before,
                (Some(_), None) => true,
                (None, _) => cable.number.and_then(|number| listed.get(&number)) == Some(serial),
            };
            if !still_in {
                let same = cable.number.filter(|n| listed.get(n) == Some(serial));
                cable.pulled_out();
                cable.number = same;
            }
            cable.plug = plug;
        }
    }

    /// `ipad` has connected. One that comes over Wi-Fi may use its cable,
    /// and one whose cable is out can still put it back in.
    pub(super) fn connected(&self, peer: PeerId, ipad: u64) {
        for cable in self.0.lock().values_mut() {
            if cable.is_at(peer) {
                cable.ipad = Some(ipad);
            }
            if cable.ipad == Some(ipad) && cable.number.is_some() {
                cable.free();
            }
        }
    }

    /// The user disconnected `ipad`. Its own cable, also when it was on
    /// Wi-Fi and has used that cable before; nobody else's. One that
    /// `answers` for itself stays on the line.
    pub fn leave_alone(&self, peer: PeerId, ipad: u64, answers: bool) {
        let on_cable = matches!(peer.link, LinkId::Usb { .. });
        for cable in self.0.lock().values_mut() {
            if cable.is_at(peer) {
                cable.ipad = Some(ipad);
            } else if on_cable || cable.number.is_none() || cable.ipad != Some(ipad) {
                continue;
            }
            cable.quiet = answers;
            cable.wanted = false;
            cable.alone.send_replace(!answers);
        }
    }

    /// The iPad at `peer` holds the line and is disconnected. What it hears
    /// back: on a new line it doesn't know yet that it is asked for.
    pub(super) fn quiet(&self, peer: PeerId) -> CallWish {
        let mut cables = self.0.lock();
        let Some(cable) = cables.values_mut().find(|cable| cable.is_at(peer)) else {
            return CallWish::Waiting;
        };
        cable.call = false;
        cable.quiet = !cable.wanted;
        if cable.wanted {
            CallWish::Connect
        } else {
            CallWish::Waiting
        }
    }

    /// The iPad at `peer` tries to connect, as it was asked to. If the person
    /// has to answer something there first, or it is turned down, it holds the
    /// line again, and asking once more would only repeat that.
    pub(super) fn tried(&self, peer: PeerId) {
        for cable in self.0.lock().values_mut() {
            if cable.is_at(peer) {
                cable.wanted = false;
            }
        }
    }

    /// The user asks for `ipad` again, or for whichever is left alone.
    pub fn connect(&self, ipad: Option<u64>) {
        for cable in self.0.lock().values_mut() {
            if cable.is_for(ipad) {
                cable.alone.send_replace(false);
                if std::mem::take(&mut cable.quiet) {
                    cable.wanted = true;
                    cable.call = true;
                }
            }
        }
    }

    /// The iPads to tell that the user asks for them. Each once.
    pub(super) fn to_call(&self) -> Vec<PeerId> {
        let mut cables = self.0.lock();
        let told = cables
            .values_mut()
            .filter_map(|cable| std::mem::take(&mut cable.call).then_some(cable.number?));
        told.map(PeerId::usb).collect()
    }

    /// The cable of `ipad` is in and left alone, or any cable is.
    pub fn left_alone(&self, ipad: Option<u64>) -> bool {
        let cables = self.0.lock();
        let mut cables = cables.values();
        cables.any(|cable| cable.is_for(ipad) && (cable.quiet || *cable.alone.borrow()))
    }

    /// Tests: a cable is in.
    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn plug_in_for_test(&self, number: u32) {
        self.plugged_in(&format!("test {number}"), number);
    }
}

impl Cable {
    /// Who puts it back in wants the iPad to connect, also one that is
    /// disconnected.
    fn pulled_out(&mut self) {
        self.number = None;
        self.free();
        self.wanted = true;
    }

    /// Nothing the user did before holds for it any more.
    fn free(&mut self) {
        self.alone.send_replace(false);
        self.quiet = false;
        self.wanted = false;
        self.call = false;
    }

    fn is_at(&self, peer: PeerId) -> bool {
        self.number
            .is_some_and(|number| peer.link == PeerId::usb(number).link)
    }

    fn is_for(&self, ipad: Option<u64>) -> bool {
        ipad.is_none() || self.ipad == ipad
    }
}

/// What a cable is kept by: the serial number, or the number from Apple's
/// service for a device without one.
fn cable_key(device: &usbmuxd::Device) -> String {
    match device.properties.serial_number.as_str() {
        "" => format!("number {}", device.device_id),
        serial => cable::key(serial),
    }
}

/// USB tunnels outlive pipeline generations. A tunnel used to belong to the
/// generation that opened it, so every pipeline restart (settings change,
/// watchdog, the restart that brings up the extended display) closed it. The
/// iPad saw "USB disconnected" and reconnected, and with Extended display
/// selected that reconnect triggered the next restart: USB extended display
/// could loop like this for hours without showing a picture. The hub keeps
/// device workers and tunnels on its own runtime, and each generation borrows
/// the live tunnels while it runs, as it already does with UDP sessions.
struct UsbHub {
    runtime: tokio::runtime::Handle,
    state: Arc<Mutex<HubState>>,
}

#[derive(Default)]
struct HubState {
    links: HashMap<LinkId, (u64, Arc<FramedLink>)>,
    subscriber: Option<(u64, mpsc::Sender<HubEvent>)>,
    next_token: u64,
    /// The device supervisor and what it was started with: the direct-test
    /// address and the IDR flag of the `SharedControl` it serves.
    supervisor: Option<(SourceKey, AbortHandle)>,
}

type SourceKey = (Option<String>, usize);

impl UsbHub {
    fn get() -> &'static UsbHub {
        HUB.get_or_init(|| {
            // Tunnel writers pace video, so they get the stream's scheduling
            // class, like the per-generation runtime that used to own them.
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            builder
                .worker_threads(2)
                .thread_name("usb-hub")
                .enable_all();
            #[cfg(target_os = "macos")]
            builder.on_thread_start(crate::capture::timing::set_stream_qos);
            let runtime = builder.build().expect("USB hub runtime");
            let handle = runtime.handle().clone();
            // The hub lives for the whole process.
            std::mem::forget(runtime);
            UsbHub {
                runtime: handle,
                state: Arc::new(Mutex::new(HubState::default())),
            }
        })
    }

    /// Makes the caller the owner of all tunnel events. Returns the tunnels
    /// that are already open, so the first heartbeat can reach them.
    fn subscribe(&self, shared: &SharedControl) -> Subscription {
        let force_idr = &shared.force_next_idr;
        let (tx, rx) = mpsc::channel(256);
        let key: SourceKey = (direct_endpoint(), Arc::as_ptr(force_idr) as usize);
        let mut state = self.state.lock();
        if state
            .supervisor
            .as_ref()
            .is_none_or(|(running, _)| *running != key)
        {
            // First use, or tests switching the direct endpoint or the
            // SharedControl. Production starts the supervisor exactly once.
            if let Some((_, task)) = state.supervisor.take() {
                task.abort();
            }
            state.links.clear();
            let (event_tx, event_rx) = mpsc::channel(256);
            let supervisor = self.runtime.spawn(supervise(
                event_tx,
                Arc::clone(force_idr),
                Arc::clone(&shared.cables),
            ));
            self.runtime
                .spawn(run_hub(event_rx, Arc::clone(&self.state)));
            state.supervisor = Some((key, supervisor.abort_handle()));
        }
        let open = state
            .links
            .iter()
            .map(|(id, (generation, link))| (*id, *generation, Arc::clone(link)))
            .collect();
        state.next_token += 1;
        let token = state.next_token;
        state.subscriber = Some((token, tx));
        Subscription {
            token,
            events: rx,
            open,
        }
    }

    fn unsubscribe(&self, token: u64) {
        let mut state = self.state.lock();
        if state
            .subscriber
            .as_ref()
            .is_some_and(|(owner, _)| *owner == token)
        {
            state.subscriber = None;
        }
    }
}

struct Subscription {
    token: u64,
    events: mpsc::Receiver<HubEvent>,
    open: Vec<(LinkId, u64, Arc<FramedLink>)>,
}

fn subscriber(state: &Mutex<HubState>) -> Option<mpsc::Sender<HubEvent>> {
    state.lock().subscriber.as_ref().map(|(_, tx)| tx.clone())
}

/// Owns tunnels for the hub: forwards their datagrams to whichever pipeline
/// generation is subscribed and drops them while none is (a restart gap).
/// Each tunnel's opening and close are logged here, once, whether or not a
/// pipeline is subscribed.
async fn run_hub(mut events: mpsc::Receiver<UsbEvent>, state: Arc<Mutex<HubState>>) {
    while let Some(UsbEvent {
        generation,
        mut link,
        opened,
        key,
    }) = events.recv().await
    {
        log_connected(generation, &opened);
        let id = link.id();
        let mut inbound = link.take_inbound().expect("new USB link owns its reader");
        let link = Arc::new(link);
        let closing = Arc::clone(&link);
        state
            .lock()
            .links
            .insert(id, (generation, Arc::clone(&link)));
        if let Some(tx) = subscriber(&state) {
            let _ = tx.send(HubEvent::Connected { generation, link }).await;
        }
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            let mut key = key;
            while let Some((peer, bytes)) = inbound.recv().await {
                closing.heard(&bytes);
                // Only our app speaks like that.
                if let Some(key) = key.take() {
                    cable::answered(&key);
                }
                if let Some(tx) = subscriber(&state) {
                    let _ = tx
                        .send(HubEvent::Datagram {
                            generation,
                            peer,
                            bytes,
                        })
                        .await;
                }
            }
            // The reader has stopped, so the link knows what ended it.
            log_closed(generation, closing.close_report());
            close_link(&state, generation, id).await;
        });
    }
}

async fn close_link(state: &Mutex<HubState>, generation: u64, id: LinkId) {
    let removed = {
        let mut state = state.lock();
        let current = state.links.get(&id).is_some_and(|(g, _)| *g == generation);
        if current {
            state.links.remove(&id);
        }
        current
    };
    if removed {
        if let Some(tx) = subscriber(state) {
            let _ = tx.send(HubEvent::Closed { generation, id }).await;
        }
    }
}

struct ActiveLink {
    generation: u64,
    link: Arc<FramedLink>,
    reported_drops: u64,
}

impl ActiveLink {
    fn report_drops(&mut self) {
        let total = self.link.stats().frames_dropped.load(Ordering::Relaxed);
        PIPELINE_STATS.lock().usb_frames_dropped += total.saturating_sub(self.reported_drops);
        self.reported_drops = total;
    }
}

impl Drop for ActiveLink {
    fn drop(&mut self) {
        self.report_drops();
    }
}

pub struct TransportLinks {
    pub udp: UdpLink,
    /// UDP sends the system had no buffer space for.
    pub congestion: Mutex<SendCongestion>,
    /// Seals what goes to a v3 session ([`v3::seal`](super::v3::seal)).
    v3: Arc<Mutex<Option<super::v3::V3Runtime>>>,
    usb: HashMap<LinkId, ActiveLink>,
    events: mpsc::Receiver<HubEvent>,
    _subscription: HubToken,
    /// The browser viewer's links, once served.
    #[cfg(feature = "browser-viewer")]
    browsers: Option<BrowserPort>,
}

/// The hub's events go to this owner until it is dropped.
struct HubToken(u64);

impl Drop for HubToken {
    fn drop(&mut self) {
        UsbHub::get().unsubscribe(self.0);
    }
}

impl TransportLinks {
    pub fn new(socket: UdpSocket, shared: &SharedControl) -> Self {
        let subscription = UsbHub::get().subscribe(shared);
        let mut links = Self {
            udp: UdpLink::new(socket),
            congestion: Mutex::default(),
            v3: Arc::clone(&shared.v3),
            usb: HashMap::new(),
            events: subscription.events,
            _subscription: HubToken(subscription.token),
            #[cfg(feature = "browser-viewer")]
            browsers: None,
        };
        for (_, generation, link) in subscription.open {
            info!(generation, "USB tunnel kept across pipeline restart");
            links.adopt(generation, link);
        }
        links
    }

    /// Serves the browser viewer's links too.
    #[cfg(feature = "browser-viewer")]
    pub fn serve_browsers(&mut self, browsers: &Arc<BrowserLinks>) {
        self.browsers = Some(browsers.serve());
    }

    /// Hands a browser one whole picture. Never waits.
    #[cfg(feature = "browser-viewer")]
    pub fn send_picture(&self, peer: PeerId, picture: AccessUnit) -> io::Result<()> {
        match (peer.link, &self.browsers) {
            (LinkId::Browser { id }, Some(browsers)) => browsers.send_picture(id, picture),
            _ => Err(super::browser::closed()),
        }
    }

    /// Tests: a link over a stream they hold, as if its cable connected.
    #[cfg(test)]
    pub(crate) fn adopt_for_test(&mut self, link: Arc<FramedLink>) {
        self.adopt(0, link);
    }

    /// Tests that supply their own tunnels can isolate their event queue
    /// from the process-wide hub.
    #[cfg(test)]
    pub(crate) fn without_cables(&mut self) -> impl Sized {
        let (held, events) = mpsc::channel::<HubEvent>(1);
        self.events = events;
        held
    }

    fn adopt(&mut self, generation: u64, link: Arc<FramedLink>) {
        link.serve_v3(&self.v3);
        // Drops already counted by an earlier generation are not new.
        let reported_drops = link.stats().frames_dropped.load(Ordering::Relaxed);
        self.usb.insert(
            link.id(),
            ActiveLink {
                generation,
                link,
                reported_drops,
            },
        );
        self.update_stats();
    }

    pub async fn send_to(&self, bytes: &[u8], peer: PeerId) -> io::Result<()> {
        let mut waited = Duration::ZERO;
        self.send_to_with_wait(bytes, peer, &mut waited).await
    }

    pub(super) async fn send_to_with_wait(
        &self,
        bytes: &[u8],
        peer: PeerId,
        waited: &mut Duration,
    ) -> io::Result<()> {
        let sealed;
        // A tunnel seals pictures and sound itself, when it writes them.
        let queued = matches!(peer.link, LinkId::Usb { .. })
            && matches!(
                classify(bytes),
                Classified::Media { .. } | Classified::Audio { .. }
            );
        let seal = if queued {
            Seal::Clear
        } else {
            super::v3::seal(&self.v3, bytes, super::now())
        };
        let bytes = match seal {
            Seal::Clear => bytes,
            Seal::Sealed(record) => {
                sealed = record;
                &sealed
            }
            // Its session just ended: there is nobody to send it to.
            Seal::Over => return Ok(()),
        };
        match peer.link {
            LinkId::Udp => {
                let sent = self.udp.send_with_wait(peer, bytes, waited).await;
                if let Err(error) = &sent {
                    if is_no_buffer_space(error) {
                        self.congestion.lock().refused(error, super::now());
                    }
                }
                sent
            }
            #[cfg(feature = "browser-viewer")]
            LinkId::Browser { id } => match &self.browsers {
                Some(browsers) => browsers.send(id, bytes),
                None => Err(super::browser::closed()),
            },
            id => match self.usb.get(&id) {
                Some(active) => active.link.send(peer, bytes).await,
                None => Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "USB tunnel unavailable",
                )),
            },
        }
    }

    /// Waits, for at most `timeout`, until what was sent to `peer` has been
    /// written out. UDP sends are written when they return.
    pub async fn flush(&self, peer: PeerId, timeout: Duration) -> io::Result<()> {
        match peer.link {
            LinkId::Udp => Ok(()),
            // In its queue, which outlives the transport.
            #[cfg(feature = "browser-viewer")]
            LinkId::Browser { .. } => Ok(()),
            id => match self.usb.get(&id) {
                Some(active) => active.link.flush(timeout).await,
                None => Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "USB tunnel unavailable",
                )),
            },
        }
    }

    pub fn update_stats(&mut self) {
        for active in self.usb.values_mut() {
            active.report_drops();
        }
        let lines = || self.usb.values().map(|active| active.link.line());
        let state = if lines().any(|line| line == Line::Used) {
            LINK_USED
        } else if lines().any(|line| line == Line::Quiet) {
            LINK_QUIET
        } else if !self.usb.is_empty() {
            LINK_WAITS
        } else {
            return;
        };
        PIPELINE_STATS.lock().usb_link_state = state.into();
    }

    pub async fn receive(&mut self) -> io::Result<LinkEvent> {
        loop {
            // A newer pipeline (or standby) can take the USB subscription
            // while this socket still serves Wi-Fi. A closed receiver is
            // permanently ready. Disable that branch instead of turning
            // every receive into an immediate error and starving UDP.
            #[cfg(not(feature = "browser-viewer"))]
            let event = tokio::select! {
                received = self.udp.receive() => {
                    let (peer, bytes) = received?;
                    return Ok(LinkEvent::Datagram(peer, bytes));
                }
                Some(event) = self.events.recv() => event,
            };
            // The same turns for Wi-Fi and USB, inside a select of their own.
            #[cfg(feature = "browser-viewer")]
            let event = {
                let native = async {
                    tokio::select! {
                        received = self.udp.receive() => Err(received),
                        Some(event) = self.events.recv() => Ok(event),
                    }
                };
                let native = tokio::select! {
                    event = browser_event(&mut self.browsers) => return Ok(event),
                    native = native => native,
                };
                match native {
                    Ok(event) => event,
                    Err(received) => {
                        let (peer, bytes) = received?;
                        return Ok(LinkEvent::Datagram(peer, bytes));
                    }
                }
            };
            match event {
                HubEvent::Connected { generation, link } => {
                    self.adopt(generation, link);
                }
                HubEvent::Datagram {
                    generation,
                    peer,
                    bytes,
                } => {
                    if self
                        .usb
                        .get(&peer.link)
                        .is_some_and(|active| active.generation == generation)
                    {
                        return Ok(LinkEvent::Datagram(peer, bytes));
                    }
                }
                HubEvent::Closed { generation, id } => {
                    if self
                        .usb
                        .get(&id)
                        .is_some_and(|active| active.generation == generation)
                    {
                        self.usb.remove(&id);
                        if self.usb.is_empty() {
                            PIPELINE_STATS.lock().usb_link_state = LINK_WAITS.into();
                        }
                        return Ok(LinkEvent::Closed(id));
                    }
                }
            }
        }
    }

    /// Lets go of the USB tunnels and returns the UDP socket, for the next
    /// owner of the stream port.
    pub fn into_udp_socket(self) -> UdpSocket {
        self.udp.socket
    }
}

#[cfg(feature = "browser-viewer")]
async fn browser_event(browsers: &mut Option<BrowserPort>) -> LinkEvent {
    match browsers {
        Some(browsers) => browsers.receive().await,
        None => std::future::pending().await,
    }
}

/// How long the service's Connect and the preamble took, how long the
/// worker waited for the tunnel, and the connects that failed meanwhile.
fn log_connected(generation: u64, opened: &Opened) {
    info!(
        generation,
        connect_ms = opened.connect.as_millis() as u64,
        waited_ms = opened.waited.as_millis() as u64,
        failed = opened.failed,
        last_error = opened.last_error.as_deref().unwrap_or("none"),
        "USB tunnel connected"
    );
}

/// What the host saw end the tunnel first, after how long, and how long
/// the iPad had been quiet: a timer shows as the same `open_ms` every time.
/// `seen_first` is the first end this host saw, not necessarily what
/// started it: the iPad or Apple's service closing shows as `peer_eof`.
fn log_closed(generation: u64, report: Option<CloseReport>) {
    let ms = |duration: Duration| duration.as_millis() as u64;
    info!(
        generation,
        seen_first = %report.map_or("unknown", |report| report.cause.as_str()),
        open_ms = report.map_or(0, |report| ms(report.open)),
        quiet_ms = report.map_or(0, |report| ms(report.quiet)),
        "USB tunnel closed"
    );
}

/// What the cable of [`direct_endpoint`] is kept by.
const DIRECT: &str = "direct";

#[derive(Clone)]
enum Source {
    Direct(String, Arc<Cables>),
    Device(Arc<Client>, u32, watch::Receiver<bool>),
    /// Without Apple's service.
    Own(Arc<OwnCable>, u32),
}

impl Source {
    fn peer(&self) -> PeerId {
        PeerId::usb(match self {
            Self::Direct(..) => 0,
            Self::Device(_, id, _) | Self::Own(_, id) => *id,
        })
    }

    async fn connect(&self) -> Result<BoxedTunnel, usbmuxd::Error> {
        match self {
            Self::Device(client, id, _) => client.connect_device(*id, usbmuxd::APP_PORT).await,
            Self::Own(cable, id) => cable.connect(*id).await,
            Self::Direct(address, cables) => {
                let socket =
                    tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(address))
                        .await
                        .unwrap_or_else(|_| {
                            let error = "direct USB connect timeout";
                            Err(io::Error::new(io::ErrorKind::TimedOut, error))
                        })
                        // Nobody listens: the test has its cable out. Windows
                        // takes the two seconds to say so.
                        .inspect_err(|_| {
                            if let Some(cable) = cables.0.lock().get_mut(DIRECT) {
                                cable.pulled_out();
                            }
                        })?;
                cables.plugged_in(DIRECT, 0);
                socket.set_nodelay(true)?;
                // A large kernel send queue would hide a stalled app and turn
                // queued video into latency before our frame limit can act.
                let _ = socket2::SockRef::from(&socket).set_send_buffer_size(32 * 1024);
                Ok(Box::new(socket))
            }
        }
    }
}

async fn device_worker(
    mut source: Source,
    device: Option<end::Device>,
    events: mpsc::Sender<UsbEvent>,
    force_idr: Arc<AtomicBool>,
    mut alone: watch::Receiver<bool>,
) {
    let peer = source.peer();
    let mut backoff = 1;
    let mut opened = Opened::default();
    let mut waiting_since = tokio::time::Instant::now();
    loop {
        // An existing tunnel can outlive a gap in the list. Don't use the
        // old number to open another tunnel until the device is listed again.
        if let Source::Device(_, _, listed) = &mut source {
            if listed.wait_for(|listed| *listed).await.is_err() {
                return;
            }
        }
        if *alone.borrow() {
            info!(%peer, "Leaving the iPad on the cable alone until someone asks for it");
            if alone.wait_for(|alone| !alone).await.is_err() {
                return;
            }
            opened = Opened::default();
            waiting_since = tokio::time::Instant::now();
            continue;
        }
        let started = tokio::time::Instant::now();
        match source.connect().await {
            Ok(stream) => match FramedLink::connect(stream, peer, Arc::clone(&force_idr)).await {
                Ok(link) => {
                    let mut closed = link.closed_signal();
                    let now = tokio::time::Instant::now();
                    let _close_on_exit = end::Tunnel::new(device.as_ref(), link.close_guard(), now);
                    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
                    opened.connect = now.saturating_duration_since(started);
                    opened.waited = started.saturating_duration_since(waiting_since);
                    let opened = std::mem::take(&mut opened);
                    if events
                        .send(UsbEvent {
                            generation,
                            link,
                            opened,
                            key: device.as_ref().map(|d| d.key.clone()),
                        })
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let mut closes = async || {
                        let _ = closed.wait_for(|closed| *closed).await;
                    };
                    let disconnected = async {
                        let _ = alone.wait_for(|alone| *alone).await;
                    };
                    tokio::select! {
                        () = closes() => {}
                        () = disconnected => {
                            let _ = tokio::time::timeout(LAST_WORD, closes()).await;
                        }
                    }
                    backoff = 1;
                    waiting_since = tokio::time::Instant::now();
                }
                Err(error) => {
                    debug!(%peer, %error, "USB framing handshake failed");
                    opened.failed_with(format!("framing handshake: {error}"));
                }
            },
            Err(error) => {
                debug!(%peer, %error, backoff, "USB app unavailable; retrying");
                opened.failed_with(error.to_string());
            }
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff + 1).min(5);
    }
}

/// Which builds obey `ETERNAL_USB_DIRECT`: debug builds and builds with
/// the `usb-direct` feature. A function of the two flags, so a debug test
/// can check the release combination too.
const fn direct_allowed(debug_assertions: bool, usb_direct: bool) -> bool {
    debug_assertions || usb_direct
}

/// Decided at compile time; a release build drops the read below.
const DIRECT_ALLOWED: bool = direct_allowed(cfg!(debug_assertions), cfg!(feature = "usb-direct"));

/// `ETERNAL_USB_DIRECT`: a test's TCP endpoint in place of the USB tunnels,
/// where this build allows one.
fn direct_endpoint() -> Option<String> {
    direct_value(DIRECT_ALLOWED, || std::env::var("ETERNAL_USB_DIRECT").ok())
}

fn direct_value(allowed: bool, requested: impl FnOnce() -> Option<String>) -> Option<String> {
    if allowed {
        requested()
    } else {
        None
    }
}

async fn supervise(
    events: mpsc::Sender<UsbEvent>,
    force_idr: Arc<AtomicBool>,
    cables: Arc<Cables>,
) {
    if let Some(address) = direct_endpoint() {
        // The remote hardware rows require this line before a client starts.
        info!(%address, "E2E USB direct endpoint in use; cabled iPads are ignored");
        {
            let mut stats = PIPELINE_STATS.lock();
            stats.usb_service_reachable = true;
            stats.usb_devices = 1;
            stats.usb_ipads = 1;
            stats.usb_looks += 1;
            stats.usb_link_state = "Waiting for direct test listener".into();
        }
        let alone = cables.plugged_in(DIRECT, 0);
        device_worker(
            Source::Direct(address, cables),
            None,
            events,
            force_idr,
            alone,
        )
        .await;
        return;
    }

    let client = Arc::new(Client::new(usbmuxd::Endpoint::default()));
    let mut poll = tokio::time::interval(Duration::from_secs(2));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let own = cable::start();
    let poll = Polls { poll, own };
    supervise_devices(
        client,
        own,
        events,
        force_idr,
        &cables,
        &PIPELINE_STATS,
        poll,
    )
    .await;
}

/// When the supervisor polls Apple's device list next, and the time it
/// judges that poll by.
trait PollClock {
    fn next(&mut self) -> impl std::future::Future<Output = tokio::time::Instant> + Send;
}

/// Every two seconds, and as soon as an iPad comes or goes our own way.
struct Polls {
    poll: tokio::time::Interval,
    own: Option<&'static Arc<OwnCable>>,
}

impl PollClock for Polls {
    async fn next(&mut self) -> tokio::time::Instant {
        let changed = async {
            match self.own {
                Some(own) => own.changed().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = self.poll.tick() => {}
            () = changed => {}
        }
        tokio::time::Instant::now()
    }
}

/// How long Apple's device list may keep failing before the service counts
/// as down and the devices' workers stop, closing their tunnels. A single
/// failed poll used to close every live tunnel, though the service and the
/// tunnels through it were fine.
const LIST_OUTAGE: Duration = Duration::from_secs(10);

/// Device-list polls that failed in a row, and when the first one did.
#[derive(Debug, Default)]
struct ListFailures {
    count: u32,
    since: Option<tokio::time::Instant>,
}

impl ListFailures {
    /// Whether a poll keeps the running workers, whatever it listed: its
    /// list failed, but the failures have not lasted for `outage` yet.
    /// Only a list that answers can show a device gone.
    fn keep_workers(
        &mut self,
        listed: bool,
        workers: usize,
        now: tokio::time::Instant,
        outage: Duration,
    ) -> bool {
        if listed {
            if self.count > 0 {
                info!(
                    failed_polls = self.count,
                    "Apple's device list answers again"
                );
            }
            *self = Self::default();
            return false;
        }
        self.count = self.count.saturating_add(1);
        let since = *self.since.get_or_insert(now);
        if workers == 0 {
            return false;
        }
        if now.saturating_duration_since(since) < outage {
            info!(
                failed_polls = self.count,
                "Apple's device list failed — keeping the USB tunnels"
            );
            return true;
        }
        info!(
            failed_polls = self.count,
            failing_ms = now.saturating_duration_since(since).as_millis() as u64,
            "Apple's device list keeps failing — closing the USB tunnels"
        );
        false
    }
}

struct DeviceWorker {
    key: String,
    /// Once seen by Windows, this worker is for this plug alone.
    plug: Option<u64>,
    stopped: Arc<OnceLock<&'static str>>,
    task: AbortHandle,
    /// Only workers through Apple's service depend on its list.
    listed: Option<watch::Sender<bool>>,
}

impl DeviceWorker {
    fn same_plug(&mut self, here: &HashMap<String, u64>) -> bool {
        let Some(&plug) = here.get(&self.key) else {
            return true;
        };
        if *self.plug.get_or_insert(plug) == plug {
            return true;
        }
        // A Windows scan alone can miss a device that Apple lists
        // continuously. Only a held worker needs revalidation here.
        if self.listed.as_ref().is_some_and(|listed| *listed.borrow()) {
            self.plug = Some(plug);
            return true;
        }
        self.stop("new_plug");
        false
    }

    fn stop(&self, why: &'static str) {
        let _ = self.stopped.set(why);
        self.task.abort();
    }

    /// One successful poll can miss a device even as Windows sees the
    /// same plug. Keep its tunnel until the next answer from the service.
    fn keep_tunnel(
        &self,
        id: u32,
        ids: &HashMap<u32, String>,
        here: &HashMap<String, u64>,
    ) -> bool {
        let Some(listed) = &self.listed else {
            return false;
        };
        if ids.get(&id) == Some(&self.key) {
            if !*listed.borrow() {
                listed.send_replace(true);
            }
            return false;
        }
        if !*listed.borrow()
            || ids.contains_key(&id)
            || ids.values().any(|key| key == &self.key)
            || self.task.is_finished()
        {
            return false;
        }
        let Some(&plug) = here.get(&self.key) else {
            return false;
        };
        if self.plug != Some(plug) {
            return false;
        }
        listed.send_replace(false);
        true
    }
}

/// Polls Apple's device list and runs a worker for each listed device, and
/// for each that goes our own way. What a poll finds goes to `stats`, which
/// the PC window reads.
async fn supervise_devices(
    client: Arc<Client>,
    own_cable: Option<&Arc<OwnCable>>,
    events: mpsc::Sender<UsbEvent>,
    force_idr: Arc<AtomicBool>,
    cables: &Arc<Cables>,
    stats: &Mutex<PipelineStats>,
    mut poll: impl PollClock,
) {
    let mut workers = JoinSet::new();
    // By the number from Apple's service, with what its cable is kept by.
    let mut handles: HashMap<u32, DeviceWorker> = HashMap::new();
    let mut failures = ListFailures::default();
    let mut last_poll: Option<tokio::time::Instant> = None;
    let mut settled: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            now = poll.next() => {
                let devices = client.list_devices().await;
                let available = devices.is_ok();
                let list_error = devices.as_ref().err().map(ToString::to_string);
                let devices = devices.unwrap_or_default();
                let mut ids: HashMap<u32, String> =
                    devices.iter().map(|device| (device.device_id, cable_key(device))).collect();
                let (own, here) = own_cable
                    .map(|cable| (cable.own(), cable.here()))
                    .unwrap_or_default();
                let iphones = own_cable.map(|cable| cable.iphones()).unwrap_or_default();
                // An iPhone our app has never run on may only charge.
                let ours = |key: &String| iphones.get(key).copied().unwrap_or(true);
                let mut held = 0;
                if let Some(cable) = own_cable {
                    if available {
                        // A quick replug can reuse the service number.
                        // Retire its old worker before waking a held one.
                        handles.retain(|id, worker| {
                            worker.listed.is_none() || ids.get(id) != Some(&worker.key)
                                || worker.same_plug(&here)
                        });
                        for (&id, worker) in &handles {
                            if !own.values().any(|key| key == &worker.key)
                                && worker.keep_tunnel(id, &ids, &here)
                            {
                                ids.insert(id, worker.key.clone());
                                held += usize::from(ours(&worker.key));
                            }
                        }
                    }
                    cable.service(available.then(|| ids.values().cloned().collect()));
                }
                // The list only speaks for the workers that came from it.
                let through_apple = handles.values().filter(|w| w.listed.is_some()).count();
                // Our own way takes an iPad once Apple's service is gone for
                // that long.
                let outage = match own_cable {
                    Some(cable) if cable.is_on() => cable::way::SERVICE_GONE,
                    _ => LIST_OUTAGE,
                };
                let kept = failures.keep_workers(available, through_apple, now, outage);
                if kept {
                    let kept = handles.iter().filter(|(_, w)| w.listed.is_some());
                    ids.extend(kept.map(|(id, w)| (*id, w.key.clone())));
                }
                ids.extend(own.iter().map(|(id, key)| (*id, key.clone())));
                // The PC slept, or the service is away.
                let slept = last_poll.replace(now).is_some_and(|last| {
                    now.saturating_duration_since(last) >= LIST_SETTLES
                });
                if slept || !available && own_cable.is_none() {
                    settled = Some(now + LIST_SETTLES);
                }
                // Without the service the cable is invisible to us; ask
                // Windows whether an iPad is attached so the GUI can say why.
                // A poll that keeps the tunnels shows nothing new: they work.
                let mut cabled = if available || kept {
                    AppleUsbState::default()
                } else {
                    tokio::task::spawn_blocking(apple_usb::probe).await.unwrap_or_default()
                };
                if !available && !kept {
                    cabled.ipads += iphones.values().filter(|known| **known).count();
                }
                if !kept {
                    let mut stats = stats.lock();
                    // Our own way counts like the service: it reaches them.
                    let reachable = available || !own.is_empty();
                    stats.usb_service_reachable = reachable;
                    // Include a live cable missed by a successful list.
                    // A failed poll keeping workers skips this whole update.
                    stats.usb_devices = ids.len();
                    let listed = devices.iter().filter(|device| {
                        device.is_ipad() || iphones.get(&cable_key(device)) == Some(&true)
                    });
                    let own = AppleUsbState {
                        cabled_devices: own.len(),
                        ipads: own.values().filter(|key| ours(key)).count(),
                    };
                    // Apple's service may not see one that Windows sees.
                    let missed = here.keys().filter(|key| ours(key));
                    let missed = missed.filter(|key| !ids.values().any(|id| id == *key));
                    let missed = if available { missed.count() } else { 0 };
                    stats.count_cables(cabled, own, listed.count() + held, missed);
                    stats.usb_looks += 1;
                    if !reachable { stats.usb_link_state = "Apple device service unavailable".into(); }
                    else if stats.usb_devices == 0 { stats.usb_link_state = "Waiting for an iPad".into(); }
                    else if ![LINK_USED, LINK_QUIET].contains(&stats.usb_link_state.as_str()) {
                        stats.usb_link_state = LINK_WAITS.into();
                    }
                }
                let removed = own_cable.map(|cable| cable.recent_removals()).unwrap_or_default();
                let observed = tokio::time::Instant::now();
                for (key, cable) in cables.0.lock().iter_mut() {
                    cable.history.observe(here.get(key).copied(), &removed, observed);
                }
                handles.retain(|id, worker| {
                    if ids.get(id) == Some(&worker.key) {
                        return !worker.task.is_finished();
                    }
                    // Stopping the worker closes its tunnel, if it has one.
                    info!(
                        reason = %if available { "device_gone" } else { "list_failed" },
                        error = list_error.as_deref().unwrap_or("none"),
                        "USB device worker stopped"
                    );
                    let why = if worker.listed.is_none() {
                        "own_gone"
                    } else if available {
                        "missing"
                    } else {
                        "service_away"
                    };
                    worker.stop(why);
                    false
                });
                if let Some(cable) = own_cable {
                    let through_apple = handles.values().filter(|w| w.listed.is_some());
                    cable.tunnels(through_apple.map(|w| w.key.clone()).collect());
                }
                let sees = available || own_cable.is_some() && !kept;
                if sees && settled.is_none_or(|settled| now >= settled) {
                    cables.keep(&ids, &here);
                }
                for (id, key) in ids {
                    handles.entry(id).or_insert_with(|| {
                        let alone = cables.plugged_in(&key, id);
                        if let Some(cable) = cables.0.lock().get_mut(&key) {
                            cable.history.observe(here.get(&key).copied(), &removed, observed);
                        }
                        let (source, listed) = match own_cable.filter(|_| own.contains_key(&id)) {
                            Some(cable) => (Source::Own(Arc::clone(cable), id), None),
                            None => {
                                let (tx, rx) = watch::channel(true);
                                (Source::Device(Arc::clone(&client), id, rx), Some(tx))
                            }
                        };
                        let stopped = Arc::default();
                        let about = Some(end::Device {
                            key: key.clone(),
                            cables: Arc::clone(cables),
                            own: listed.is_none(),
                            stopped: Arc::clone(&stopped),
                        });
                        let worker = device_worker(
                            source,
                            about,
                            events.clone(),
                            Arc::clone(&force_idr),
                            alone,
                        );
                        let plug = here.get(&key).copied();
                        DeviceWorker { key, plug, stopped, task: workers.spawn(worker), listed }
                    });
                }
            }
            _ = workers.join_next(), if !workers.is_empty() => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_usb_handoff_leaves_the_wifi_socket_asleep_until_a_packet_arrives() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dest = socket.local_addr().unwrap();
        let mut links = TransportLinks::new(socket, &SharedControl::new(0, 5_000_000));
        drop(links.without_cables());
        assert!(
            tokio::time::timeout(Duration::from_millis(25), links.receive())
                .await
                .is_err()
        );
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        client.send_to(b"still listening", dest).await.unwrap();
        let received = tokio::time::timeout(Duration::from_secs(2), links.receive())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(received, LinkEvent::Datagram(peer, bytes)
            if peer.link == LinkId::Udp && bytes.as_slice() == b"still listening"));
    }

    #[test]
    fn only_debug_and_usb_direct_builds_read_the_direct_endpoint() {
        // A release build: no debug assertions, no feature.
        assert!(!direct_allowed(false, false));
        assert!(direct_allowed(true, false));
        assert!(direct_allowed(false, true));
        assert!(direct_allowed(true, true));
        assert_eq!(
            DIRECT_ALLOWED,
            cfg!(debug_assertions) || cfg!(feature = "usb-direct")
        );
        // Not allowed: the variable is not even read.
        let requested = || -> Option<String> { panic!("read in a build that ignores it") };
        assert_eq!(direct_value(false, requested), None);
        assert_eq!(
            direct_value(true, || Some("127.0.0.1:0".into())).as_deref(),
            Some("127.0.0.1:0")
        );
        assert_eq!(direct_value(true, || None), None);
    }

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl io::Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn capture_lines() -> (Lines, tracing::subscriber::DefaultGuard) {
        use tracing_subscriber::prelude::*;
        let lines = Lines::default();
        let writer = lines.clone();
        crate::logging::prepare_log_capture();
        let _capture = tracing::subscriber::set_default(
            tracing_subscriber::registry().with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .without_time()
                    .with_target(false)
                    .with_writer(move || writer.clone()),
            ),
        );
        (lines, _capture)
    }

    /// Every tunnel's opening and close are logged once, by the hub, whether
    /// or not a pipeline is subscribed: with none (a restart gap) they used
    /// to go unlogged. The lines carry the tunnel generation, not the device.
    #[tokio::test(start_paused = true)]
    async fn the_hub_logs_each_tunnel_once_with_or_without_a_pipeline() {
        let (lines, _capture) = capture_lines();
        let state = Arc::new(Mutex::new(HubState::default()));
        let (events, hub_events) = mpsc::channel(4);
        tokio::spawn(run_hub(hub_events, Arc::clone(&state)));
        let open = |generation| async move {
            let (host, mut ipad) = tokio::io::duplex(64 * 1024);
            let link = FramedLink::connect(host, PeerId::usb(3), Arc::new(AtomicBool::new(false)))
                .await
                .unwrap();
            super::super::link::read_preamble(&mut ipad).await.unwrap();
            let opened = Opened {
                connect: Duration::from_millis(5),
                waited: Duration::from_millis(1_200),
                failed: 2,
                last_error: Some("usbmuxd Result 3".into()),
            };
            let event = UsbEvent {
                generation,
                link,
                opened,
                key: None,
            };
            (event, ipad)
        };
        let gone = |state: Arc<Mutex<HubState>>| async move {
            for _ in 0..1000 {
                if state.lock().links.is_empty() {
                    return;
                }
                tokio::task::yield_now().await;
            }
            panic!("the hub kept a closed tunnel");
        };

        // No pipeline: a restart gap.
        let (event, ipad) = open(41).await;
        events.send(event).await.unwrap();
        tokio::time::sleep(Duration::from_millis(9_600)).await;
        drop(ipad);
        gone(Arc::clone(&state)).await;

        // A subscriber (standing in for a pipeline) gets the events, and the
        // hub does not log the lines again. This checks the hub only: the
        // pipeline's TransportLinks no longer logs these lines at all.
        let (pipeline, mut hub) = mpsc::channel(8);
        state.lock().subscriber = Some((1, pipeline));
        let (event, ipad) = open(42).await;
        events.send(event).await.unwrap();
        assert!(matches!(
            hub.recv().await,
            Some(HubEvent::Connected { generation: 42, .. })
        ));
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        drop(ipad);
        assert!(matches!(
            hub.recv().await,
            Some(HubEvent::Closed { generation: 42, .. })
        ));

        let text = String::from_utf8(lines.0.lock().clone()).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let connected = |generation| {
            format!(
                "INFO USB tunnel connected generation={generation} connect_ms=5 waited_ms=1200 \
                 failed=2 last_error=\"usbmuxd Result 3\""
            )
        };
        assert_eq!(
            lines,
            [
                connected(41),
                "INFO USB tunnel closed generation=41 seen_first=peer_eof open_ms=9600 \
                 quiet_ms=9600"
                    .into(),
                connected(42),
                "INFO USB tunnel closed generation=42 seen_first=peer_eof open_ms=1500 \
                 quiet_ms=1500"
                    .into(),
            ]
        );
    }

    /// The connected line says how long the worker waited for the tunnel and
    /// how many connects failed meanwhile: Apple's service refuses a Connect
    /// while the app isn't listening, and a tunnel the iPad closed starts
    /// the count again.
    #[tokio::test]
    async fn a_tunnel_says_how_it_was_opened() {
        let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Arc::new(Client::new(usbmuxd::Endpoint::Tcp(
            service.local_addr().unwrap(),
        )));
        // Answers each Connect with `result`, and returns the connection.
        let answer = |result: u64| {
            let service = &service;
            async move {
                let (mut stream, _) = service.accept().await.unwrap();
                let (tag, _) = usbmuxd::read_message(&mut stream).await.unwrap();
                let reply = plist::Value::Dictionary(plist::Dictionary::from_iter([
                    ("MessageType".to_string(), plist::Value::from("Result")),
                    ("Number".to_string(), plist::Value::from(result)),
                ]));
                tokio::io::AsyncWriteExt::write_all(
                    &mut stream,
                    &usbmuxd::encode_message(tag, &reply).unwrap(),
                )
                .await
                .unwrap();
                stream
            }
        };
        let (events, mut opened) = mpsc::channel(4);
        let worker = tokio::spawn(device_worker(
            Source::Device(client, 3, watch::channel(true).1),
            None,
            events,
            Arc::new(AtomicBool::new(false)),
            Cables::default().plugged_in("serial", 3),
        ));
        answer(3).await;
        let mut ipad = answer(0).await;
        let first = opened.recv().await.unwrap();
        assert_eq!(first.opened.failed, 1, "{:?}", first.opened);
        assert_eq!(first.opened.last_error.as_deref(), Some("usbmuxd Result 3"));
        assert!(first.opened.waited >= Duration::from_secs(1));

        super::super::link::read_preamble(&mut ipad).await.unwrap();
        drop(ipad);
        let _ipad = answer(0).await;
        let second = opened.recv().await.unwrap();
        assert_eq!(
            first.link.close_report().map(|report| report.cause),
            Some(super::super::link::CloseCause::PeerEof)
        );
        assert_eq!(second.opened.failed, 0, "{:?}", second.opened);
        assert_eq!(second.opened.last_error, None);
        assert!(second.opened.waited >= Duration::from_secs(1));
        assert!(second.generation > first.generation);
        worker.abort();
    }

    /// `cargo test --release` runs this; other builds may use the endpoint.
    #[cfg(not(any(debug_assertions, feature = "usb-direct")))]
    #[test]
    fn release_builds_ignore_the_direct_endpoint() {
        std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:9");
        assert_eq!(direct_endpoint(), None);
        std::env::remove_var("ETERNAL_USB_DIRECT");
    }

    /// A failed device list keeps the workers that run, until the failures
    /// last [`LIST_OUTAGE`]: then the service counts as down and they stop,
    /// as every failed poll used to stop them. Each step is logged with the
    /// count of failed polls.
    #[test]
    fn failed_device_lists_keep_the_workers_for_a_while() {
        use tracing_subscriber::prelude::*;
        #[derive(Clone, Default)]
        struct Lines(Arc<Mutex<Vec<u8>>>);
        impl io::Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let lines = Lines::default();
        let writer = lines.clone();
        let subscriber = tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .without_time()
                .with_target(false)
                .with_writer(move || writer.clone()),
        );
        let start = tokio::time::Instant::now();
        let at = |secs: u64| start + Duration::from_secs(secs);
        let mut failures = ListFailures::default();
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, || {
            // One failed poll between good ones.
            assert!(!failures.keep_workers(true, 1, at(0), LIST_OUTAGE));
            assert!(failures.keep_workers(false, 1, at(2), LIST_OUTAGE));
            assert!(!failures.keep_workers(true, 1, at(4), LIST_OUTAGE));
            // Failures in a row, until they have lasted the outage.
            for secs in [6, 8, 10, 12, 14] {
                assert!(
                    failures.keep_workers(false, 1, at(secs), LIST_OUTAGE),
                    "{secs} s"
                );
            }
            assert!(!failures.keep_workers(false, 1, at(16), LIST_OUTAGE));
            // Nothing left to keep, nothing more to say.
            assert!(!failures.keep_workers(false, 0, at(18), LIST_OUTAGE));
            assert!(!failures.keep_workers(true, 0, at(20), LIST_OUTAGE));
            // Without workers a failure keeps nothing, but still counts.
            assert!(!failures.keep_workers(false, 0, at(22), LIST_OUTAGE));
            assert!(!failures.keep_workers(false, 1, at(32), LIST_OUTAGE));
        });
        let text = String::from_utf8(lines.0.lock().clone()).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let keeping = |n: u32| {
            format!("INFO Apple's device list failed — keeping the USB tunnels failed_polls={n}")
        };
        assert_eq!(
            lines,
            [
                keeping(1),
                "INFO Apple's device list answers again failed_polls=1".into(),
                keeping(1),
                keeping(2),
                keeping(3),
                keeping(4),
                keeping(5),
                "INFO Apple's device list keeps failing — closing the USB tunnels \
                 failed_polls=6 failing_ms=10000"
                    .into(),
                "INFO Apple's device list answers again failed_polls=7".into(),
                "INFO Apple's device list keeps failing — closing the USB tunnels \
                 failed_polls=2 failing_ms=10000"
                    .into(),
            ]
        );
    }

    const SERIAL: &str = "00008112FAKE0123";

    /// Apple's device service whose list fails on demand: it drops the
    /// request unanswered. It lists one USB iPad otherwise, and hands every
    /// Connect's stream to the test as that iPad's end of a tunnel.
    struct FlakyService {
        failing: Arc<AtomicBool>,
        unplugged: Arc<AtomicBool>,
        /// The number the service gives the iPad.
        number: Arc<AtomicU64>,
        failed: Arc<AtomicU64>,
        tunnels: mpsc::Receiver<tokio::net::TcpStream>,
        client: Arc<Client>,
    }

    impl FlakyService {
        async fn start() -> Self {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let client = Arc::new(Client::new(usbmuxd::Endpoint::Tcp(
                listener.local_addr().unwrap(),
            )));
            let failing = Arc::new(AtomicBool::new(false));
            let unplugged = Arc::new(AtomicBool::new(false));
            let number = Arc::new(AtomicU64::new(3));
            let failed = Arc::new(AtomicU64::new(0));
            let (tunnel_tx, tunnels) = mpsc::channel(4);
            let state = (
                failing.clone(),
                unplugged.clone(),
                number.clone(),
                failed.clone(),
            );
            tokio::spawn(async move {
                loop {
                    let (mut stream, _) = listener.accept().await.unwrap();
                    let (failing, unplugged, number, failed) = state.clone();
                    let tunnel_tx = tunnel_tx.clone();
                    tokio::spawn(async move {
                        let (tag, request) = match usbmuxd::read_message(&mut stream).await {
                            Ok(message) => message,
                            Err(usbmuxd::Error::Io(error))
                                if error.kind() == io::ErrorKind::UnexpectedEof =>
                            {
                                return
                            }
                            Err(error) => panic!("reading a test request: {error}"),
                        };
                        let kind = request.as_dictionary().unwrap()["MessageType"]
                            .as_string()
                            .unwrap()
                            .to_string();
                        let reply = if kind == "ListDevices" {
                            if failing.load(Ordering::SeqCst) {
                                failed.fetch_add(1, Ordering::SeqCst);
                                return;
                            }
                            let number = number.load(Ordering::SeqCst);
                            let properties = plist::Dictionary::from_iter([
                                ("ConnectionType".to_string(), plist::Value::from("USB")),
                                ("ProductID".to_string(), plist::Value::from(0x12ABu64)),
                                ("SerialNumber".to_string(), plist::Value::from(SERIAL)),
                            ]);
                            let device = plist::Dictionary::from_iter([
                                ("DeviceID".to_string(), plist::Value::from(number)),
                                (
                                    "Properties".to_string(),
                                    plist::Value::Dictionary(properties),
                                ),
                            ]);
                            let mut devices = vec![plist::Value::Dictionary(device)];
                            if unplugged.load(Ordering::SeqCst) {
                                devices.clear();
                            }
                            plist::Dictionary::from_iter([(
                                "DeviceList".to_string(),
                                plist::Value::Array(devices),
                            )])
                        } else {
                            plist::Dictionary::from_iter([
                                ("MessageType".to_string(), plist::Value::from("Result")),
                                ("Number".to_string(), plist::Value::from(0u64)),
                            ])
                        };
                        let bytes =
                            usbmuxd::encode_message(tag, &plist::Value::Dictionary(reply)).unwrap();
                        tokio::io::AsyncWriteExt::write_all(&mut stream, &bytes)
                            .await
                            .unwrap();
                        if kind == "Connect" {
                            let _ = tunnel_tx.send(stream).await;
                        }
                    });
                }
            });
            Self {
                failing,
                unplugged,
                number,
                failed,
                tunnels,
                client,
            }
        }

        /// The iPad's end of the next tunnel, past its preamble.
        async fn tunnel(&mut self) -> tokio::net::TcpStream {
            let mut ipad = tokio::time::timeout(Duration::from_secs(20), self.tunnels.recv())
                .await
                .expect("a tunnel")
                .unwrap();
            super::super::link::read_preamble(&mut ipad).await.unwrap();
            ipad
        }
    }

    /// Poll times a test hands the supervisor one at a time. It hears when
    /// each poll has finished: the supervisor asks for the next one.
    struct Polls {
        announced: bool,
        finished: mpsc::Sender<()>,
        at: mpsc::Receiver<tokio::time::Instant>,
    }

    impl PollClock for Polls {
        async fn next(&mut self) -> tokio::time::Instant {
            // Reaping a worker can cancel next() in select! and call it
            // again without polling the service a second time.
            if !self.announced {
                let _ = self.finished.send(()).await;
                self.announced = true;
            }
            let at = self.at.recv().await.expect("the test's next poll");
            self.announced = false;
            at
        }
    }

    /// The test's side of [`Polls`].
    struct Poller {
        at: mpsc::Sender<tokio::time::Instant>,
        polled: mpsc::Receiver<()>,
        start: tokio::time::Instant,
        supervisor: tokio::task::JoinHandle<()>,
    }

    impl Poller {
        /// A supervisor of `service`'s devices, and the tunnels it opens.
        async fn start(
            service: &FlakyService,
            own: Option<&'static Arc<OwnCable>>,
            stats: &'static Mutex<PipelineStats>,
            cables: Arc<Cables>,
        ) -> (Self, mpsc::Receiver<UsbEvent>) {
            let (finished, mut polled) = mpsc::channel(1);
            let (at, polls) = mpsc::channel(1);
            let (events, opened) = mpsc::channel(4);
            let client = Arc::clone(&service.client);
            let supervisor = tokio::spawn(async move {
                let polls = Polls {
                    announced: false,
                    finished,
                    at: polls,
                };
                supervise_devices(client, own, events, Arc::default(), &cables, stats, polls).await;
            });
            polled.recv().await.unwrap();
            let poller = Self {
                at,
                polled,
                start: tokio::time::Instant::now(),
                supervisor,
            };
            (poller, opened)
        }

        /// Polls `secs` after the start, and returns once that poll has
        /// finished.
        async fn poll(&mut self, secs: u64) {
            let at = self.start + Duration::from_secs(secs);
            self.at.send(at).await.unwrap();
            self.polled.recv().await.unwrap();
        }
    }

    async fn send_picture(event: &UsbEvent, ipad: &mut TcpStream, number: u32) {
        use super::super::link::read_datagram;
        use eternal_wire::v2::media::{MediaHeader, MEDIA_HEADER_SIZE};
        let mut picture = [0; MEDIA_HEADER_SIZE + 1];
        MediaHeader {
            session_id: 1,
            stream_epoch: 1,
            frame_seq: 1,
            frag_index: 0,
            frag_count: 1,
            is_keyframe: true,
            is_retransmit: false,
            capture_ts_us: 1,
            payload_len: 1,
        }
        .encode_into(&mut picture);
        event
            .link
            .send(PeerId::usb(number), &picture)
            .await
            .unwrap();
        assert_eq!(read_datagram(ipad).await.unwrap(), picture);
    }

    #[tokio::test]
    async fn only_a_tunnel_that_sent_a_picture_reports_its_end_and_return_once() {
        let (lines, _capture) = capture_lines();
        let mut service = FlakyService::start().await;
        let stats = Box::leak(Box::default());
        let (mut poller, mut opened) = Poller::start(&service, None, stats, Arc::default()).await;
        poller.poll(0).await;
        let mut ipad = service.tunnel().await;
        let mut event = opened.recv().await.unwrap();
        // Two removals, a service outage and an EOF. The second tunnel
        // carries only the preamble. The list can give it a new number.
        for (step, number) in (3..7).enumerate() {
            if step != 1 {
                send_picture(&event, &mut ipad, number).await;
            }
            let mut closed = event.link.closed_signal();
            let at = step as u64 * 16 + 2;
            if step == 3 {
                tokio::io::AsyncWriteExt::shutdown(&mut ipad).await.unwrap();
            } else {
                if step == 2 {
                    service.failing.store(true, Ordering::SeqCst);
                    poller.poll(at).await;
                } else {
                    service.unplugged.store(true, Ordering::SeqCst);
                }
                poller.poll(at + LIST_OUTAGE.as_secs()).await;
            }
            tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|closed| *closed))
                .await
                .unwrap()
                .unwrap();
            if step != 3 {
                service.unplugged.store(false, Ordering::SeqCst);
                service.failing.store(false, Ordering::SeqCst);
                service.number.fetch_add(1, Ordering::SeqCst);
                poller.poll(at + 12).await;
            }
            ipad = service.tunnel().await;
            event = opened.recv().await.unwrap();
        }
        drop(ipad);
        poller.supervisor.abort();
        let text = String::from_utf8(lines.0.lock().clone()).unwrap();
        let warnings: Vec<_> = text
            .lines()
            .filter(|line| line.contains("WARN USB"))
            .collect();
        assert_eq!(warnings.len(), 6, "{text}");
        assert!(
            warnings[0].contains("USB picture tunnel ended")
                && warnings[0].contains("missing")
                && warnings[0].contains("apple")
                && warnings[0].contains("unknown")
                && warnings[0].contains("open_ms="),
            "{text}"
        );
        assert!(warnings[2].contains("service_away"), "{text}");
        assert!(warnings[4].contains("peer_eof"), "{text}");
        for line in warnings.iter().skip(1).step_by(2) {
            assert!(
                line.contains("USB tunnel returned") && line.contains("after_ms="),
                "{line}"
            );
        }
        for line in warnings {
            assert!(
                !line.to_ascii_uppercase().contains(SERIAL)
                    && !line.contains("generation")
                    && !line.contains("device")
                    && !line.contains("127.")
                    && line.len() < 256,
                "{line}"
            );
        }
    }

    /// A device list that fails once leaves the live tunnel open; one that
    /// keeps failing closes it once the failures have lasted
    /// [`LIST_OUTAGE`], and once the list answers again the iPad gets a new
    /// tunnel. While the tunnel is kept, the PC window goes on showing USB
    /// as it was, not "Open Apple Devices". A single failed list used to
    /// close the tunnel at once. Each poll's time is the test's, so how the
    /// machine schedules the test changes nothing.
    #[tokio::test]
    async fn a_failed_device_list_keeps_the_tunnel_until_the_service_is_down() {
        let mut service = FlakyService::start().await;
        let stats: &'static Mutex<PipelineStats> =
            Box::leak(Box::new(Mutex::new(PipelineStats::default())));
        let (mut poller, mut opened) = Poller::start(&service, None, stats, Arc::default()).await;
        let shown = || {
            let stats = stats.lock();
            (
                stats.usb_service_reachable,
                [stats.usb_devices, stats.usb_ipads, stats.usb_cabled_devices],
                stats.usb_link_state.clone(),
            )
        };
        let streaming = (true, [1, 1, 0], "Waiting for the iPad app".to_string());

        poller.poll(0).await;
        let _ipad = service.tunnel().await;
        let first = opened.recv().await.unwrap();
        assert_eq!(shown(), streaming);

        // One failed list between good ones.
        service.failing.store(true, Ordering::SeqCst);
        poller.poll(2).await;
        assert_eq!(service.failed.load(Ordering::SeqCst), 1);
        assert!(!first.link.is_closed(), "one failed list closed the tunnel");
        assert_eq!(shown(), streaming, "a kept tunnel shown as unavailable");
        service.failing.store(false, Ordering::SeqCst);
        poller.poll(4).await;
        assert!(!first.link.is_closed());
        assert!(service.tunnels.try_recv().is_err(), "a second tunnel");

        // Failures in a row: kept until they have lasted the outage.
        service.failing.store(true, Ordering::SeqCst);
        for secs in [6, 8, 10, 12, 14] {
            poller.poll(secs).await;
            assert!(!first.link.is_closed(), "closed at {secs} s");
            assert_eq!(shown(), streaming, "at {secs} s");
        }
        poller.poll(16).await;
        let mut closed = first.link.closed_signal();
        tokio::time::timeout(Duration::from_secs(20), closed.wait_for(|closed| *closed))
            .await
            .expect("the tunnel closes once the service is down")
            .unwrap();
        // The other two counts come from Windows then: the machine that runs
        // the test may have an iPad on its cable.
        let (reachable, [devices, ..], state) = shown();
        assert_eq!(
            (reachable, devices, state.as_str()),
            (false, 0, "Apple device service unavailable")
        );

        service.failing.store(false, Ordering::SeqCst);
        poller.poll(18).await;
        let _ipad = service.tunnel().await;
        let second = opened.recv().await.unwrap();
        assert!(second.generation > first.generation);
        assert!(!second.link.is_closed());
        assert_eq!(shown(), streaming);
        poller.supervisor.abort();
    }

    /// An iPad that has streamed over a cable and is on Wi-Fi now: the PC
    /// knows which cable is its own, also after it was out and in again.
    #[test]
    fn a_cable_belongs_to_the_ipad_that_used_it() {
        let wifi = PeerId::udp("192.0.2.7:50000".parse().unwrap());
        let cables = Cables::default();
        let mut alone = cables.plugged_in("one", 3);
        let other = cables.plugged_in("two", 4);
        cables.leave_alone(wifi, 7, false);
        assert!(!cables.left_alone(None), "it has used none yet");
        cables.connected(PeerId::usb(3), 7);
        cables.keep(&HashMap::from([(4, "two".into())]), &HashMap::new());
        cables.leave_alone(wifi, 7, false);
        assert!(!cables.left_alone(None), "its cable is out");

        cables.plugged_in("one", 5);
        cables.leave_alone(wifi, 7, false);
        assert!(*alone.borrow_and_update() && !*other.borrow());
        cables.connected(wifi, 8);
        assert!(cables.left_alone(Some(7)), "another iPad came");
        cables.connected(wifi, 7);
        assert!(!*alone.borrow());
    }

    /// An iPad that answers for itself is never left alone: its line stays,
    /// it is told once when the user asks for it on the PC, again on a new
    /// line, and no more once it has connected.
    #[test]
    fn an_ipad_that_answers_for_itself_is_told_when_the_user_asks_for_it() {
        let cable = PeerId::usb(3);
        let cables = Cables::default();
        let alone = cables.plugged_in("one", 3);
        cables.connected(cable, 7);
        cables.leave_alone(cable, 7, true);
        assert!(!*alone.borrow(), "the PC keeps calling");
        assert!(cables.left_alone(Some(7)), "the home page offers it again");
        assert_eq!(cables.quiet(cable), CallWish::Waiting);
        assert_eq!(cables.to_call(), []);

        cables.connect(Some(7));
        assert!(!cables.left_alone(None));
        assert_eq!(cables.to_call(), [cable]);
        assert_eq!(cables.to_call(), [], "told once");
        // The line had closed: the iPad is still quiet on the next one.
        assert_eq!(cables.quiet(cable), CallWish::Connect);
        assert!(!cables.left_alone(None));

        cables.connected(cable, 7);
        assert_eq!(
            cables.quiet(cable),
            CallWish::Waiting,
            "it came, then its user disconnected"
        );
        assert!(cables.left_alone(Some(7)));
    }

    /// An iPad on `cables` that is disconnected, at `number`.
    fn disconnected(number: u32) -> Cables {
        let cables = Cables::default();
        cables.plugged_in("one", number);
        cables.connected(PeerId::usb(number), 7);
        assert_eq!(cables.quiet(PeerId::usb(number)), CallWish::Waiting);
        cables
    }

    /// An iPad on our own way gets its worker, its tunnel and its place in
    /// the numbers the window reads. Disconnected by its user it stays so
    /// while its cable is in, also when the connection starts anew.
    #[tokio::test]
    async fn our_ipads_reach_the_supervisor_and_a_disconnected_one_stays_so() {
        let (own, end) = cable::tests::cable_with_an_ipad();
        let own: &'static Arc<OwnCable> = Box::leak(Box::new(own));
        let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
        let cables: Arc<Cables> = Arc::default();
        let nobody = usbmuxd::Endpoint::Tcp("127.0.0.1:1".parse().unwrap());
        let (events, mut opened) = mpsc::channel(4);
        let watched = Arc::clone(&cables);
        let supervisor = tokio::spawn(async move {
            let poll = super::Polls {
                poll: tokio::time::interval(Duration::from_millis(100)),
                own: Some(own),
            };
            let client = Arc::new(Client::new(nobody));
            supervise_devices(
                client,
                Some(own),
                events,
                Arc::default(),
                &watched,
                stats,
                poll,
            )
            .await;
        });
        let mut tunnel = async || {
            let event = tokio::time::timeout(Duration::from_secs(30), opened.recv());
            event.await.expect("a tunnel").unwrap()
        };
        let first = tunnel().await;
        assert_eq!(first.key.as_deref(), Some("a"));
        {
            let stats = stats.lock();
            assert!(stats.usb_service_reachable);
            assert_eq!((stats.usb_devices, stats.usb_ipads_missed), (1, 0));
        }
        let peer = |event: &UsbEvent| PeerId {
            link: event.link.id(),
            ..PeerId::usb(0)
        };
        let before = peer(&first);
        cables.connected(before, 7);
        cables.leave_alone(before, 7, true);
        assert_eq!(cables.quiet(before), CallWish::Waiting);

        end();
        let second = tunnel().await;
        let after = peer(&second);
        assert_ne!(before.link, after.link);
        assert_eq!(cables.quiet(after), CallWish::Waiting);
        supervisor.abort();
    }

    /// The PC sleeps, and right after it wakes Windows misses the iPad for a
    /// moment. It stays disconnected, and the PC knows its cable by the new
    /// number. Otherwise a missing one was pulled out.
    #[tokio::test]
    async fn a_disconnected_ipad_stays_so_while_the_pc_wakes() {
        for (sleeps, answers) in [(true, true), (true, false), (false, true)] {
            let mut bench = cable::tests::Bench::new("a");
            let own = bench.cable();
            let service = FlakyService::start().await;
            service.failing.store(true, Ordering::SeqCst);
            let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
            let cables: Arc<Cables> = Arc::default();
            let (mut poller, mut opened) =
                Poller::start(&service, Some(own), stats, Arc::clone(&cables)).await;
            let number = || *own.own().keys().next().unwrap();
            bench.passes(2);
            poller.poll(0).await;
            let first = opened.recv().await.unwrap();
            poller.poll(2).await;
            let before = PeerId::usb(number());
            cables.connected(before, 7);
            cables.leave_alone(before, 7, answers);
            assert!(cables.left_alone(Some(7)));
            drop(first);

            let mut now = 3;
            if sleeps {
                bench.sleeps();
                now = 3600;
            }
            bench.shows(None);
            bench.passes(2);
            assert!(own.own().is_empty());
            poller.poll(now).await;
            bench.shows(Some("a"));
            bench.passes(2);
            for _ in 0..8 {
                now += 2;
                poller.poll(now).await;
                assert!(!sleeps || cables.left_alone(Some(7)));
            }
            assert_eq!(cables.left_alone(Some(7)), sleeps);
            let after = PeerId::usb(number());
            assert_ne!(before.link, after.link);
            let hears = if sleeps {
                CallWish::Waiting
            } else {
                CallWish::Connect
            };
            assert_eq!(cables.quiet(after), hears);
            poller.supervisor.abort();
        }
    }

    /// Windows' scan can miss a device that Apple's service lists all the
    /// time, also while that list can't be read. Its tunnel still works.
    #[tokio::test]
    async fn a_windows_scan_alone_ends_no_working_tunnel() {
        for outage in [false, true] {
            let device = "00008112fake0123";
            let mut bench = cable::tests::Bench::new(device);
            let own = bench.cable();
            let mut service = FlakyService::start().await;
            let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
            let cables: Arc<Cables> = Arc::default();
            let (mut poller, mut opened) =
                Poller::start(&service, Some(own), stats, Arc::clone(&cables)).await;
            poller.poll(0).await;
            let mut tunnel = service.tunnel().await;
            let first = opened.recv().await.unwrap();
            send_picture(&first, &mut tunnel, 3).await;
            bench.passes(2);
            poller.poll(2).await;
            let old = own.here()[device];
            service.failing.store(outage, Ordering::SeqCst);
            poller.poll(3).await;
            bench.shows(None);
            bench.passes(1);
            bench.shows(Some(device));
            bench.passes(1);
            assert_ne!(old, own.here()[device]);
            service.failing.store(false, Ordering::SeqCst);
            poller.poll(5).await;
            let entry = cables.0.lock().get(device).unwrap().number;
            assert_eq!(entry, Some(3), "outage {outage}");
            assert!(!*first.link.closed_signal().borrow());
            send_picture(&first, &mut tunnel, 3).await;
            assert!(opened.try_recv().is_err());
            poller.supervisor.abort();
        }
    }

    #[tokio::test]
    async fn a_new_plug_replaces_a_held_tunnel_even_with_the_same_service_number() {
        for number in [4u64, 3] {
            let (lines, _capture) = capture_lines();
            let device = "00008112fake0123";
            let mut bench = cable::tests::Bench::new(device);
            let own = bench.cable();
            let mut service = FlakyService::start().await;
            let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
            let cables: Arc<Cables> = Arc::default();
            let (mut poller, mut opened) =
                Poller::start(&service, Some(own), stats, Arc::clone(&cables)).await;
            poller.poll(0).await;
            let mut stale = service.tunnel().await;
            let first = opened.recv().await.unwrap();
            send_picture(&first, &mut stale, 3).await;
            bench.passes(2);
            poller.poll(2).await;
            let old = own.here()[device];
            cables.connected(PeerId::usb(3), 7);
            service.unplugged.store(true, Ordering::SeqCst);
            poller.poll(4).await;
            // The service has not yet delivered EOF for the previous tunnel.
            bench.shows(None);
            bench.passes(1);
            bench.shows(Some(device));
            bench.passes(1);
            let new = own.here()[device];
            assert_ne!(old, new);
            service.unplugged.store(false, Ordering::SeqCst);
            service.number.store(number, Ordering::SeqCst);
            poller.poll(6).await;
            let entry = cables.0.lock().get(device).unwrap().number;
            assert_eq!(entry, Some(number as u32));
            let _next = service.tunnel().await;
            let next = opened.recv().await.unwrap();
            let mut closed = first.link.closed_signal();
            tokio::time::timeout(Duration::from_secs(10), closed.wait_for(|closed| *closed))
                .await
                .unwrap()
                .unwrap();
            assert!(next.generation > first.generation);
            assert!(opened.try_recv().is_err());
            assert_eq!(cables.quiet(PeerId::usb(number as u32)), CallWish::Connect);
            let text = String::from_utf8(lines.0.lock().clone()).unwrap();
            assert_eq!(
                text.matches("USB picture tunnel ended").count(),
                1,
                "{text}"
            );
            assert!(text.contains("plug=gone"), "{text}");
            assert_eq!(text.matches("USB tunnel returned").count(), 1, "{text}");
            poller.supervisor.abort();
        }
    }

    #[test]
    fn another_ipad_can_get_the_number_without_taking_the_disconnect_choice() {
        let cables = Cables::default();
        let plugs = HashMap::from([("a".into(), 1), ("b".into(), 2)]);
        let before = HashMap::from([(3, "a".into()), (4, "b".into())]);
        cables.plugged_in("a", 3);
        cables.plugged_in("b", 4);
        cables.keep(&before, &plugs);
        cables.connected(PeerId::usb(3), 7);
        cables.leave_alone(PeerId::usb(3), 7, false);
        // The service is back with only B, at A's old number. Neither plug moved.
        cables.keep(&HashMap::from([(3, "b".into())]), &plugs);
        cables.plugged_in("b", 3);
        cables.connected(PeerId::usb(3), 8);
        let state = cables.0.lock();
        assert_eq!(state["a"].number, None);
        assert_eq!(state["b"].ipad, Some(8));
        assert_eq!(state["a"].ipad, Some(7));
        assert!(*state["a"].alone.borrow());
    }

    #[tokio::test]
    async fn a_held_tunnel_is_counted_once_and_a_failed_poll_keeps_the_last_view() {
        let mut bench = cable::tests::Bench::new("00008112fake0123");
        let mut service = FlakyService::start().await;
        let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
        let (mut poller, mut opened) =
            Poller::start(&service, Some(bench.cable()), stats, Arc::default()).await;
        poller.poll(0).await;
        let _ipad = service.tunnel().await;
        let tunnel = opened.recv().await.unwrap();
        bench.passes(2);
        poller.poll(2).await;
        stats.lock().usb_link_state = LINK_USED.into();
        let check = || {
            let view = stats.lock();
            assert!(view.usb_service_reachable);
            assert_eq!(view.usb_link_state, LINK_USED);
            assert_eq!((view.usb_devices, view.usb_cabled_devices), (1, 0));
            assert_eq!((view.usb_ipads, view.usb_ipads_missed), (1, 0));
            assert!(!tunnel.link.is_closed());
            view.usb_looks
        };
        let listed = check();

        // Apple answers without this device, then doesn't answer at all.
        service.unplugged.store(true, Ordering::SeqCst);
        poller.poll(4).await;
        assert_eq!(check(), listed + 1);
        service.failing.store(true, Ordering::SeqCst);
        poller.poll(6).await;
        assert_eq!(check(), listed + 1);
        service.failing.store(false, Ordering::SeqCst);
        service.unplugged.store(false, Ordering::SeqCst);
        poller.poll(8).await;
        assert_eq!(check(), listed + 2);
        poller.supervisor.abort();
    }

    #[tokio::test]
    async fn one_incomplete_list_does_not_break_a_tunnel_windows_still_sees() {
        let mut bench = cable::tests::Bench::new("00008112fake0123");
        let own = bench.cable();
        let mut service = FlakyService::start().await;
        let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
        let (mut poller, mut opened) =
            Poller::start(&service, Some(own), stats, Arc::default()).await;
        poller.poll(0).await;
        let mut ipad = service.tunnel().await;
        let mut first = opened.recv().await.unwrap();
        bench.passes(2);
        poller.poll(2).await;
        assert!(own.here().contains_key(&cable::key(SERIAL)));

        service.unplugged.store(true, Ordering::SeqCst);
        poller.poll(4).await;
        assert!(bench.has_tunnels_through_apple());
        assert_eq!(stats.lock().reached_ipads(), 1);
        service.unplugged.store(false, Ordering::SeqCst);
        poller.poll(6).await;
        super::super::link::write_datagram(&mut ipad, &[1, 2, 3])
            .await
            .unwrap();
        let (_, bytes) = tokio::time::timeout(Duration::from_secs(5), first.link.receive())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bytes, [1, 2, 3]);
        assert!(opened.try_recv().is_err());

        service.unplugged.store(true, Ordering::SeqCst);
        poller.poll(8).await;
        poller.poll(10).await;
        assert!(!bench.has_tunnels_through_apple(), "let the other way try");

        service.unplugged.store(false, Ordering::SeqCst);
        poller.poll(12).await;
        let _ipad = service.tunnel().await;
        let _second = opened.recv().await.unwrap();
        bench.shows(None);
        bench.passes(2);
        service.unplugged.store(true, Ordering::SeqCst);
        poller.poll(14).await;
        assert!(!bench.has_tunnels_through_apple(), "Windows saw the unplug");
        poller.supervisor.abort();
    }

    /// Our own way waits until Apple's tunnels are closed. They are once its
    /// service hasn't answered for five seconds.
    #[tokio::test]
    async fn apple_s_tunnels_close_before_our_own_way_begins() {
        const KEY: &str = "00008112fake0123";
        assert_eq!(cable::key(SERIAL), KEY);
        let mut bench = cable::tests::Bench::new(KEY);
        let own = bench.cable();
        let mut service = FlakyService::start().await;
        let stats: &'static Mutex<PipelineStats> = Box::leak(Box::default());
        let (mut poller, mut opened) =
            Poller::start(&service, Some(own), stats, Arc::default()).await;
        poller.poll(0).await;
        let _ipad = service.tunnel().await;
        let first = opened.recv().await.unwrap();
        poller.poll(2).await;
        service.failing.store(true, Ordering::SeqCst);
        for secs in [4, 6, 8] {
            poller.poll(secs).await;
            assert!(bench.has_tunnels_through_apple() && !first.link.is_closed());
            bench.passes(8);
            assert!(own.own().is_empty(), "both had it after {secs} s");
        }
        poller.poll(10).await;
        let mut closed = first.link.closed_signal();
        tokio::time::timeout(Duration::from_secs(20), closed.wait_for(|closed| *closed))
            .await
            .expect("Apple's tunnel closes")
            .unwrap();
        assert!(!bench.has_tunnels_through_apple());
        bench.passes(2);
        assert_eq!(own.own().into_values().collect::<Vec<_>>(), [KEY]);
        poller.supervisor.abort();
    }

    /// Our app's first word over a cable is what makes its iPad known.
    #[tokio::test]
    async fn an_ipad_is_known_once_our_app_has_spoken() {
        let mut bench = cable::tests::Bench::new("a");
        bench.cable();
        let (link, peer, _cable) = cable::tests::a_link_over_our_own_way().await;
        let state = Arc::new(Mutex::new(HubState::default()));
        let (pipeline, mut hub) = mpsc::channel(8);
        state.lock().subscriber = Some((1, pipeline));
        let (events, hub_events) = mpsc::channel(4);
        tokio::spawn(run_hub(hub_events, Arc::clone(&state)));
        let opened = Opened {
            connect: Duration::ZERO,
            waited: Duration::ZERO,
            failed: 0,
            last_error: None,
        };
        let event = UsbEvent {
            generation: 1,
            link,
            opened,
            key: Some("a".into()),
        };
        events.send(event).await.unwrap();
        let Some(HubEvent::Connected { link, .. }) = hub.recv().await else {
            panic!("the pipeline hears of it");
        };
        bench.passes(1);
        assert!(!bench.knows("a"), "nobody has spoken");
        // The stand-in sends it back.
        let ping = eternal_wire::v2::control::Ping { t1_us: 1 };
        let ping = eternal_wire::v2::control::ControlMessage::Ping(ping);
        let ping = eternal_wire::v2::control::encode_control(7, 1, &ping);
        link.send(peer, &ping).await.unwrap();
        assert!(matches!(hub.recv().await, Some(HubEvent::Datagram { .. })));
        bench.passes(1);
        assert!(bench.knows("a"));
    }

    /// Windows has seen the iPad all the time, so nobody plugged it in.
    #[test]
    fn a_disconnected_ipad_stays_so_when_only_its_way_changes() {
        let here = |plug: u64| HashMap::from([("one".to_string(), plug)]);
        let ours = HashMap::from([(0x4000_0000, "one".to_string())]);
        for answers in [true, false] {
            let cables = Cables::default();
            cables.plugged_in("one", 3);
            cables.keep(&HashMap::from([(3, "one".into())]), &here(1));
            cables.connected(PeerId::usb(3), 7);
            cables.leave_alone(PeerId::usb(3), 7, answers);
            // Apple Devices is closed, and then it goes our own way.
            cables.keep(&HashMap::new(), &here(1));
            assert!(cables.left_alone(Some(7)));
            cables.keep(&ours, &here(1));
            let alone = cables.plugged_in("one", 0x4000_0000);
            assert_eq!(*alone.borrow(), !answers);
            assert!(cables.left_alone(Some(7)));
            // Somebody takes it out and puts it back in, faster than we look.
            cables.keep(&ours, &here(2));
            assert!(!cables.left_alone(Some(7)) && !*alone.borrow());
        }
    }

    /// Who takes the cable out and puts it back in wants the iPad to
    /// connect. It hears so until it has tried.
    #[test]
    fn a_disconnected_ipad_is_asked_for_when_its_cable_is_back() {
        let cables = disconnected(3);
        cables.keep(&HashMap::new(), &HashMap::new());
        assert!(!cables.left_alone(None), "its cable is out");
        cables.plugged_in("one", 5);
        for _ in 0..2 {
            assert_eq!(cables.quiet(PeerId::usb(5)), CallWish::Connect);
        }
        cables.connected(PeerId::usb(5), 7);
        assert_eq!(cables.quiet(PeerId::usb(5)), CallWish::Waiting);

        // Out and in between two looks at the list.
        cables.keep(&HashMap::from([(6, "one".into())]), &HashMap::new());
        cables.plugged_in("one", 6);
        assert_eq!(cables.quiet(PeerId::usb(6)), CallWish::Connect);

        // Out before the iPad could say that it is disconnected.
        cables.connected(PeerId::usb(6), 7);
        cables.keep(&HashMap::new(), &HashMap::new());
        cables.plugged_in("one", 7);
        assert_eq!(cables.quiet(PeerId::usb(7)), CallWish::Connect);

        // Disconnected on Wi-Fi, where it went on without its cable.
        let wifi = PeerId::udp("192.0.2.7:50000".parse().unwrap());
        cables.connected(PeerId::usb(7), 7);
        cables.keep(&HashMap::new(), &HashMap::new());
        cables.connected(wifi, 7);
        cables.leave_alone(wifi, 7, true);
        cables.plugged_in("one", 8);
        assert_eq!(cables.quiet(PeerId::usb(8)), CallWish::Connect);

        // It heard it and tried, and now waits for the person there, or was
        // turned down: not asked for again before its cable was out.
        cables.tried(PeerId::usb(7));
        assert_eq!(cables.quiet(PeerId::usb(8)), CallWish::Connect);
        cables.tried(PeerId::usb(8));
        for _ in 0..2 {
            assert_eq!(cables.quiet(PeerId::usb(8)), CallWish::Waiting);
        }
        assert!(cables.left_alone(None), "the home page offers it");
        cables.keep(&HashMap::new(), &HashMap::new());
        cables.plugged_in("one", 8);
        assert_eq!(cables.quiet(PeerId::usb(8)), CallWish::Connect);

        // Another cable that comes and goes is no wish for this iPad.
        cables.connected(PeerId::usb(8), 7);
        cables.plugged_in("two", 9);
        cables.keep(&HashMap::from([(8, "one".into())]), &HashMap::new());
        assert_eq!(cables.quiet(PeerId::usb(8)), CallWish::Waiting);
    }

    /// To a PC that has just started, a cable that is in was never out.
    #[test]
    fn a_disconnected_ipad_is_left_in_peace_when_the_pc_starts_again() {
        disconnected(3);
        let started = Cables::default();
        for number in [3, 4] {
            started.plugged_in("one", number);
            started.keep(&HashMap::from([(number, "one".into())]), &HashMap::new());
            let line = PeerId::usb(number);
            assert_eq!(started.quiet(line), CallWish::Waiting);
            assert!(started.left_alone(None), "the home page offers it");
        }
    }

    /// After a sleep, or when Apple's service has started anew, the iPad is
    /// missing from the list for a moment and has a new number then. Its
    /// cable was in all the time. Later the same is a cable out and in.
    #[tokio::test]
    async fn a_disconnected_ipad_is_left_in_peace_when_the_pc_wakes_up() {
        let mut service = FlakyService::start().await;
        let stats: &'static Mutex<PipelineStats> =
            Box::leak(Box::new(Mutex::new(PipelineStats::default())));
        let cables = Arc::new(Cables::default());
        let (mut poller, _opened) = Poller::start(&service, None, stats, Arc::clone(&cables)).await;
        poller.poll(0).await;
        let _ipad = service.tunnel().await;
        assert_eq!(cables.quiet(PeerId::usb(3)), CallWish::Waiting);

        // Awake again: without the iPad at first.
        service.unplugged.store(true, Ordering::SeqCst);
        poller.poll(600).await;
        service.unplugged.store(false, Ordering::SeqCst);
        service.number.store(4, Ordering::SeqCst);
        poller.poll(602).await;
        let _ipad = service.tunnel().await;
        assert_eq!(cables.quiet(PeerId::usb(4)), CallWish::Waiting);

        // Apple's service was away.
        service.failing.store(true, Ordering::SeqCst);
        poller.poll(604).await;
        service.failing.store(false, Ordering::SeqCst);
        service.number.store(5, Ordering::SeqCst);
        for secs in [606, 608, 611, 614, 617] {
            poller.poll(secs).await;
        }
        let _ipad = service.tunnel().await;
        assert_eq!(cables.quiet(PeerId::usb(5)), CallWish::Waiting);

        // The cable: out for one look at the list, then for less.
        service.unplugged.store(true, Ordering::SeqCst);
        poller.poll(619).await;
        service.unplugged.store(false, Ordering::SeqCst);
        for (secs, number) in [(621, 6), (623, 7)] {
            service.number.store(number, Ordering::SeqCst);
            poller.poll(secs).await;
            let _ipad = service.tunnel().await;
            let line = PeerId::usb(number as u32);
            assert_eq!(cables.quiet(line), CallWish::Connect);
            cables.connected(line, 7);
            assert_eq!(cables.quiet(line), CallWish::Waiting);
        }
        poller.supervisor.abort();
    }

    /// The tests' own endpoint: its cable is out while nobody listens there.
    #[tokio::test]
    async fn the_direct_endpoint_has_a_cable_too() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let cables = Arc::new(Cables::default());
        cables.plugged_in(DIRECT, 0);
        let source = Source::Direct(address.clone(), Arc::clone(&cables));
        source.connect().await.unwrap();
        assert_eq!(cables.quiet(source.peer()), CallWish::Waiting);
        drop(listener);
        assert!(source.connect().await.is_err());
        let _listener = tokio::net::TcpListener::bind(address).await.unwrap();
        source.connect().await.unwrap();
        assert_eq!(cables.quiet(source.peer()), CallWish::Connect);
    }

    /// Disconnect on the PC lasts on a cable: an iPad of any version takes
    /// the PC's next call, so none is made until the user asks for the iPad
    /// on the PC, or the cable goes out and in again. An iPad that leaves by
    /// itself is called again, as ever. Nothing in the logs names the iPad's
    /// serial number.
    #[tokio::test]
    async fn a_disconnected_ipad_is_not_called_again_until_someone_asks() {
        use tracing_subscriber::prelude::*;
        #[derive(Clone, Default)]
        struct Lines(Arc<Mutex<Vec<u8>>>);
        impl io::Write for Lines {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let lines = Lines::default();
        let writer = lines.clone();
        crate::logging::prepare_log_capture();
        let _capture = tracing::subscriber::set_default(
            tracing_subscriber::registry()
                .with(tracing_subscriber::fmt::layer().with_writer(move || writer.clone())),
        );
        const IPAD: u64 = 9;
        let mut service = FlakyService::start().await;
        let stats: &'static Mutex<PipelineStats> =
            Box::leak(Box::new(Mutex::new(PipelineStats::default())));
        let cables = Arc::new(Cables::default());
        let (mut poller, mut opened) =
            Poller::start(&service, None, stats, Arc::clone(&cables)).await;
        poller.poll(0).await;
        drop(service.tunnel().await);
        opened.recv().await.unwrap();
        // The iPad's end closed: called again.
        let mut ipad = service.tunnel().await;
        let link = opened.recv().await.unwrap().link;
        assert!(!cables.left_alone(None));

        // This one never closes its end, so the PC does.
        cables.leave_alone(PeerId::usb(3), IPAD, false);
        let mut rest = Vec::new();
        let closed = tokio::io::AsyncReadExt::read_to_end(&mut ipad, &mut rest);
        let _ = tokio::time::timeout(Duration::from_secs(20), closed)
            .await
            .expect("the tunnel closes");
        assert!(link.is_closed());
        let quiet = Duration::from_millis(2_500);
        let called = |service: &mut FlakyService| service.tunnels.try_recv().is_ok();
        tokio::time::sleep(quiet).await;
        poller.poll(2).await;
        assert!(!called(&mut service), "called without being asked");

        cables.connect(Some(IPAD));
        assert!(!cables.left_alone(None));
        let ipad = service.tunnel().await;
        opened.recv().await.unwrap();

        // Disconnected on Wi-Fi, by an iPad the PC knows from this cable.
        let wifi = PeerId::udp("192.0.2.7:50000".parse().unwrap());
        cables.leave_alone(wifi, IPAD + 1, false);
        assert!(!cables.left_alone(None), "another iPad's cable");
        cables.leave_alone(wifi, IPAD, false);
        drop(ipad);

        // Apple's service starts anew: for a moment without the iPad, and
        // then with a new number for it. The cable was in all the time.
        // A worker that ended counts as a finished poll too.
        service.failing.store(true, Ordering::SeqCst);
        for secs in [4, 6, 8, 10, 16, 18] {
            poller.poll(secs).await;
        }
        service.failing.store(false, Ordering::SeqCst);
        service.unplugged.store(true, Ordering::SeqCst);
        for secs in [20, 21, 22] {
            poller.poll(secs).await;
        }
        service.number.store(4, Ordering::SeqCst);
        service.unplugged.store(false, Ordering::SeqCst);
        for secs in [24, 26] {
            poller.poll(secs).await;
        }
        tokio::time::sleep(quiet).await;
        assert!(cables.left_alone(Some(IPAD)));
        assert!(!called(&mut service), "called after the outage");

        // The PC slept, and the list is empty at first.
        service.unplugged.store(true, Ordering::SeqCst);
        for secs in [600, 601] {
            poller.poll(secs).await;
        }
        assert!(cables.left_alone(Some(IPAD)));

        // Pulled out.
        for secs in [606, 611, 612] {
            poller.poll(secs).await;
        }
        assert!(!cables.left_alone(None));
        service.unplugged.store(false, Ordering::SeqCst);
        poller.poll(614).await;
        let _ipad = service.tunnel().await;
        poller.supervisor.abort();

        let text = String::from_utf8(lines.0.lock().clone()).unwrap();
        assert!(text.contains("Leaving the iPad on the cable alone"));
        assert!(!text.contains(SERIAL), "{text}");
    }
}
