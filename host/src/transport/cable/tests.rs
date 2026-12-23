use std::collections::{BTreeSet, HashSet};
use std::io;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::mux::{packet, read_tcp, Mux, Pipe, Splitter, Tcp, ACK, TCP};
use super::stand_in::{Manners, StandIn, ECHO, SINK};
use super::way::{Act, NotInstalled, Order, Plugged, Say, Service, Trouble, Way, Ways, LIMIT};
use super::*;
use crate::transport::link::{FramedLink, Link, PeerId};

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
    assert_eq!(started.err().unwrap().kind(), io::ErrorKind::TimedOut);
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
    two.write(Vec::new()).unwrap();
    assert!(two.deaf(), "the stand-in notices");

    let ipad = Arc::new(StandIn::new(Manners::default()));
    let mux = Mux::start(ipad.clone(), PATIENCE).unwrap();
    let mut echo = mux.connect(ECHO).await.unwrap();
    // With what is in front of the data, the first fills its USB packets.
    for len in [512 - 36, 1, 200_000] {
        let sent = vec![7; len];
        let (mut reader, mut writer) = tokio::io::split(&mut echo);
        let mut got = vec![0; len];
        let both = async { tokio::try_join!(writer.write_all(&sent), reader.read_exact(&mut got)) };
        let done = tokio::time::timeout(PATIENCE, both).await;
        assert!(!ipad.deaf(), "two writes at once, at {len} bytes");
        done.unwrap().unwrap();
        assert!(got == sent);
    }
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
    comes: Option<Duration>,
}

struct FakeIpad {
    key: &'static str,
    driver: bool,
    port: bool,
    arrived: Duration,
    /// Opened by us.
    ours: bool,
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
        }
    }

    fn plug(&mut self, key: &'static str) {
        self.ipads.push(FakeIpad {
            key,
            driver: true,
            port: false,
            arrived: self.now,
            ours: false,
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
        if self.comes.is_some_and(|at| self.now >= at) {
            self.comes = None;
            self.service = Some(HashSet::new());
        }
        // Apple's driver looks every five seconds after the arrival.
        let event = self.held || self.service.is_some();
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
                driver: ipad.driver,
                port: ipad.port.then(|| format!("path of {}", ipad.key)),
                arrived: Some(self.now - ipad.arrived),
            })
            .collect();
        let service = self.service.clone().map_or(Service::Away, Service::Lists);
        let acts = self.ways.look(self.now, service, &plugged);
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
                        self.comes = Some(self.now + Duration::from_millis(3_600));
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
        self.ways.ended(key);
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
/// when the driver brings the interface back.
#[test]
fn apple_devices_takes_over_at_the_right_moment() {
    let mut world = World::new();
    world.answer = Err(Trouble::Refused);
    world.plug("a");
    world.until(20, |world| world.say() == Say::Sorry);
    world.done();
    world.order(Order::UseApple);
    assert_eq!(world.say(), Say::Starting);
    let took = world.until(20, |world| world.ways.told().way == Way::Apple);
    assert!(took < Duration::from_secs(16), "{took:?}");
    assert_eq!(world.done(), ["let go", "start service"]);
    world.step();
    assert_eq!(world.say(), Say::Nothing);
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

// ── The thread that does it ─────────────────────────────────────────────────

/// A PC whose iPads are stand-ins and appear as soon as the event is held.
#[derive(Clone, Default)]
struct FakePc(Arc<Mutex<FakeState>>);

#[derive(Default)]
struct FakeState {
    ipads: BTreeSet<&'static str>,
    held: bool,
    manners: Manners,
    pipes: Vec<Arc<StandIn>>,
    log: Vec<&'static str>,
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
                arrived: None,
            })
            .collect()
    }
    fn hold(&mut self) -> io::Result<()> {
        self.0.lock().held = true;
        Ok(())
    }
    fn let_go(&mut self) {
        self.0.lock().held = false;
    }
    fn open(&self) -> OpenPipe {
        let state = Arc::clone(&self.0);
        Arc::new(move |_| {
            let mut state = state.lock();
            let pipe = Arc::new(StandIn::new(state.manners));
            state.pipes.push(Arc::clone(&pipe));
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
    let cable = Cable::start(pc.clone(), true, move |view| seen.lock().push(view));
    pc.0.lock().ipads.insert("a");
    cable.service(None);
    tokio::time::timeout(Duration::from_secs(30), cable.changed())
        .await
        .expect("our own way");
    let own = cable.own();
    let (number, key) = own.iter().next().unwrap();
    assert_eq!((own.len(), key.as_str()), (1, "a"));
    assert!(cable.here().contains("a"));
    let mut tunnel = cable.connect(*number).await.unwrap();
    let hello = [&super::super::link::PREAMBLE[..], b"hello"].concat();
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

#[test]
fn both_ways_know_an_ipad_by_the_same_name() {
    let (windows, service) = ("0000AAAA1111222233334444", "0000AAAA-1111222233334444");
    assert_eq!(key(windows), key(service));
}
