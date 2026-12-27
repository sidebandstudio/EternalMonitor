use std::collections::{BTreeSet, HashSet};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::interface::{Codes, Driver, Interface};
use super::mux::{is_silent, packet, read_tcp, Mux, Pipe, Splitter, Tcp, ACK, RST, TCP};
use super::stand_in::{Manners, StandIn, ECHO, SINK};
use super::way::{Act, NotInstalled, Order, Plugged, Say, Service, Trouble, Way, Ways, LIMIT};
use super::*;
use crate::transport::link::{FramedLink, Link, PeerId, PREAMBLE};

const PATIENCE: Duration = Duration::from_secs(5);

// ── The multiplexer ─────────────────────────────────────────────────────────

fn mux(manners: Manners) -> Mux {
    Mux::start(Arc::new(StandIn::new(manners)), PATIENCE).unwrap()
}

#[test]
fn a_packet_is_read_back_however_it_is_cut() {
    let tcp = Tcp {
        from: APP_PORT,
        to: 3,
        seq: 70_000,
        ack: 8,
        flags: ACK,
        window: 131_072,
    };
    let two = [
        packet(Some((1, 2)), TCP, Some(tcp), b"abc"),
        packet(Some((2, 2)), TCP, Some(tcp), b""),
    ]
    .concat();
    for piece in 1..two.len() {
        let mut splitter = Splitter::default();
        let mut found = Vec::new();
        for part in two.chunks(piece) {
            splitter.push(part);
            while let Some(packet) = splitter.cut().unwrap() {
                found.push(packet);
            }
        }
        assert_eq!(found.len(), 2);
        assert_eq!(read_tcp(&found[0]).unwrap(), (tcp, 36));
        assert_eq!(&found[0][36..], b"abc");
    }
}

#[test]
fn what_is_no_packet_is_refused() {
    let mut splitter = Splitter::default();
    splitter.push(&[0xff; 64]);
    assert!(splitter.cut().is_err());
    assert!(read_tcp(&[0; 35]).is_err());
    let mut long = packet(Some((1, 2)), TCP, Some(Tcp::default()), b"");
    long[28] = 0xf0;
    assert!(read_tcp(&long).is_err());
}

/// 64 bytes is the smallest USB packet there is, and 256 the smallest window.
#[tokio::test]
async fn everything_comes_back_in_order_through_small_pieces_and_windows() {
    for (piece, window) in [(16_384, 131_072), (512, 65_536), (64, 256)] {
        let manners = Manners {
            piece,
            window,
            ..Manners::default()
        };
        let mux = mux(manners);
        let (mut reader, mut writer) = tokio::io::split(mux.connect(ECHO).await.unwrap());
        let sent: Vec<u8> = (0..400_000u32).map(|n| (n % 251) as u8).collect();
        let copy = sent.clone();
        let writing = tokio::spawn(async move {
            writer.write_all(&copy).await.unwrap();
            writer
        });
        let mut got = vec![0; sent.len()];
        reader.read_exact(&mut got).await.unwrap();
        writing.await.unwrap();
        assert!(got == sent, "piece {piece}, window {window}");
    }
}

#[tokio::test]
async fn a_closed_port_is_refused_and_leaves_the_cable_as_it_was() {
    let mux = mux(Manners {
        app: false,
        ..Manners::default()
    });
    let error = mux.connect(APP_PORT).await.err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
    assert!(error.to_string().contains("Connection refused"));
    let mut echo = mux.connect(ECHO).await.unwrap();
    echo.write_all(b"hello").await.unwrap();
    let mut back = [0; 5];
    echo.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"hello");
    assert_eq!(mux.dead(), None);
}

#[test]
fn a_silent_ipad_ends_the_wait() {
    let silent = Manners {
        silent: true,
        ..Manners::default()
    };
    let started = Mux::start(Arc::new(StandIn::new(silent)), Duration::from_millis(50));
    assert!(is_silent(&started.err().unwrap()));
    // Windows says the same of a request that failed.
    assert!(!is_silent(&io::ErrorKind::TimedOut.into()));
}

#[tokio::test]
async fn leftovers_from_the_owner_before_are_skipped() {
    let mux = mux(Manners {
        leftovers: true,
        ..Manners::default()
    });
    mux.connect(ECHO).await.unwrap();
}

#[tokio::test]
async fn a_pulled_cable_ends_every_stream() {
    let ipad = Arc::new(StandIn::new(Manners::default()));
    let mux = Mux::start(ipad.clone(), PATIENCE).unwrap();
    let mut echo = mux.connect(ECHO).await.unwrap();
    let mut sink = mux.connect(SINK).await.unwrap();
    ipad.close();
    assert!(echo.read_u8().await.is_err());
    // Until the end is known, what is written only waits.
    assert!(sink.write_all(&vec![0; 1 << 20]).await.is_err());
    assert!(mux.dead().is_some());
    assert!(mux.connect(ECHO).await.is_err());
}

/// The driver takes more, but then the iPad soon hears nothing at all.
#[tokio::test]
async fn one_write_is_on_its_way_at_a_time() {
    let two = StandIn::new(Manners::default());
    two.write(Vec::new()).unwrap();
    assert!(two.write(Vec::new()).is_err(), "the stand-in notices");

    let mux = mux(Manners::default());
    let mut echo = mux.connect(ECHO).await.unwrap();
    // With what is in front of the data, the first fills its USB packet.
    for len in [512 - 36, 1, 200_000] {
        let sent = vec![7; len];
        let mut got = vec![0; len];
        let (mut reader, mut writer) = tokio::io::split(&mut echo);
        let both = async { tokio::try_join!(writer.write_all(&sent), reader.read_exact(&mut got)) };
        both.await.unwrap();
        assert!(got == sent);
    }
    assert_eq!(mux.dead(), None);
}

/// A stalled app must show at once, as over the other tunnels: the link
/// drops frames by it.
#[tokio::test]
async fn an_app_that_stops_reading_stops_the_writer() {
    // Its app never reads: the window stays what it was.
    struct Stuck(StandIn, Mutex<usize>);
    impl Pipe for Stuck {
        fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
        fn write(&self, packet: Vec<u8>) -> io::Result<()> {
            if packet.len() > 100 {
                // On the cable, and never acknowledged.
                *self.1.lock() += packet.len() - 36;
                return Ok(());
            }
            self.0.write(packet)
        }
        fn written(&self) -> io::Result<()> {
            self.0.written()
        }
        fn packet(&self) -> usize {
            self.0.packet()
        }
        fn close(&self) {
            self.0.close();
        }
    }
    let manners = Manners {
        window: 64 * 1024,
        ..Manners::default()
    };
    let pipe = Arc::new(Stuck(StandIn::new(manners), Mutex::default()));
    let mux = Mux::start(pipe.clone(), PATIENCE).unwrap();
    let mut sink = mux.connect(SINK).await.unwrap();
    let mut taken = 0;
    loop {
        let write = tokio::time::timeout(Duration::from_millis(300), sink.write(&[1; 1000]));
        match write.await {
            Ok(n) => taken += n.unwrap(),
            Err(_) => break,
        }
    }
    assert_eq!(*pipe.1.lock(), 64 * 1024, "what the iPad has room for");
    assert_eq!(taken, 64 * 1024 + 32 * 1024, "and a little that waits");
}

/// Otherwise the iPad shows the last picture until its own time is over.
#[tokio::test]
async fn the_ipad_hears_that_we_let_go_and_then_nobody_has_the_pipe() {
    struct Notes(StandIn, Mutex<Vec<u8>>);
    impl Pipe for Notes {
        fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
        fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
            if bytes.len() >= 36 {
                self.1.lock().push(bytes[29]);
            }
            self.0.write(bytes)
        }
        fn written(&self) -> io::Result<()> {
            self.0.written()
        }
        fn packet(&self) -> usize {
            self.0.packet()
        }
        fn close(&self) {
            assert_eq!(self.1.lock().last(), Some(&RST), "the end comes first");
            self.0.close();
        }
    }
    let ipad = StandIn::new(Manners::default());
    let pipe = Arc::new(Notes(ipad, Mutex::default()));
    let mux = Mux::start(pipe.clone(), PATIENCE).unwrap();
    let (mut echo, sink) = (
        mux.connect(ECHO).await.unwrap(),
        mux.connect(SINK).await.unwrap(),
    );
    mux.close();
    let ends = pipe.1.lock().iter().filter(|flags| **flags == RST).count();
    assert_eq!(ends, 2);
    assert_eq!(Arc::strong_count(&pipe), 1, "also with streams still held");
    assert!(echo.read_u8().await.is_err());
    assert!(mux.connect(ECHO).await.is_err());
    drop(sink);
}

// ── The driver ──────────────────────────────────────────────────────────────

/// A driver whose requests wait until they are ended or answered.
#[derive(Default)]
struct FakeDriver {
    waiting: Mutex<BTreeSet<usize>>,
    ended: Mutex<BTreeSet<usize>>,
    changed: Condvar,
    next: AtomicUsize,
    /// What a read is said to have brought.
    brings: Option<usize>,
    /// It never answers the request that ends a pipe.
    abort_hangs: bool,
}

const CODES: Codes = Codes {
    read: 1,
    write: 2,
    abort: [3, 4],
    packet: 512,
};
/// Windows' number for a request that was ended.
const ENDED: i32 = 995;

impl Driver for Arc<FakeDriver> {
    type Request = (usize, Vec<u8>, usize);

    fn begin(&self, code: u32, buffer: Vec<u8>, len: usize) -> io::Result<Self::Request> {
        let number = self.next.fetch_add(1, Ordering::SeqCst);
        let answered = code == CODES.read && self.brings.is_some()
            || CODES.abort.contains(&code) && !self.abort_hangs;
        if !answered {
            self.waiting.lock().insert(number);
        }
        Ok((number, buffer, self.brings.unwrap_or(len)))
    }

    fn end(&self, (number, buffer, n): Self::Request) -> io::Result<(Vec<u8>, usize)> {
        let mut waiting = self.waiting.lock();
        while waiting.contains(&number) {
            self.changed.wait(&mut waiting);
        }
        if self.ended.lock().contains(&number) {
            return Err(io::Error::from_raw_os_error(ENDED));
        }
        Ok((buffer, n))
    }

    fn cancel(&self, request: Option<&Self::Request>) {
        let mut waiting = self.waiting.lock();
        let ends = |number: &usize| request.is_none_or(|(one, ..)| one == number);
        self.ended.lock().extend(waiting.extract_if(.., ends));
        self.changed.notify_all();
    }
}

/// Runs `act` on a thread of its own and fails when it doesn't come back.
fn comes_back<T: Send + 'static>(act: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, comes) = mpsc::channel();
    std::thread::spawn(move || done.send(act()));
    let waited = comes.recv_timeout(Duration::from_secs(30));
    waited.expect("it comes back")
}

/// A read that stays behind takes the answers of the next connection.
#[test]
fn closing_ends_the_requests_that_wait_and_those_that_only_begin() {
    let driver = Arc::new(FakeDriver::default());
    let pipe = Arc::new(Interface::new(Arc::clone(&driver), CODES));
    let reader = Arc::clone(&pipe);
    let reading = std::thread::spawn(move || reader.read(&mut [0; 64]));
    pipe.write(vec![1]).unwrap();
    while driver.waiting.lock().len() < 2 {
        std::thread::yield_now();
    }
    pipe.close();
    let ended = |result: io::Result<usize>| result.unwrap_err().raw_os_error() == Some(ENDED);
    assert!(ended(comes_back(|| reading.join().unwrap())));
    let again = Arc::clone(&pipe);
    assert!(ended(comes_back(move || again.read(&mut [0; 64]))));
    pipe.write(vec![1]).unwrap();
    comes_back(move || drop(pipe));
    assert!(driver.waiting.lock().is_empty());
}

/// What waits is ended first, so the reading thread is gone all the same.
#[test]
fn a_driver_that_never_answers_the_closing_still_lets_go_of_the_reads() {
    let driver = Arc::new(FakeDriver {
        abort_hangs: true,
        ..FakeDriver::default()
    });
    let pipe = Arc::new(Interface::new(Arc::clone(&driver), CODES));
    let reader = Arc::clone(&pipe);
    let reading = std::thread::spawn(move || reader.read(&mut [0; 64]));
    while driver.waiting.lock().is_empty() {
        std::thread::yield_now();
    }
    std::thread::spawn(move || pipe.close());
    assert!(comes_back(|| reading.join().unwrap()).is_err());
}

#[test]
fn a_driver_that_says_more_than_was_asked_for_is_an_error() {
    for (brings, fits) in [(64, true), (65, false), (1 << 20, false)] {
        let driver = Arc::new(FakeDriver {
            brings: Some(brings),
            ..FakeDriver::default()
        });
        let read = Interface::new(driver, CODES).read(&mut [0; 64]);
        assert_eq!(read.is_ok(), fits, "{brings}");
    }
}

/// The link the stream uses, over the stand-in instead of a socket.
#[tokio::test]
async fn the_stream_s_link_runs_over_it() {
    let mux = mux(Manners::default());
    let peer = PeerId::usb(FIRST_NUMBER);
    let stream = mux.connect(APP_PORT).await.unwrap();
    let idr = Arc::new(AtomicBool::new(false));
    let mut link = FramedLink::connect(stream, peer, idr).await.unwrap();
    for n in 0..200u8 {
        let message = eternal_wire::v2::control::encode_control(
            7,
            n.into(),
            &eternal_wire::v2::control::ControlMessage::Ping(eternal_wire::v2::control::Ping {
                t1_us: n.into(),
            }),
        );
        link.send(peer, &message).await.unwrap();
        assert_eq!(link.receive().await.unwrap(), (peer, message));
    }
    mux.close();
    assert!(link.receive().await.is_err());
}

// ── Which way ───────────────────────────────────────────────────────────────

/// Follows the acts as Windows and Apple's driver would, in steps of a
/// quarter of a second.
struct World {
    ways: Ways,
    now: Duration,
    /// Our hold of the event, and whether Apple's service has one.
    held: bool,
    service: Option<HashSet<String>>,
    ipads: Vec<FakeIpad>,
    /// What an open interface does.
    answer: Result<(), Trouble>,
    acts: Vec<String>,
    /// Apple's service comes up when it is started.
    service_works: bool,
    /// When it makes the event, and when it takes iPads.
    comes: Option<(Duration, Duration)>,
    wish: Wish,
    /// The iPad answers no call.
    deaf: bool,
}

struct FakeIpad {
    key: &'static str,
    iphone: bool,
    known: bool,
    driver: bool,
    port: bool,
    arrived: Duration,
    /// Opened by us.
    ours: bool,
    socket: &'static str,
}

impl World {
    fn new() -> Self {
        Self {
            ways: Ways::new(true),
            // The PC runs for a while already.
            now: Duration::from_secs(1),
            held: false,
            service: None,
            ipads: Vec::new(),
            answer: Ok(()),
            acts: Vec::new(),
            service_works: true,
            comes: None,
            wish: Wish::Nobody,
            deaf: false,
        }
    }

    fn plug(&mut self, key: &'static str) {
        self.ipads.push(FakeIpad {
            key,
            iphone: false,
            known: true,
            driver: true,
            port: false,
            arrived: self.now,
            ours: false,
            socket: "left",
        });
        // Who arrives while the service runs is taken at once.
        if let Some(listed) = &mut self.service {
            listed.insert(key.into());
        }
    }

    fn unplug(&mut self, key: &str) {
        self.ipads.retain(|ipad| ipad.key != key);
        if let Some(listed) = &mut self.service {
            listed.remove(key);
        }
    }

    fn step(&mut self) {
        self.now += Duration::from_millis(250);
        let starts = self.comes.is_some_and(|(event, _)| self.now >= event);
        if self.comes.is_some_and(|(_, takes)| self.now >= takes) {
            self.comes = None;
            self.service = Some(HashSet::new());
        }
        // Apple's driver looks every five seconds after the arrival.
        let event = self.held || self.service.is_some() || starts;
        for ipad in &mut self.ipads {
            let since = (self.now - ipad.arrived).as_millis();
            if ipad.driver && since > 0 && since.is_multiple_of(5_000) && ipad.port != event {
                ipad.port = event;
                if let (true, Some(listed)) = (event, &mut self.service) {
                    listed.insert(ipad.key.into());
                }
            }
        }
        let plugged: Vec<Plugged> = (self.ipads.iter())
            .map(|ipad| Plugged {
                key: ipad.key.into(),
                iphone: ipad.iphone,
                driver: ipad.driver,
                port: ipad.port.then(|| format!("path of {}", ipad.key)),
                arrived: Some(self.now - ipad.arrived),
                known: ipad.known,
                tunnels: false,
                socket: Some(ipad.socket.into()),
            })
            .collect();
        let service = self.service.clone().map_or(Service::Away, Service::Lists);
        let acts = self.ways.look(self.now, service, self.wish, &plugged);
        self.act(acts);
    }

    fn act(&mut self, acts: Vec<Act>) {
        for act in acts {
            let name = match act {
                Act::Hold => {
                    self.held = true;
                    "hold".into()
                }
                Act::LetGo => {
                    self.held = false;
                    "let go".into()
                }
                Act::Open { key, .. } => {
                    let listed = (self.service.iter()).any(|listed| listed.contains(&key));
                    assert!(!listed, "Apple's service has it");
                    let kept = self.ways.opened(&key, self.answer);
                    let ipad = self.ipads.iter_mut().find(|ipad| ipad.key == key).unwrap();
                    ipad.ours = kept;
                    if kept && !self.deaf {
                        self.ways.answers(&key);
                    }
                    format!("open {key}")
                }
                Act::Close(key) => {
                    if let Some(ipad) = self.ipads.iter_mut().find(|ipad| ipad.key == key) {
                        ipad.ours = false;
                    }
                    format!("close {key}")
                }
                Act::StartService => {
                    assert!(self.ipads.iter().all(|ipad| !ipad.ours));
                    if self.service_works {
                        let after = |ms| self.now + Duration::from_millis(ms);
                        self.comes = Some((after(500), after(3_600)));
                    }
                    "start service".into()
                }
                Act::LeaveService => "leave service".into(),
                Act::OpenApp => "open app".into(),
                Act::Install => "install".into(),
                Act::StopInstall => "stop install".into(),
            };
            self.acts.push(name);
        }
    }

    fn end(&mut self, key: &str) {
        self.ways.ended(key, self.now);
        for ipad in &mut self.ipads {
            ipad.ours &= ipad.key != key;
        }
    }

    fn order(&mut self, order: Order) {
        let acts = self.ways.order(order);
        self.act(acts);
    }

    /// Steps until `there`, and says how long that was.
    fn until(&mut self, limit: u64, mut there: impl FnMut(&Self) -> bool) -> Duration {
        let started = self.now;
        while !there(self) {
            assert!(
                self.now - started < Duration::from_secs(limit),
                "still {:?} after {limit} s, {:?}",
                self.ways.say(),
                self.acts
            );
            self.step();
        }
        self.now - started
    }

    fn run(&mut self, seconds: u64) {
        for _ in 0..seconds * 4 {
            self.step();
        }
    }

    fn ours(&self, key: &str) -> bool {
        self.ipads.iter().any(|ipad| ipad.key == key && ipad.ours)
    }

    fn say(&self) -> Say {
        self.ways.say()
    }

    fn done(&mut self) -> Vec<String> {
        std::mem::take(&mut self.acts)
    }
}

#[test]
fn without_apple_s_service_we_hold_the_event_and_open_the_ipad() {
    let mut world = World::new();
    world.run(3);
    assert!(world.done().is_empty(), "nothing without an iPad");
    world.plug("a");
    let took = world.until(6, |world| world.ours("a"));
    assert!(took <= Duration::from_secs(6));
    assert_eq!(world.done(), ["hold", "open a"]);
    assert_eq!(world.say(), Say::Nothing);
    assert_eq!(world.ways.told().way, Way::Own);
    assert_eq!(world.ways.told().trouble, None);
    world.run(60);
    assert!(world.done().is_empty(), "and nothing more happens");
    world.unplug("a");
    world.run(9);
    // Not at once: whoever puts it back in shouldn't wait again.
    assert!(world.held);
    world.run(3);
    assert!(!world.held);
}

#[test]
fn apple_s_service_comes_first() {
    let mut world = World::new();
    world.service = Some(HashSet::new());
    world.plug("a");
    world.run(60);
    assert!(world.done().is_empty());
    assert_eq!(world.ways.told().way, Way::Apple);
    assert_eq!(world.say(), Say::Nothing);

    // Closed: after a moment, in which it could only have been slow, ours.
    world.service = None;
    world.until(12, |world| world.ours("a"));
    assert_eq!(world.done(), ["hold", "open a"]);
}

/// Apple's service answers but takes only iPads that arrive while it runs.
/// Nobody has this one, so we take it.
#[test]
fn an_ipad_apple_s_service_does_not_see_goes_our_way() {
    let mut world = World::new();
    world.plug("a");
    world.ipads[0].port = true;
    world.service = Some(HashSet::new());
    let took = world.until(8, |world| world.ours("a"));
    assert!(took >= Duration::from_secs(6), "its service comes first");
    world.run(1);
    assert_eq!(world.say(), Say::CantSee);
}

#[test]
fn after_fifteen_seconds_one_window_and_wifi_closes_it_for_good() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    let took = world.until(20, |world| world.say() == Say::Sorry);
    assert_eq!(took, LIMIT + Duration::from_millis(250));
    assert_eq!(world.ways.told().trouble, Some(Trouble::Refused));
    world.order(Order::UseWifi);
    world.run(60);
    assert_eq!(world.say(), Say::Failed);
    world.order(Order::TryAgain);
    assert_eq!(world.say(), Say::Nothing);
    world.until(20, |world| world.say() == Say::Sorry);
    world.order(Order::UseWifi);
    // Ours goes on trying behind it, and the picture may still come.
    world.answer = Ok(());
    world.until(3, |world| world.ours("a"));
}

#[test]
fn the_window_goes_when_the_cable_works_or_is_out() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.until(20, |world| world.say() == Say::Sorry);
    world.answer = Ok(());
    world.until(3, |world| world.ours("a"));
    world.run(4);
    assert_eq!(world.say(), Say::Nothing);

    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.until(20, |world| world.say() == Say::Sorry);
    world.unplug("a");
    world.step();
    assert_eq!(world.say(), Say::Nothing);
}

#[test]
fn an_interface_that_never_comes_says_so() {
    let mut world = World::new();
    world.plug("a");
    // As if the driver didn't know the event any more.
    world.ipads[0].arrived += Duration::from_millis(1);
    world.until(20, |world| world.say() == Say::Sorry);
    assert_eq!(world.ways.told().trouble, Some(Trouble::NoInterface));
}

#[test]
fn the_clock_stands_still_while_windows_sets_the_ipad_up() {
    let mut world = World::new();
    world.plug("a");
    world.ipads[0].driver = false;
    world.run(4);
    assert_eq!(world.say(), Say::Nothing, "it usually is quick");
    world.run(120);
    assert_eq!(world.say(), Say::GettingReady);
    assert!(world.done().is_empty());
    world.ipads[0].driver = true;
    world.until(6, |world| world.ours("a"));
    assert_eq!(world.say(), Say::Nothing);
}

#[test]
fn the_clock_stands_still_while_the_ipad_is_locked() {
    let mut world = World::new();
    world.answer = Err(Trouble::Silent);
    world.plug("a");
    world.run(40);
    assert_eq!(world.say(), Say::Unlock);
    world.answer = Ok(());
    world.until(3, |world| world.ours("a"));
    world.step();
    assert_eq!(world.say(), Say::Nothing);

    // One that never says a word is no locked iPad.
    let mut world = World::new();
    world.answer = Err(Trouble::Silent);
    world.plug("a");
    let took = world.until(100, |world| world.say() == Say::Sorry);
    assert!(took > Duration::from_secs(70));
}

/// Apple's service is started right after a look of the driver, so it is up
/// when the driver brings the interface back. Whenever the click comes, the
/// first start does it.
#[test]
fn apple_devices_takes_over_at_the_right_moment() {
    // With our own way turned off the interface isn't there to begin with.
    for (own, quarters) in (0..40).map(|n| (n < 20, n % 20)) {
        let mut world = World::new();
        world.ways = Ways::new(own);
        world.answer = Err(Trouble::Refused);
        world.plug("a");
        world.until(20, |world| world.say() == Say::Sorry);
        for _ in 0..quarters {
            world.step();
        }
        world.done();
        world.order(Order::UseApple);
        assert_eq!(world.say(), Say::Starting);
        let took = world.until(25, |world| world.ways.told().way == Way::Apple);
        assert!(took <= Duration::from_secs(16), "{quarters}: {took:?}");
        let starts = world.done().into_iter().filter(|act| act != "let go");
        assert_eq!(starts.collect::<Vec<_>>(), ["start service"], "{quarters}");
        world.step();
        assert_eq!(world.say(), Say::Nothing);
    }
}

/// The whole ladder: once more, then its window, then the replug.
#[test]
fn a_handover_that_fails_ends_with_the_replug() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.service_works = false;
    world.plug("a");
    world.until(20, |world| world.say() == Say::Sorry);
    world.done();
    world.order(Order::UseApple);
    world.until(80, |world| world.say() == Say::Replug);
    assert_eq!(
        world.done(),
        [
            "let go",
            "start service",
            "leave service",
            "start service",
            "leave service",
            "open app"
        ]
    );
    // Its window is open now, so its service runs and takes who arrives.
    world.service = Some(HashSet::new());
    world.run(5);
    world.unplug("a");
    world.run(1);
    world.plug("a");
    world.run(1);
    assert_eq!(world.say(), Say::Nothing);
    assert_eq!(world.ways.told().way, Way::Apple);
}

#[test]
fn apple_devices_gets_the_ipad_on_request_and_with_a_replug() {
    let mut world = World::new();
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    // Someone opens Apple Devices: our picture stays, and one line says why
    // it can't see the iPad.
    world.service = Some(HashSet::new());
    world.run(60);
    assert!(world.ours("a"));
    assert_eq!(world.say(), Say::CantSee);
    world.done();
    world.order(Order::LetGo);
    assert_eq!(world.done(), ["close a", "let go"]);
    assert_eq!(world.say(), Say::LetGo);
    world.run(60);
    assert!(!world.ours("a"), "we don't take it back");
    world.unplug("a");
    world.run(1);
    world.plug("a");
    world.run(1);
    assert_eq!(
        (world.ways.told().way, world.say()),
        (Way::Apple, Say::Nothing)
    );

    // Closed instead of a replug: it is ours again.
    let mut world = World::new();
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    world.service = Some(HashSet::new());
    world.run(5);
    world.order(Order::LetGo);
    world.service = None;
    world.until(15, |world| world.ours("a"));
}

#[test]
fn two_ipads_each_go_their_way() {
    let mut world = World::new();
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    world.run(2);
    world.plug("b");
    world.until(6, |world| world.ours("b"));
    world.unplug("a");
    world.run(20);
    assert!(world.ours("b") && world.held);
    // Apple's service comes: "a" arrives and is its, "b" stays ours.
    world.service = Some(HashSet::new());
    world.plug("a");
    world.run(20);
    assert!(world.ours("b") && !world.ours("a"));
    assert_eq!(world.say(), Say::CantSee);
}

#[test]
fn a_connection_that_keeps_ending_runs_out_of_time() {
    let mut world = World::new();
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    let mut ends = 0;
    while world.say() != Say::Sorry {
        world.run(1);
        if world.ours("a") {
            world.end("a");
            ends += 1;
            assert!(ends < 30);
        }
    }
    // One that ran for long starts again with all its time.
    let mut world = World::new();
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    world.run(60);
    world.end("a");
    world.until(3, |world| world.ours("a"));
    assert_eq!(world.ways.told().trouble, Some(Trouble::Ended));
}

#[test]
fn sleep_costs_nobody_time() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.run(10);
    // Everything is gone and back after the night.
    world.now += Duration::from_secs(8 * 3600);
    world.ipads[0].arrived = world.now;
    world.ipads[0].port = false;
    world.answer = Ok(());
    world.step();
    assert_eq!(world.say(), Say::Nothing);
    world.until(6, |world| world.ours("a"));
}

#[test]
fn apple_devices_is_installed_and_used_or_says_why_not() {
    let sorry = || {
        let mut world = World::new();
        world.answer = Err(Trouble::Refused);
        world.plug("a");
        world.until(20, |world| world.say() == Say::Sorry);
        world.done();
        world.order(Order::Install);
        assert_eq!(
            (world.done(), world.say()),
            (vec!["install".into()], Say::Installing)
        );
        world.run(60);
        assert_eq!(world.say(), Say::Installing);
        world.done();
        world
    };
    let mut world = sorry();
    let acts = world.ways.installed(Ok(()));
    world.act(acts);
    world.until(20, |world| world.ways.told().way == Way::Apple);

    let mut world = sorry();
    assert!(world.ways.installed(Err(NotInstalled::Offline)) == Vec::new());
    world.run(60);
    assert_eq!(world.say(), Say::NotInstalled(NotInstalled::Offline));
    world.order(Order::Install);
    assert_eq!(world.say(), Say::Installing);
    world.order(Order::UseWifi);
    assert_eq!(world.done().last().unwrap(), "stop install");
    assert!(world.ways.installed(Ok(())) == Vec::new(), "too late");
    world.run(60);
    assert_eq!(world.say(), Say::Failed);
}

#[test]
fn a_second_click_doesn_t_install_twice() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.until(20, |world| world.say() == Say::Sorry);
    world.done();
    world.order(Order::Install);
    world.order(Order::Install);
    assert_eq!(world.done(), ["install"]);
    let acts = world.ways.installed(Ok(()));
    world.act(acts);
    world.order(Order::Install);
    assert!(!world.done().contains(&"install".into()));
}

/// Somebody else's iPad, or one that only charges here, stays as Windows has
/// it. Nothing is said about it either.
#[test]
fn an_ipad_nobody_asked_for_stays_with_windows() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.ipads[0].known = false;
    world.run(120);
    assert!(world.done().is_empty());
    assert_eq!(world.say(), Say::Nothing);
    world.ipads[0].driver = false;
    world.run(60);
    assert_eq!(world.say(), Say::Nothing);
    world.ipads[0].driver = true;

    // Another one is ours: its interface comes up too, and we leave it.
    world.answer = Ok(());
    world.plug("b");
    world.until(6, |world| world.ours("b"));
    world.run(30);
    assert!(!world.ours("a"));
    assert_eq!(world.done(), ["hold", "open b"]);

    // Somebody opens our window to connect. It stays ours when they close it.
    world.wish = Wish::Person {
        iphone: Some(false),
    };
    world.until(6, |world| world.ours("a"));
    world.wish = Wish::Nobody;
    world.end("a");
    world.until(3, |world| world.ours("a"));
    world.unplug("a");
    world.run(5);
    world.plug("a");
    world.ipads[1].known = false;
    world.run(60);
    assert!(!world.ours("a"), "until the cable is out");
}

/// Whoever has our window open notices no difference between an iPad that is
/// new here and one that isn't.
#[test]
fn with_our_window_open_a_new_ipad_is_like_a_known_one() {
    for answer in [Ok(()), Err(Trouble::Refused), Err(Trouble::Silent)] {
        let story = |known: bool| {
            let mut world = World::new();
            world.wish = Wish::Person {
                iphone: Some(false),
            };
            world.answer = answer;
            world.plug("a");
            world.ipads[0].known = known;
            let mut said = Vec::new();
            for _ in 0..400 {
                world.step();
                said.push(world.say());
            }
            (said, world.done())
        };
        assert!(story(true) == story(false), "{answer:?}");
    }
}

/// The app is connected over Wi-Fi and the only iPad on a cable is probably
/// its own. Nobody asked, so there is no word about it if it isn't.
#[test]
fn an_ipad_on_wifi_gets_its_cable_and_a_stranger_is_let_go_silently() {
    let new = || {
        let mut world = World::new();
        world.wish = Wish::Wifi { iphone: false };
        world.plug("a");
        world.ipads[0].known = false;
        world
    };
    let mut world = new();
    world.until(6, |world| world.ours("a"));
    // Our app has answered.
    world.ipads[0].known = true;
    world.run(120);
    assert!(world.ours("a"));

    // It hasn't: another app may listen, or none.
    for answer in [Ok(()), Err(Trouble::Refused), Err(Trouble::Silent)] {
        let mut world = new();
        world.answer = answer;
        for _ in 0..400 {
            world.step();
            assert_eq!(world.say(), Say::Nothing);
        }
        assert!(!world.held && !world.ours("a"));
        assert_eq!(world.done().last().unwrap(), "let go");
        world.run(600);
        assert!(world.done().is_empty(), "and stays like that");
        // Until it is plugged in again.
        world.answer = Ok(());
        world.unplug("a");
        world.run(1);
        world.plug("a");
        world.ipads[0].known = false;
        world.until(6, |world| world.ours("a"));
    }

    // Two on a cable: nobody can tell which it is.
    let mut world = new();
    world.plug("b");
    world.ipads[1].known = false;
    world.run(120);
    assert!(world.done().is_empty());
}

/// An iPhone runs the app too, but many only charge at the PC. It is asked
/// for like an iPad where our window waits for an iPhone, or once our app has
/// answered on it. A PC that never met a device tries it without a word.
#[test]
fn an_iphone_goes_our_way_and_one_that_charges_is_left_alone() {
    let new = |wish, known| {
        let mut world = World::new();
        world.wish = wish;
        world.plug("phone");
        (world.ipads[0].iphone, world.ipads[0].known) = (true, known);
        world
    };
    let person = |iphone| Wish::Person { iphone };
    let iphone = true;
    for (wish, known) in [
        (Wish::Nobody, true),
        (Wish::Wifi { iphone }, false),
        (person(Some(true)), false),
        (person(None), false),
    ] {
        let mut world = new(wish, known);
        world.until(6, |world| world.ours("phone"));
    }

    // Our app isn't on it: words only where the window waits for an iPhone.
    for waits in [Some(true), None] {
        for answer in [Trouble::Refused, Trouble::Silent] {
            let mut world = new(person(waits), false);
            world.answer = Err(answer);
            let iphone = waits.is_some();
            let mut said = false;
            for _ in 0..400 {
                world.step();
                said |= world.say() != Say::Nothing;
                assert_eq!(world.ways.about_iphone(), iphone);
                assert!(iphone || !world.ways.trying());
            }
            assert_eq!(said, iphone, "{answer:?}");
            if !iphone {
                // Nothing is fetched and nothing of Apple's starts.
                let mut done = world.done();
                done.dedup();
                assert_eq!(done, ["hold", "open phone", "let go"]);
            }
        }
    }

    // The window waits for an iPad: the phone isn't touched at all, however
    // long it charges and whatever is done with an iPad beside it.
    let mut world = new(person(Some(false)), false);
    world.run(300);
    assert!(world.done().is_empty());
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    world.run(120);
    assert_eq!(world.done(), ["hold", "open a"]);

    // An iPad shows its picture over Wi-Fi, and the iPhone charges.
    let ipad = Wish::Wifi { iphone: false };
    let mut world = new(ipad, false);
    world.run(120);
    assert!(world.done().is_empty());
    // It doesn't hide which iPad is meant, nor the other way round.
    world.plug("a");
    world.ipads[1].known = false;
    world.until(6, |world| world.ours("a"));
    world.run(30);
    assert!(!world.ours("phone"));
    let mut world = new(Wish::Wifi { iphone }, false);
    world.plug("a");
    world.ipads[1].known = false;
    world.until(6, |world| world.ours("phone"));
    world.run(30);
    assert!(!world.ours("a"));
}

/// One failed answer is no end of Apple's service.
#[test]
fn the_event_is_held_only_when_apple_s_service_is_really_gone() {
    let mut world = World::new();
    world.service = Some(HashSet::new());
    world.plug("a");
    world.run(20);
    let listed = world.service.take();
    world.run(4);
    world.service = listed.clone();
    world.run(300);
    assert!(world.done().is_empty());
    // Really gone, and back later: the event is let go again.
    world.service = None;
    world.until(8, |world| world.held);
    world.service = listed;
    world.run(1);
    assert!(!world.held);
}

/// Two owners of one interface take each other's answers.
#[test]
fn our_way_waits_until_the_tunnels_through_apple_are_closed() {
    let mut ways = Ways::new(true);
    let mut ipad = Plugged {
        key: "a".into(),
        driver: true,
        port: Some("path".into()),
        known: true,
        tunnels: true,
        ..Plugged::default()
    };
    let mut opens = |from: u64, to: u64, service: Service, ipad: &Plugged| {
        let mut opens = 0;
        for second in from..to {
            let now = Duration::from_secs(second);
            let acts = ways.look(
                now,
                service.clone(),
                Wish::Nobody,
                std::slice::from_ref(ipad),
            );
            opens += (acts.iter().filter(|act| matches!(act, Act::Open { .. }))).count();
        }
        opens
    };
    let lists = Service::Lists(HashSet::from(["a".into()]));
    assert_eq!(opens(1, 5, lists, &ipad), 0);
    assert_eq!(opens(5, 25, Service::Away, &ipad), 0);
    ipad.tunnels = false;
    assert_eq!(opens(25, 27, Service::Away, &ipad), 1);
}

/// It takes its time to come back each time the event changes. Without an end
/// Windows would lose it again and again.
#[test]
fn an_ipad_that_never_comes_up_is_reset_three_times_and_then_said_so() {
    for away in [2, 5, 12, 25] {
        let mut world = World::new();
        world.plug("a");
        let (mut resets, mut back) = (0, None);
        let mut looks = None;
        for _ in 0..4 * 600 {
            if world.held && back.is_none() && !world.ipads.is_empty() {
                // At its next look the driver takes it away.
                let look = *looks.get_or_insert(world.now + Duration::from_secs(4));
                if world.now >= look {
                    looks = None;
                    resets += 1;
                    world.unplug("a");
                    back = Some(world.now + Duration::from_secs(away));
                }
            }
            if back.is_some_and(|at| world.now >= at) {
                back = None;
                world.plug("a");
            }
            world.step();
        }
        assert!(resets <= 3, "{away} s: {resets}");
        assert_eq!(world.say(), Say::Sorry, "{away} s");
        assert_eq!(world.ways.told().trouble, Some(Trouble::NoInterface));
        assert!(!world.held);
        // Somebody plugs it in again: everything from the beginning.
        world.unplug("a");
        world.run(1);
        assert_eq!(world.say(), Say::Nothing);
        world.plug("a");
        world.until(6, |world| world.ours("a"));
        assert_eq!(world.say(), Say::Nothing);
    }
}

/// Before the driver has looked at it, only a hand takes an iPad away.
#[test]
fn whoever_replugs_again_and_again_isn_t_given_up() {
    let mut world = World::new();
    for _ in 0..5 {
        world.plug("a");
        world.run(2);
        world.unplug("a");
        world.run(1);
        assert!(world.ways.here().is_empty());
    }
    world.plug("a");
    world.until(6, |world| world.ours("a"));
}

/// The window has just come. Whoever sees it takes the cable out and puts it
/// back in.
#[test]
fn a_replug_right_after_the_window_starts_from_the_beginning() {
    for (wait, away) in [(1, 1), (1, 9), (5, 2), (5, 4), (9, 1), (9, 6), (11, 2)] {
        let mut world = World::new();
        world.plug("a");
        never_comes_up(&mut world);
        world.run(wait);
        world.unplug("a");
        world.run(away);
        world.plug("a");
        world.until(6, |world| world.ours("a"));
        assert_eq!(world.say(), Say::Nothing);
    }
}

/// At each look of its driver "a" leaves for a second, until we give up.
fn never_comes_up(world: &mut World) {
    while world.say() != Say::Sorry {
        world.until(20, |world| world.held || world.say() == Say::Sorry);
        if world.held {
            world.run(4);
            world.unplug("a");
            world.run(1);
            world.plug("a");
            world.step();
        }
    }
    assert!(!world.held);
}

/// Our app wasn't open on it, so it was let go. Its interface goes, and then
/// somebody takes it out and puts it back in with our app open.
#[test]
fn an_ipad_let_go_silently_is_tried_again_after_a_replug() {
    for away in [1, 2, 5, 12] {
        let mut world = World::new();
        world.wish = Wish::Wifi { iphone: false };
        world.answer = Err(Trouble::Refused);
        world.plug("a");
        world.ipads[0].known = false;
        world.until(6, |world| world.held);
        world.until(30, |world| !world.held);
        // Letting go takes it away for a moment, and that is nobody's hand.
        (world.ipads[0].port, world.ipads[0].arrived) = (true, world.now);
        world.step();
        for away in [1, away] {
            world.unplug("a");
            world.run(away);
            assert!(!world.held);
            world.answer = Ok(());
            world.plug("a");
            world.ipads[0].known = false;
            world.step();
        }
        world.until(6, |world| world.ours("a"));
    }
}

/// "Trust This Computer?" and the iPad's code take a while the first time.
/// Nobody looks at our window, and the iPad shows its picture over Wi-Fi.
#[test]
fn a_first_ipad_gets_a_minute_to_be_trusted() {
    for (trusted_after, comes) in [(5, true), (20, true), (55, true), (90, false)] {
        let mut world = World::new();
        world.wish = Wish::Wifi { iphone: false };
        world.answer = Err(Trouble::Silent);
        world.plug("a");
        world.ipads[0].known = false;
        world.run(trusted_after);
        assert_eq!(world.held, comes, "{trusted_after} s");
        world.answer = Ok(());
        world.run(8);
        assert_eq!(world.ours("a"), comes, "{trusted_after} s");
        assert_eq!(world.say(), Say::Nothing);
    }
}

/// "Unplug the cable" is only there while that helps.
#[test]
fn the_replug_is_asked_for_only_while_the_ipad_is_in() {
    for pause in [1, 5, 12, 60] {
        let mut world = World::new();
        world.answer = Err(Trouble::Refused);
        world.service_works = false;
        world.plug("a");
        world.until(20, |world| world.say() == Say::Sorry);
        world.order(Order::UseApple);
        world.until(80, |world| world.say() == Say::Replug);
        world.unplug("a");
        world.run(pause);
        assert_eq!(world.say(), Say::Nothing, "{pause} s: it is out");
        // Apple's service is there and doesn't see this one either.
        world.answer = Ok(());
        world.plug("a");
        world.ipads[0].port = true;
        world.service = Some(HashSet::new());
        world.until(16, |world| world.ours("a"));
        world.run(5);
        assert_ne!(world.say(), Say::Replug);
    }

    // With two of them, one is enough.
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.service_works = false;
    world.plug("a");
    world.plug("b");
    world.until(20, |world| world.say() == Say::Sorry);
    world.order(Order::UseApple);
    world.until(80, |world| world.say() == Say::Replug);
    // Apple's service is there and sees neither of them.
    world.service = Some(HashSet::new());
    world.ipads[0].port = true;
    world.unplug("b");
    world.run(1);
    assert_eq!(world.say(), Say::Replug, "the other one is still in");
    world.answer = Ok(());
    world.plug("b");
    world.ipads[1].port = true;
    world.service = Some(HashSet::new());
    world.until(20, |world| world.ours("a") && world.ours("b"));
}

/// Our window says "connecting" only of an iPad that somebody takes.
#[test]
fn only_an_ipad_that_is_taken_is_said_to_connect() {
    let trying = |world: &World| world.ways.trying();
    let mut world = World::new();
    world.plug("a");
    world.ipads[0].known = false;
    world.run(30);
    assert!(!trying(&world), "nobody asked");
    world.wish = Wish::Person {
        iphone: Some(false),
    };
    world.step();
    assert!(trying(&world));
    world.until(6, |world| world.ours("a"));
    assert!(!trying(&world), "it is there");

    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.ipads[0].driver = false;
    world.run(30);
    assert!(trying(&world), "Windows still sets it up");
    world.ipads[0].driver = true;
    world.until(20, |world| world.say() == Say::Sorry);
    assert!(!trying(&world));
    world.order(Order::UseApple);
    assert!(trying(&world));
}

/// An iPad that answers no call isn't there yet, though its interface opens.
#[test]
fn the_window_stays_while_the_ipad_answers_no_call() {
    let mut world = World::new();
    world.deaf = true;
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    let mut said = Vec::new();
    for second in 0..60 {
        // Each time it is noticed after six seconds.
        if second % 7 == 6 {
            world.end("a");
        }
        world.run(1);
        if said.last() != Some(&world.say()) {
            said.push(world.say());
        }
    }
    assert_eq!(
        said,
        [Say::Nothing, Say::Sorry],
        "once, and it doesn't flicker"
    );
    world.deaf = false;
    world.until(20, |world| world.say() == Say::Nothing);
}

/// The number of a cable tells who was pulled out, whatever way an iPad goes.
#[test]
fn only_somebody_s_hand_plugs_an_ipad_in() {
    let mut world = World::new();
    world.plug("a");
    world.step();
    let first = world.ways.here()["a"];
    // It leaves and comes back with its second interface.
    world.until(6, |world| world.held && world.ipads[0].port);
    let arrived = world.ipads[0].arrived;
    let mut world = World::new();
    world.plug("a");
    world.run(4);
    world.ipads.clear();
    world.run(1);
    assert_eq!(
        world.ways.here().get("a"),
        Some(&first),
        "it is about to be back"
    );
    world.plug("a");
    (world.ipads[0].arrived, world.ipads[0].port) = (arrived, true);
    world.until(6, |world| world.ours("a"));
    assert_eq!(world.ways.here()["a"], first);
    // The connection ends and starts anew.
    world.end("a");
    world.until(3, |world| world.ours("a"));
    assert_eq!(world.ways.here()["a"], first);
    // Pulled out, and in again at once.
    world.unplug("a");
    world.step();
    assert!(world.ways.here().is_empty());
    world.plug("a");
    world.step();
    assert_ne!(world.ways.here()["a"], first);
}

/// The PC sleeps, and right after it wakes its iPads are gone for a moment.
#[test]
fn an_ipad_that_is_back_after_the_pc_slept_was_not_plugged_in() {
    for (late, socket, stays) in [
        (0, "left", true),
        (5, "left", true),
        (12, "left", false),
        (0, "right", false),
    ] {
        let mut world = World::new();
        world.plug("a");
        world.until(6, |world| world.ours("a"));
        world.run(20);
        let before = world.ways.here()["a"];
        world.now += Duration::from_secs(8 * 3600);
        world.run(late);
        world.unplug("a");
        for _ in 0..8 {
            world.step();
            assert_eq!(world.ways.here().contains_key("a"), late < 10);
        }
        world.plug("a");
        world.ipads[0].socket = socket;
        world.until(6, |world| world.ours("a"));
        let after = world.ways.here()["a"];
        assert_eq!(after == before, stays, "{late} s, {socket}");
        // From then on it is a hand again.
        world.run(10);
        world.unplug("a");
        world.run(1);
        world.plug("a");
        world.step();
        assert_ne!(world.ways.here()["a"], after);
    }
}

/// Whatever happened before: with a healthy iPad and nobody else at it, out
/// and in again is all it takes.
#[test]
fn after_a_thousand_random_worlds_a_replug_heals_everything() {
    let mut x = 0x9545_f491_4f6c_dd1d_u64;
    let mut any = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    for round in 0..1000 {
        let mut world = World::new();
        world.service_works = any(2) == 0;
        world.wish = Wish::Person {
            iphone: Some(false),
        };
        for _ in 0..40 {
            match any(12) {
                0 | 1 if world.ipads.is_empty() => world.plug("a"),
                2 => world.unplug("a"),
                3 => world.service = Some(HashSet::new()),
                4 => world.service = None,
                5 => {
                    use Trouble::*;
                    let answers = [Ok(()), Err(Silent), Err(Refused), Err(Stuck)];
                    world.answer = answers[any(4) as usize];
                }
                6 => {
                    use Order::*;
                    world.order([LetGo, UseApple, TryAgain, UseWifi][any(4) as usize]);
                }
                7 => world.end("a"),
                8 => world.now += Duration::from_secs(any(40)),
                9 => {
                    world.wish = [
                        Wish::Nobody,
                        Wish::Wifi { iphone: false },
                        Wish::Person {
                            iphone: Some(false),
                        },
                    ][any(3) as usize]
                }
                _ => {}
            }
            world.run(any(12));
        }
        (world.answer, world.wish) = (
            Ok(()),
            Wish::Person {
                iphone: Some(false),
            },
        );
        (world.service, world.comes) = (None, None);
        if world.ipads.is_empty() {
            world.plug("a");
        }
        world.run(1);
        world.unplug("a");
        world.run([2, 12][any(2) as usize]);
        world.plug("a");
        world.run(40);
        let listed = world.service.iter().flatten().any(|key| key == "a");
        assert!(
            world.ours("a") || listed,
            "round {round}: {:?} {:?}",
            world.say(),
            world.acts
        );
    }
}

/// Everything at random: an iPad never has two owners, and in peace nothing
/// swings from one to the other.
#[test]
fn in_a_thousand_random_worlds_nobody_shares_an_ipad() {
    let mut x = 0x2545_f491_4f6c_dd1d_u64;
    let mut any = |n: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % n
    };
    for round in 0..1000 {
        let mut world = World::new();
        world.service_works = any(2) == 0;
        for _ in 0..50 {
            match any(16) {
                n @ 0..=3 => {
                    let key = ["a", "b"][n as usize / 2];
                    let here = world.ipads.iter().any(|ipad| ipad.key == key);
                    if n % 2 == 1 {
                        world.unplug(key);
                    } else if !here {
                        world.plug(key);
                        world.ipads.last_mut().unwrap().known = any(2) == 0;
                    }
                }
                4 => world.service = Some(HashSet::new()),
                5 => world.service = None,
                6 => {
                    let answers = [Ok(()), Err(Trouble::Silent), Err(Trouble::Refused)];
                    world.answer = answers[any(3) as usize];
                }
                7 => {
                    use Order::*;
                    world.order([LetGo, Install, UseApple, UseWifi, TryAgain][any(5) as usize]);
                }
                8 => {
                    let results = [Ok(()), Err(NotInstalled::Offline)];
                    let acts = world.ways.installed(results[any(2) as usize]);
                    world.act(acts);
                }
                9 => world.end("a"),
                10 => world.now += Duration::from_secs(any(40)),
                11 => {
                    world.wish = [
                        Wish::Nobody,
                        Wish::Wifi { iphone: false },
                        Wish::Person {
                            iphone: Some(false),
                        },
                    ][any(3) as usize]
                }
                _ => {}
            }
            for _ in 0..any(48) {
                world.step();
                let listed = world.service.iter().flatten();
                let both = listed.filter(|key| world.ours(key)).count();
                assert_eq!(both, 0, "round {round}");
            }
        }
        world.run(200);
        world.done();
        world.run(120);
        let swings = |act: &String| ["hold", "let go", "start service"].contains(&act.as_str());
        let swings = world.done().iter().filter(|act| swings(act)).count();
        assert!(swings <= 1, "round {round}");
    }
}

/// The manifest's switch: the cable works through Apple Devices only.
#[test]
fn turned_off_for_everyone_only_apple_devices_is_used() {
    let mut world = World::new();
    world.ways = Ways::new(false);
    world.plug("a");
    world.until(20, |world| world.say() == Say::Sorry);
    assert_eq!(world.ways.told().trouble, Some(Trouble::Off));
    assert!(world.done().is_empty(), "nothing of ours was tried");
    world.order(Order::UseApple);
    world.until(20, |world| world.ways.told().way == Way::Apple);
    assert_eq!(world.done(), ["start service"]);
}

/// The word comes while the app runs: a picture goes on, and nobody new is
/// taken.
#[test]
fn turned_off_in_the_middle_only_what_runs_goes_on() {
    let mut world = World::new();
    world.plug("a");
    world.until(6, |world| world.ours("a"));
    world.ways.turn_off();
    world.plug("b");
    world.run(60);
    assert!(world.ours("a") && !world.ours("b") && world.held);
    assert_eq!(world.say(), Say::Sorry, "about the other one");
    assert_eq!(world.ways.told().trouble, Some(Trouble::Off));
    world.unplug("b");
    world.run(1);
    assert_eq!(world.say(), Say::Nothing);
    world.end("a");
    world.run(60);
    assert!(!world.ours("a") && !world.held);
    assert_eq!(world.say(), Say::Sorry);
    world.order(Order::UseApple);
    world.until(30, |world| world.ways.told().way == Way::Apple);
}

/// It came while the iPad was only just being opened.
#[test]
fn turned_off_a_connection_that_opens_is_let_go() {
    let mut ways = Ways::new(true);
    let ipad = Plugged {
        key: "a".into(),
        driver: true,
        port: Some("a".into()),
        ..Plugged::default()
    };
    let look = |ways: &mut Ways, ms| {
        let now = Duration::from_millis(ms);
        ways.look(
            now,
            Service::Away,
            Wish::Person {
                iphone: Some(false),
            },
            std::slice::from_ref(&ipad),
        )
    };
    let acts = look(&mut ways, 1_000);
    assert!(acts.iter().any(|act| matches!(act, Act::Open { .. })));
    ways.turn_off();
    look(&mut ways, 1_250);
    assert!(!ways.opened("a", Ok(())));
}

// ── The thread that does it ─────────────────────────────────────────────────

/// A PC whose iPads are stand-ins and appear as soon as the event is held.
#[derive(Clone, Default)]
struct FakePc(Arc<Mutex<FakeState>>);

#[derive(Default)]
struct FakeState {
    ipads: BTreeSet<&'static str>,
    held: bool,
    /// Windows refuses the event.
    no_event: bool,
    /// How often the settings in the manifest were asked for.
    settings_asked: usize,
    manners: Manners,
    pipes: Vec<Arc<StandIn>>,
    log: Vec<&'static str>,
    /// What an opening comes to instead of a stand-in.
    refuses: Option<i32>,
    /// The driver never answers these, by the iPad.
    opening_hangs: Option<&'static str>,
    closing_hangs: Option<&'static str>,
    opened: Vec<String>,
    /// Apple's service is about to start by itself.
    service_comes: bool,
    result: Option<Result<(), NotInstalled>>,
}

impl Pc for FakePc {
    fn plugged(&mut self) -> Vec<Plugged> {
        let state = self.0.lock();
        let ipads = state.ipads.iter();
        ipads
            .map(|key| Plugged {
                key: key.to_string(),
                driver: true,
                port: state.held.then(|| key.to_string()),
                ..Plugged::default()
            })
            .collect()
    }
    fn hold(&mut self) -> io::Result<()> {
        let mut state = self.0.lock();
        if state.no_event {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        state.held = true;
        Ok(())
    }
    fn let_go(&mut self) {
        self.0.lock().held = false;
    }
    fn open(&self) -> OpenPipe {
        let state = Arc::clone(&self.0);
        Arc::new(move |path| {
            let mut state = state.lock();
            state.opened.push(path.into());
            if state.opening_hangs == Some(path) {
                drop(state);
                hang();
            }
            if let Some(code) = state.refuses {
                return Err(io::Error::from_raw_os_error(code));
            }
            let pipe = Arc::new(StandIn::new(state.manners));
            state.pipes.push(Arc::clone(&pipe));
            if state.closing_hangs == Some(path) {
                return Ok(Arc::new(NeverCloses(pipe)));
            }
            Ok(pipe as Arc<dyn Pipe>)
        })
    }
    fn start_service(&mut self) {
        self.0.lock().log.push("start service");
    }
    fn leave_service(&mut self) {
        self.0.lock().log.push("leave service");
    }
    fn open_app(&mut self) {
        self.0.lock().log.push("open app");
    }
    fn apple_devices(&mut self) -> bool {
        true
    }
    fn service_comes(&mut self) -> bool {
        self.0.lock().service_comes
    }
    fn ask_for_settings(&mut self) {
        self.0.lock().settings_asked += 1;
    }
    fn install(&mut self, install: Install) {
        assert!(!install.stopped());
        install.progress(Progress::Getting(0.5));
        let mut state = self.0.lock();
        state.log.push("install");
        if let Some(result) = state.result {
            install.done(result);
        }
    }
}

fn hang() -> ! {
    loop {
        std::thread::park();
    }
}

/// Its driver never answers the closing.
struct NeverCloses(Arc<StandIn>);

impl Pipe for NeverCloses {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
    fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.0.write(bytes)
    }
    fn written(&self) -> io::Result<()> {
        self.0.written()
    }
    fn packet(&self) -> usize {
        self.0.packet()
    }
    fn close(&self) {
        hang();
    }
}

async fn reaches(what: &str, mut there: impl FnMut() -> bool) {
    let waited = async {
        while !there() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let late = tokio::time::timeout(Duration::from_secs(30), waited).await;
    late.unwrap_or_else(|_| panic!("{what}"));
}

#[tokio::test]
async fn an_ipad_on_the_cable_gets_a_tunnel_to_its_app() {
    let pc = FakePc::default();
    let views = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&views);
    let show = move |view| seen.lock().push(view);
    let cable = Cable::start(pc.clone(), true, Known::default(), show);
    cable.wish(Wish::Person {
        iphone: Some(false),
    });
    pc.0.lock().ipads.insert("a");
    cable.service(None);
    tokio::time::timeout(Duration::from_secs(30), cable.changed())
        .await
        .expect("our own way");
    let own = cable.own();
    let (number, key) = own.iter().next().unwrap();
    assert_eq!((own.len(), key.as_str()), (1, "a"));
    assert!(cable.here().contains_key("a"));
    let mut tunnel = cable.connect(*number).await.unwrap();
    let hello = [&PREAMBLE[..], b"hello"].concat();
    tunnel.write_all(&hello).await.unwrap();
    let mut back = [0; 5];
    tunnel.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"hello");
    reaches("the window hears of it", || {
        (views.lock().last()).is_some_and(|view: &View| view.told.way == Way::Own)
    })
    .await;

    // The cable is pulled out in the middle of it.
    pc.0.lock().ipads.clear();
    pc.0.lock().pipes[0].close();
    assert!(tunnel.read_u8().await.is_err());
    reaches("it is gone", || cable.own().is_empty()).await;
    assert!(cable.connect(*number).await.is_err());

    // And in again, under a new number.
    pc.0.lock().ipads.insert("a");
    reaches("it is back", || !cable.own().is_empty()).await;
    assert!(!cable.own().contains_key(number));
}

/// The thread, without its pauses and in a time of its own.
struct Steps {
    runner: Runner<FakePc>,
    pc: FakePc,
    now: Duration,
}

impl Steps {
    fn new(state: FakeState) -> Self {
        let pc = FakePc(Arc::new(Mutex::new(state)));
        let cable = Arc::new(Cable::new(true));
        cable.service(None);
        cable.wish(Wish::Person {
            iphone: Some(false),
        });
        Self {
            runner: Runner::new(cable, pc.clone(), Known::default(), |_| {}),
            pc,
            now: Duration::from_secs(1),
        }
    }

    /// A quarter of a second, with what its threads do in it. Only what
    /// `hangs` isn't waited for.
    fn step(&mut self, hangs: usize) {
        self.now += Duration::from_millis(250);
        self.runner.look(self.now);
        let started = Instant::now();
        while self.runner.opening.len() + self.runner.closing.len() > hangs {
            assert!(started.elapsed() < Duration::from_secs(30), "it comes back");
            std::thread::yield_now();
            self.runner.look(self.now);
        }
    }

    fn say(&self) -> Say {
        self.runner.ways.say()
    }

    fn own(&self) -> Vec<String> {
        self.runner.cable.own().into_values().collect()
    }
}

/// Windows ends a request with "aborted" or "timed out" when a pipe was
/// reset. Only an iPad that says nothing is a locked one.
#[test]
fn a_request_that_failed_is_no_locked_ipad() {
    for code in [995, 121, 5] {
        let mut steps = Steps::new(FakeState {
            ipads: BTreeSet::from(["a"]),
            refuses: Some(code),
            ..FakeState::default()
        });
        let mut quarters = 0;
        while steps.say() != Say::Sorry {
            assert_eq!(steps.say(), Say::Nothing, "{code}");
            steps.step(0);
            quarters += 1;
            assert!(quarters <= 64, "{code}: the window comes after 15 s");
        }
        let trouble = steps.runner.ways.told().trouble;
        assert_eq!(trouble, Some(Trouble::Refused), "{code}");
    }
}

#[test]
fn a_driver_that_never_opens_is_asked_once_and_leads_to_the_window() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        opening_hangs: Some("a"),
        ..FakeState::default()
    });
    for _ in 0..64 {
        steps.step(1);
    }
    assert_eq!(steps.say(), Say::Unplug);
    assert_eq!(steps.runner.ways.told().trouble, Some(Trouble::Stuck));
    // Also when Apple Devices got its turn meanwhile and didn't come up.
    steps.runner.cable.state.lock().orders.push(Order::UseApple);
    for _ in 0..240 {
        steps.step(1);
    }
    assert!(steps.pc.0.lock().log.contains(&"open app"));
    assert!(steps.pc.0.lock().held, "it is our way's turn again");
    assert_eq!(steps.runner.tries, 1);
    // Its thread is there by now, so what changes below isn't for it.
    while steps.pc.0.lock().opened.is_empty() {
        std::thread::yield_now();
    }

    // Another iPad doesn't wait for it.
    steps.pc.0.lock().ipads.insert("b");
    for _ in 0..4 {
        steps.step(1);
    }
    assert_eq!(steps.own(), ["b"]);

    // Out and in again, and the driver answers this time.
    steps.pc.0.lock().ipads.remove("a");
    steps.step(0);
    steps.pc.0.lock().opening_hangs = None;
    steps.pc.0.lock().ipads.insert("a");
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.own().len(), 2);
    assert_eq!(steps.say(), Say::Nothing);
}

#[test]
fn a_driver_that_never_closes_holds_up_nobody() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        closing_hangs: Some("a"),
        ..FakeState::default()
    });
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);
    // Its connection ends, and the old one can't be closed.
    steps.pc.0.lock().pipes[0].close();
    let mux = steps
        .runner
        .cable
        .state
        .lock()
        .own
        .values()
        .next()
        .unwrap()
        .mux
        .clone();
    while mux.dead().is_none() {
        std::thread::yield_now();
    }
    for _ in 0..64 {
        steps.step(1);
    }
    assert_eq!(
        steps.pc.0.lock().opened,
        ["a"],
        "the old one is still there"
    );
    assert_eq!(steps.say(), Say::Unplug);
    assert_eq!(steps.runner.ways.told().trouble, Some(Trouble::Stuck));

    // The buttons work, and so does another iPad.
    steps.runner.cable.state.lock().orders.push(Order::UseWifi);
    steps.pc.0.lock().ipads.insert("b");
    for _ in 0..4 {
        steps.step(1);
    }
    assert_eq!(steps.say(), Say::Failed);
    assert_eq!(steps.own(), ["b"]);

    // And the same one, once it is plugged in again.
    steps.pc.0.lock().ipads.remove("a");
    steps.step(0);
    steps.pc.0.lock().ipads.insert("a");
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.own().len(), 2);
}

/// The log and the diagnostics name what happened. A closing that takes a
/// moment is no driver that hangs, and costs no more than that moment.
#[test]
fn a_connection_that_ended_is_called_that_and_back_at_once() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        closing_hangs: Some("a"),
        ..FakeState::default()
    });
    for _ in 0..8 {
        steps.step(0);
    }
    steps.pc.0.lock().pipes[0].close();
    let own = steps.runner.cable.state.lock();
    let mux = Arc::clone(&own.own.values().next().unwrap().mux);
    drop(own);
    while mux.dead().is_none() {
        std::thread::yield_now();
    }
    // The next look may come a second later.
    steps.now += Duration::from_millis(750);
    steps.pc.0.lock().closing_hangs = None;
    steps.step(1);
    let (number, _) = steps.runner.closing["a"];
    for _ in 0..3 {
        steps.step(1);
    }
    assert_eq!(steps.own().len(), 0, "the old one is still being closed");
    let closed = News::Closed("a".into(), number);
    steps.runner.news.0.send(closed).unwrap();
    for _ in 0..3 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);
    assert_eq!(steps.runner.ways.told().trouble, Some(Trouble::Ended));
}

/// It is only back once its app can be called.
#[test]
fn the_window_goes_once_the_ipad_answers_a_call() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        refuses: Some(5),
        ..FakeState::default()
    });
    for _ in 0..80 {
        steps.step(0);
    }
    assert_eq!(steps.say(), Say::Sorry);
    steps.pc.0.lock().refuses = None;
    for _ in 0..40 {
        steps.step(0);
    }
    assert_eq!((steps.own().len(), steps.say()), (1, Say::Sorry));
    let cable = Arc::clone(&steps.runner.cable);
    let number = *cable.own().keys().next().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _stream = runtime.block_on(cable.connect(number)).unwrap();
    steps.step(0);
    assert_eq!(steps.say(), Say::Nothing);
}

/// Windows didn't give us the event: maybe it does a moment later.
#[test]
fn the_event_is_asked_for_again() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        no_event: true,
        ..FakeState::default()
    });
    for _ in 0..80 {
        steps.step(0);
    }
    assert_eq!(steps.say(), Say::Sorry);
    assert_eq!(steps.runner.ways.told().trouble, Some(Trouble::Event));
    steps.pc.0.lock().no_event = false;
    for _ in 0..12 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);
}

/// The word from afar reaches the thread, and what others ask of the cable.
#[test]
fn the_switch_from_afar_works_while_the_app_runs() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        ..FakeState::default()
    });
    steps.step(0);
    let asked = steps.pc.0.lock().settings_asked;
    assert_eq!((asked, steps.own().len()), (1, 0), "before it is taken");
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.pc.0.lock().settings_asked, 1);
    steps.runner.cable.is_this_thread_s();
    let fetched = |value: bool| {
        let config = serde_json::json!({ "schema": 1, "cable_uses_apple_devices": value });
        let manifest = serde_json::json!({ "schema": 1, "windows": { "config": config } });
        crate::remote_config::fetched(&serde_json::to_vec(&manifest).unwrap(), None);
    };
    fetched(false);
    assert!(without_apple_devices());
    for _ in 0..2 {
        // Back on only with the next start.
        fetched(true);
        fetched(false);
        assert!(!without_apple_devices() && !steps.runner.cable.is_on());
    }
    steps.pc.0.lock().ipads.insert("b");
    for _ in 0..80 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);
}

/// Apple's tunnels to it are still open, says who looks after them.
#[test]
fn an_ipad_apple_still_has_tunnels_to_is_not_opened() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        ..FakeState::default()
    });
    let cable = Arc::clone(&steps.runner.cable);
    cable.tunnels(HashSet::from(["a".into()]));
    for _ in 0..12 {
        steps.step(0);
    }
    assert!(steps.pc.0.lock().opened.is_empty());
    cable.tunnels(HashSet::new());
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);
}

/// The answer to a try from before the cable was pulled out isn't one to the
/// try after it.
#[test]
fn an_answer_that_comes_after_the_replug_is_let_go() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        opening_hangs: Some("a"),
        ..FakeState::default()
    });
    for _ in 0..4 {
        steps.step(1);
    }
    let (late, _) = *steps.runner.opening.values().next().unwrap();
    let old = Arc::new(StandIn::new(Manners::default()));
    let mux = Mux::start(old.clone(), PATIENCE).unwrap();
    steps.pc.0.lock().ipads.clear();
    steps.step(0);
    steps.pc.0.lock().ipads.insert("a");
    for _ in 0..4 {
        steps.step(1);
    }
    let news = News::Opened("a".into(), late, Ok(mux));
    steps.runner.news.0.send(news).unwrap();
    steps.step(1);
    assert!(steps.own().is_empty());
    comes_back(move || {
        while Arc::strong_count(&old) > 1 {
            std::thread::yield_now();
        }
    });
}

/// Right after the sign-in Apple's service is only on its way.
#[test]
fn apple_s_service_gets_its_time_after_the_sign_in_unless_somebody_asks() {
    let new = |wish| {
        let steps = Steps::new(FakeState {
            ipads: BTreeSet::from(["a"]),
            service_comes: true,
            ..FakeState::default()
        });
        steps.runner.cable.wish(wish);
        steps.runner.cable.state.lock().answered.push("a".into());
        steps
    };
    let mut steps = new(Wish::Nobody);
    for _ in 0..100 {
        steps.step(0);
    }
    assert!(!steps.pc.0.lock().held);
    assert_eq!(steps.say(), Say::Nothing, "and the clock doesn't run");
    let listed = HashSet::from(["a".to_string()]);
    steps.runner.cable.service(Some(listed));
    steps.step(0);
    assert_eq!(steps.runner.ways.told().way, Way::Apple);
    // It goes again: that is no sign-in any more.
    steps.runner.cable.service(None);
    for _ in 0..40 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);

    // It never came.
    let mut steps = new(Wish::Nobody);
    steps.step(0);
    steps.pc.0.lock().service_comes = false;
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"]);

    let mut steps = new(Wish::Person {
        iphone: Some(false),
    });
    for _ in 0..4 {
        steps.step(0);
    }
    assert_eq!(steps.own(), ["a"], "somebody waits for it");
}

/// Our app has answered once, so the iPad comes by itself from then on.
#[test]
fn an_ipad_that_used_our_app_is_known_until_it_is_forgotten() {
    let mut steps = Steps::new(FakeState {
        ipads: BTreeSet::from(["a"]),
        ..FakeState::default()
    });
    let cable = Arc::clone(&steps.runner.cable);
    cable.wish(Wish::Nobody);
    let replug = |steps: &mut Steps| {
        steps.pc.0.lock().ipads.clear();
        steps.step(0);
        steps.pc.0.lock().ipads.insert("a");
        for _ in 0..8 {
            steps.step(0);
        }
        steps.own().len()
    };
    assert_eq!(replug(&mut steps), 0);
    cable.wish(Wish::Person {
        iphone: Some(false),
    });
    assert_eq!(replug(&mut steps), 1);
    cable.wish(Wish::Nobody);
    assert_eq!(replug(&mut steps), 0, "it never answered");
    cable.answered("a");
    assert_eq!(replug(&mut steps), 1);
    cable.state.lock().forget = true;
    assert_eq!(replug(&mut steps), 0);
}

/// A real iPad once heard nothing more while everything looked connected.
#[tokio::test]
async fn an_ipad_that_goes_deaf_in_the_middle_is_opened_again() {
    let pc = FakePc::default();
    pc.0.lock().ipads.insert("a");
    let cable = Cable::start(pc.clone(), true, Known::default(), |_| {});
    cable.wish(Wish::Person {
        iphone: Some(false),
    });
    cable.service(None);
    reaches("our own way", || !cable.own().is_empty()).await;
    let number = *cable.own().keys().next().unwrap();
    let stream = cable.connect(number).await.unwrap();
    let peer = PeerId::usb(number);
    let link = FramedLink::connect(stream, peer, Arc::default());
    let mut link = link.await.unwrap();
    pc.0.lock().pipes[0].go_deaf();
    let ping = eternal_wire::v2::control::encode_control(
        7,
        1,
        &eternal_wire::v2::control::ControlMessage::Ping(eternal_wire::v2::control::Ping {
            t1_us: 1,
        }),
    );
    link.send(peer, &ping).await.unwrap();
    assert!(link.receive().await.is_err(), "the tunnel ends");
    reaches("it is opened again", || {
        cable.own().keys().any(|again| *again != number)
    })
    .await;
    let again = *cable.own().keys().next().unwrap();
    cable.connect(again).await.unwrap();
}

/// One that says nothing at all may be locked: its tunnel stays, somebody who
/// looks at our window reads what to do, and it goes on when it wakes.
#[tokio::test]
async fn an_ipad_that_falls_asleep_keeps_its_connection() {
    let pc = FakePc::default();
    pc.0.lock().ipads.insert("a");
    let says = Arc::new(Mutex::new(Say::Nothing));
    let said = Arc::clone(&says);
    let cable = Cable::start(pc.clone(), true, Known::default(), move |view| {
        *said.lock() = view.say;
    });
    cable.wish(Wish::Person {
        iphone: Some(false),
    });
    cable.service(None);
    reaches("our own way", || !cable.own().is_empty()).await;
    let number = *cable.own().keys().next().unwrap();
    let mut stream = cable.connect(number).await.unwrap();
    stream.write_all(PREAMBLE).await.unwrap();
    let pipe = Arc::clone(&pc.0.lock().pipes[0]);
    pipe.sleep();
    stream.write_all(b"are you there").await.unwrap();
    reaches("it says what to do", || *says.lock() == Say::Unlock).await;
    pipe.wake();
    let mut answer = [0; 13];
    stream.read_exact(&mut answer).await.unwrap();
    assert_eq!(&answer, b"are you there");
    reaches("all is well", || *says.lock() == Say::Nothing).await;
    assert_eq!(cable.own().into_keys().collect::<Vec<_>>(), [number]);
    assert_eq!(pc.0.lock().opened, ["a"]);
}

/// A link over our own way to a stand-in that sends back whatever it gets.
/// What it returns puts the iPad to sleep and waits until that is noticed.
pub(crate) async fn a_link_over_our_own_way(
) -> (FramedLink, PeerId, impl AsyncFnOnce(&FramedLink, &[u8])) {
    let pipe = Arc::new(StandIn::new(Manners::default()));
    let mux = Mux::start(Arc::clone(&pipe) as Arc<dyn Pipe>, PATIENCE).unwrap();
    let peer = PeerId::usb(FIRST_NUMBER);
    let stream = mux.connect(APP_PORT).await.unwrap();
    let link = FramedLink::connect(stream, peer, Arc::default());
    let link = link.await.unwrap();
    (
        link,
        peer,
        async move |link: &FramedLink, datagram: &[u8]| {
            pipe.sleep();
            link.send(peer, datagram).await.unwrap();
            let mut now = Instant::now();
            reaches("an answer is due", || {
                now += Duration::from_secs(1);
                mux.check(now);
                mux.is_silent()
            })
            .await;
        },
    )
}

/// A cable with one iPad that a person asked for, for the tests of others.
/// Closing its stand-in ends the connection; the iPad stays plugged in.
pub(crate) fn cable_with_an_ipad() -> (Arc<Cable>, impl Fn()) {
    let pc = FakePc::default();
    pc.0.lock().ipads.insert("a");
    let cable = Cable::start(pc.clone(), true, Known::default(), |_| {});
    cable.wish(Wish::Person {
        iphone: Some(false),
    });
    (cable, move || {
        let pipe = pc.0.lock().pipes.last().cloned();
        pipe.unwrap().close();
    })
}

/// A PC with one iPad for the tests of others, in a time of its own that only
/// they move.
pub(crate) struct Bench(Steps);

impl Bench {
    /// Our own way takes its iPad, whose cable is kept by `key`.
    pub(crate) fn new(key: &'static str) -> Self {
        let ipads = BTreeSet::from([key]);
        Self(Steps::new(FakeState {
            ipads,
            ..FakeState::default()
        }))
    }

    /// It is the cable of this thread's PC, too.
    pub(crate) fn cable(&self) -> &'static Arc<Cable> {
        self.0.runner.cable.is_this_thread_s();
        Box::leak(Box::new(Arc::clone(&self.0.runner.cable)))
    }

    pub(crate) fn knows(&self, key: &str) -> bool {
        self.0.runner.known.has(key)
    }

    pub(crate) fn has_tunnels_through_apple(&self) -> bool {
        !self.0.runner.cable.state.lock().tunnels.is_empty()
    }

    pub(crate) fn passes(&mut self, seconds: u64) {
        for _ in 0..seconds * 4 {
            self.0.step(0);
        }
    }

    pub(crate) fn sleeps(&mut self) {
        self.0.now += Duration::from_secs(3600);
    }

    /// Windows shows the iPad, or not.
    pub(crate) fn shows(&mut self, ipad: Option<&'static str>) {
        self.0.pc.0.lock().ipads = ipad.into_iter().collect();
    }
}

#[test]
fn both_ways_know_an_ipad_by_the_same_name() {
    let (windows, service) = ("0000AAAA1111222233334444", "0000AAAA-1111222233334444");
    assert_eq!(key(windows), key(service));
}
