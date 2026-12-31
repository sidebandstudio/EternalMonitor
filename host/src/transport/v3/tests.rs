//! The v3 host against a real credential store and the reference iPad
//! (`eternal_wire::v3::client`), in memory: commits, acks after the write,
//! sealed heartbeats, input through the v2 session, reconnects, roaming,
//! the three record operations, and crashes inside each of them.

use super::super::cable;
use super::super::link::{Line, Link};
use super::super::usb::TransportLinks;
use super::*;
use std::net::SocketAddr;

use eternal_credstore::keyring::MemKeyring;
use eternal_credstore::testing::{check_invariants, Live, Store, World};
use eternal_credstore::{Disk, NewRecord, Recovery};
use eternal_wire::v2::control::{
    encode_control, DeviceAsk, DeviceState, DeviceWish, FailedReason, HelloAck, InputEvent,
    ScreenState, StreamConfig, DEVICE_ALLOWS, DEVICE_NAME, DEVICE_SENDS_INPUT,
    DEVICE_SETTINGS_VERSION, FEATURE_ONLY_DECK, FEATURE_TABLET, HOSTCAP_CONTIGUOUS_FRAME_SEQ,
    HOSTCAP_V3,
};
use eternal_wire::v3::client::{Client, ClientClose, ClientConfig, ClientKey, ClientOutput};
use eternal_wire::v3::code::{CodeClient, CodeEvent};
use eternal_wire::v3::wire::{media_datagram, HelloPayload, PairHello, RecordState};
use eternal_wire::v3::SeededRandom;

use crate::pairing::Pairing;

mod every_role;
mod whole_pc;

const HOST_ID: Id16 = [0xB0; 16];
const DAY_S: u64 = 24 * 60 * 60;
/// The wall clock at the start of every test, in seconds.
const WALL_S: u64 = 1_800_000_000;
const STEP: Duration = Duration::from_millis(10);

fn id(n: u8) -> Id16 {
    [n; 16]
}

fn key(n: u8) -> Key32 {
    [n; 32]
}

struct TestConfig;

thread_local! {
    /// Whether [`TestConfig`]'s PC is a graphics tablet.
    static TABLET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl ConfigSource for TestConfig {
    fn tablet_mode(&self) -> bool {
        TABLET.get()
    }

    fn stream_config(&self) -> StreamConfig {
        StreamConfig {
            stream_epoch: 1,
            width: 1920,
            height: 1080,
            fps: 60,
            codec: 0,
            flags: 0,
            bitrate_bps: 10_000_000,
        }
    }

    fn host_name(&self) -> String {
        "PC".into()
    }

    fn host_caps(&self) -> u16 {
        HOSTCAP_DEVICE_SETTINGS
    }
}

/// From 0xB0 on a device may only show the screen, from 0xC0 on only control
/// the host from beside it.
fn record(dev: u8, slot: u8, replaces: Option<u8>) -> NewRecord {
    NewRecord {
        dev_id: id(dev),
        slot_id: id(slot),
        key: Box::new(Zeroizing::new(key(dev))),
        replaces: replaces.map(id),
        device_name: format!("iPad {dev}"),
        rights: match dev {
            0xC0.. => RIGHT_CONTROLS,
            0xB0.. => RIGHT_SCREEN,
            _ => RIGHT_SCREEN | RIGHT_CONTROLS,
        },
    }
}

/// A world holding `records` (dev, slot, replaces, active, days old) at
/// rest.
fn world(records: &[(u8, u8, Option<u8>, bool, u64)]) -> World {
    let empty = World {
        keyring: MemKeyring::flushing(),
        ..World::default()
    };
    let (mut store, _, live) = empty.open();
    for &(dev, slot, replaces, active, days) in records {
        store
            .add_pending(record(dev, slot, replaces), WALL_S - days * DAY_S)
            .unwrap();
        if active {
            store.finalize(&id(dev)).unwrap();
        }
    }
    drop(store);
    live.at_rest()
}

/// The host, its v2 session and its store.
struct Rig {
    host: V3Host,
    session: Session,
    /// `None` once it couldn't reopen.
    store: Option<Store>,
    live: Live,
    start: Instant,
    now: Duration,
    /// Jobs wait for [`Rig::pump`] instead of running at once.
    hold_jobs: bool,
    /// A failed step is a passing fault: the writer's reopen succeeds.
    /// Otherwise the store stays failed.
    transient: bool,
    /// Everything the host decided, merged.
    actions: Vec<Actions>,
}

impl Rig {
    fn new(world: &World) -> Self {
        let (store, _, live) = world.open();
        Self::with(store, live)
    }

    fn with(store: Store, live: Live) -> Self {
        Self::with_cookies(store, live, CookieMode::UnderLoad)
    }

    fn with_cookies(store: Store, live: Live, cookies: CookieMode) -> Self {
        let start = Instant::now();
        let mut session = Session::new(100);
        session.set_connections(Connections::V3);
        let host = V3Host::with_cookies(
            HOST_ID,
            Some(store.snapshot()),
            Pairings::Ready,
            Box::new(SeededRandom::new(9)),
            start,
            WALL_S * 1_000_000,
            cookies,
        );
        Self {
            host,
            session,
            store: Some(store),
            live,
            start,
            now: Duration::ZERO,
            hold_jobs: false,
            transient: true,
            actions: Vec::new(),
        }
    }

    fn at(&self) -> Instant {
        self.start + self.now
    }

    /// The store, while it's open.
    fn store(&self) -> &Store {
        self.store.as_ref().expect("the store is open")
    }

    /// Runs every job the host handed out, as the writer does: in order,
    /// reopening the store after a failure that needs it.
    fn pump(&mut self) -> Vec<(PeerId, Vec<u8>)> {
        let mut sends = Vec::new();
        while let Some(more) = self.pump_one() {
            sends.extend(more);
        }
        sends
    }

    /// Runs the oldest job only; `None` with none queued.
    fn pump_one(&mut self) -> Option<Vec<(PeerId, Vec<u8>)>> {
        let job = self.host.outbox.pop_front()?;
        let done = match self.store.as_mut() {
            Some(store) => {
                let mut done = run_job(store, job);
                if self.transient {
                    self.live.steps.crash_at.set(None);
                }
                super::settle(&mut self.store, &mut done, Box::new(SeededRandom::new(11)));
                done
            }
            None => run_and_settle(&mut self.store, job, || Box::new(SeededRandom::new(11))),
        };
        if let Some(store) = &self.store {
            check_invariants(store);
        }
        let at = self.at();
        let actions = self.host.job_done(&mut self.session, done, &TestConfig, at);
        Some(self.take(actions))
    }

    fn take(&mut self, mut actions: Actions) -> Vec<(PeerId, Vec<u8>)> {
        let mut sends = std::mem::take(&mut actions.replies);
        if let Some(Goodbye { peer, state, bye }) = actions.goodbye.take() {
            sends.extend(
                state
                    .into_iter()
                    .chain([bye])
                    .map(|datagram| (peer, datagram)),
            );
        }
        self.actions.push(actions);
        sends
    }

    fn receive(&mut self, from: SocketAddr, datagram: &[u8]) -> Vec<(PeerId, Vec<u8>)> {
        self.receive_on(PeerId::udp(from), datagram)
    }

    fn receive_on(&mut self, from: PeerId, datagram: &[u8]) -> Vec<(PeerId, Vec<u8>)> {
        let at = self.at();
        let v3 = self
            .host
            .handle_datagram(&mut self.session, from, datagram, &TestConfig, at);
        // As [`handle_v2`] does.
        let actions = v3.unwrap_or_else(|| {
            let (header, message) = eternal_wire::v2::control::parse_control(datagram).unwrap();
            let len = datagram.len();
            let mut actions =
                self.session
                    .handle_datagram(from, &header, message, len, &TestConfig, at);
            self.host.seal(&self.session, at, &mut actions);
            actions
        });
        let mut sends = self.take(actions);
        if !self.hold_jobs {
            sends.extend(self.pump());
        }
        sends
    }

    /// The transport's tick: the session's (with its heartbeat), sealed,
    /// then the session table's.
    fn tick(&mut self, heartbeat: bool) -> Vec<(PeerId, Vec<u8>)> {
        let at = self.at();
        let mut actions = self.session.tick(&TestConfig, heartbeat, at);
        self.host.seal(&self.session, at, &mut actions);
        actions.merge(self.host.tick(&mut self.session, &TestConfig, at));
        let mut sends = self.take(actions);
        if !self.hold_jobs {
            sends.extend(self.pump());
        }
        sends
    }

    fn remove(&mut self, dev_ids: &[Id16]) -> Vec<(PeerId, Vec<u8>)> {
        let at = self.at();
        let actions = self
            .host
            .remove(&mut self.session, dev_ids, &TestConfig, at);
        let mut sends = self.take(actions);
        sends.extend(self.pump());
        sends
    }

    fn any_action(&self, f: impl Fn(&Actions) -> bool) -> bool {
        self.actions.iter().any(f)
    }

    fn state(&self, dev: u8) -> Option<RecordState> {
        self.store()
            .records()
            .into_iter()
            .find(|r| r.dev_id == id(dev))
            .map(|r| r.state)
    }

    fn tombstoned(&self, dev: u8) -> bool {
        self.store()
            .tombstones()
            .iter()
            .any(|(_, ids)| ids.contains(&id(dev)))
    }
}

type Sends = Vec<(PeerId, Vec<u8>)>;

/// The reference iPad at an address.
struct Pad {
    client: Client,
    addr: SocketAddr,
    /// On this cable instead.
    cable: Option<PeerId>,
    /// Everything it reported, other than sends.
    seen: Vec<ClientOutput>,
}

impl Pad {
    fn new(port: u16) -> Self {
        Self::with_features(port, FEATURE_WANTS_INPUT)
    }

    fn with_features(port: u16, feature_caps: u16) -> Self {
        Self::with_hello(port, |hello| hello.feature_caps = feature_caps)
    }

    fn with_hello(port: u16, change: impl FnOnce(&mut HelloPayload)) -> Self {
        let mut hello = HelloPayload {
            listen_port: port,
            feature_caps: FEATURE_WANTS_INPUT,
            screen_px_w: 2732,
            screen_px_h: 2048,
            device_id: 77,
            device_name: "Test iPad".into(),
            ..Default::default()
        };
        change(&mut hello);
        Self {
            client: Client::new(
                ClientConfig::new(HOST_ID),
                hello,
                Box::new(SeededRandom::new(u64::from(port))),
            ),
            addr: SocketAddr::from(([10, 0, 0, 5], port)),
            cable: None,
            seen: Vec::new(),
        }
    }

    fn peer(&self) -> PeerId {
        self.cable.unwrap_or(PeerId::udp(self.addr))
    }

    fn clock(rig: &Rig) -> u64 {
        WALL_S * 1_000_000 + u64::try_from(rig.now.as_micros()).unwrap()
    }

    fn live(&self) -> Option<u32> {
        self.client.live_session()
    }

    fn saw(&self, f: impl Fn(&ClientOutput) -> bool) -> bool {
        self.seen.iter().any(f)
    }

    /// What the host turned it away with last.
    fn declined(&self) -> Option<&Declined> {
        self.seen.iter().rev().find_map(|o| match o {
            ClientOutput::Declined { declined, .. } => Some(declined),
            _ => None,
        })
    }

    fn delivered(&self, inner_type: u8) -> usize {
        self.seen
            .iter()
            .filter(
                |o| matches!(o, ClientOutput::Deliver { inner_type: t, .. } if *t == inner_type),
            )
            .count()
    }
}

/// Carries datagrams both ways until nothing is in flight.
fn settle(rig: &mut Rig, pad: &mut Pad, outputs: Vec<ClientOutput>) {
    let mut to_host: VecDeque<Vec<u8>> = VecDeque::new();
    let absorb = |pad: &mut Pad, outputs: Vec<ClientOutput>, to_host: &mut VecDeque<Vec<u8>>| {
        for output in outputs {
            match output {
                ClientOutput::Send(datagram) => to_host.push_back(datagram),
                other => pad.seen.push(other),
            }
        }
    };
    absorb(pad, outputs, &mut to_host);
    while let Some(datagram) = to_host.pop_front() {
        for (to, reply) in rig.receive_on(pad.peer(), &datagram) {
            assert_eq!(to.link, pad.peer().link);
            let clock = Pad::clock(rig);
            let outputs = pad.client.handle_datagram(rig.now, &reply, clock);
            absorb(pad, outputs, &mut to_host);
        }
    }
}

/// Hands host datagrams to the iPad and carries on.
fn to_pad(rig: &mut Rig, pad: &mut Pad, sends: Vec<(PeerId, Vec<u8>)>) {
    let clock = Pad::clock(rig);
    let mut outputs = Vec::new();
    for (to, datagram) in sends {
        assert_eq!(to.link, pad.peer().link);
        outputs.extend(pad.client.handle_datagram(rig.now, &datagram, clock));
    }
    settle(rig, pad, outputs);
}

/// Over our own way to the cable: the first packets, before anything is agreed,
/// and the sealed ones after them arrive whole in both directions, and one
/// that isn't confirmed counts as due like any other.
#[tokio::test]
async fn a_private_connection_goes_our_own_way_over_the_cable() {
    let (mut link, cable, falls_asleep) = cable::tests::a_link_over_our_own_way().await;
    let mut rig = Rig::new(&world(&[(0x21, 2, None, false, 0)]));
    let mut pad = Pad::new(50_000);
    pad.cable = Some(cable);
    // The other end sends everything back, so each packet goes both ways.
    let mut carry = async |datagram: Vec<u8>| {
        link.send(cable, &datagram).await.unwrap();
        assert_eq!(link.receive().await.unwrap(), (cable, datagram.clone()));
        link.heard(&datagram);
        assert_eq!(link.line(), Line::Used);
    };
    let clock = Pad::clock(&rig);
    let key = ClientKey {
        dev_id: id(0x21),
        k_dev: key(0x21),
    };
    let mut outputs = VecDeque::from(pad.client.connect(rig.now, key, clock));
    let mut carried = 0;
    let mut last = Vec::new();
    while let Some(output) = outputs.pop_front() {
        let ClientOutput::Send(datagram) = output else {
            continue;
        };
        carry(datagram.clone()).await;
        let mut replies = rig.receive_on(cable, &datagram);
        replies.extend(rig.pump());
        for (to, reply) in replies {
            assert_eq!(to.link, cable.link);
            carry(reply.clone()).await;
            carried += 1;
            let clock = Pad::clock(&rig);
            outputs.extend(pad.client.handle_datagram(rig.now, &reply, clock));
            last = reply;
        }
    }
    assert!(carried >= 2, "{carried} answers");
    assert!(pad.live().is_some());
    falls_asleep(&link, &last).await;
}

/// Sends a pairing message 1 and gives back what answers it, after the
/// cookie round trip if the host asks for one.
fn pair_msg1(rig: &mut Rig, from: SocketAddr, ipad: &mut PairingClient) -> Vec<(PeerId, Vec<u8>)> {
    let first = rig.receive(from, ipad.msg1());
    match first.as_slice() {
        [(_, reply)] => match ipad.handle_cookie(reply) {
            Some(msg1) => rig.receive(from, &msg1),
            None => first,
        },
        _ => first,
    }
}

/// Moves time on in steps, ticking both sides like the real loops do.
fn advance(rig: &mut Rig, pad: &mut Pad, by: Duration) {
    let end = rig.now + by;
    while rig.now < end {
        rig.now += STEP;
        let ms = rig.now.as_millis();
        let heartbeat = ms.is_multiple_of(1000);
        if ms.is_multiple_of(250) || heartbeat {
            let sends = rig.tick(heartbeat);
            to_pad(rig, pad, sends);
        }
        let clock = Pad::clock(rig);
        let outputs = pad.client.poll(rig.now, clock);
        settle(rig, pad, outputs);
    }
}

fn connect(rig: &mut Rig, pad: &mut Pad, dev: u8) {
    let clock = Pad::clock(rig);
    let outputs = pad.client.connect(
        rig.now,
        ClientKey {
            dev_id: id(dev),
            k_dev: key(dev),
        },
        clock,
    );
    settle(rig, pad, outputs);
}

fn input(event_id: u32) -> InputEvent {
    InputEvent {
        input_ver: 1,
        kind: crate::input::KIND_TOUCH,
        phase: crate::input::PHASE_BEGAN,
        buttons: 1,
        event_id,
        x_norm: 100,
        y_norm: 100,
        pressure_x1000: 0,
        scroll_dx: 0,
        scroll_dy: 0,
        keycode: 0,
        modifiers: 0,
        client_time_us: 0,
        tilt_x: 0,
        tilt_y: 0,
    }
}

fn send_input(rig: &mut Rig, pad: &mut Pad, event_id: u32) -> Option<(u32, InputEvent)> {
    let event = input(event_id);
    let body = &encode_control(0, 0, &ControlMessage::InputEvent(event))[CONTROL_HEADER_SIZE..];
    let record = pad
        .client
        .seal(rig.now, PacketType::InputEvent as u8, body)
        .expect("live");
    rig.actions.clear();
    let sends = rig.receive(pad.addr, &record);
    to_pad(rig, pad, sends);
    rig.actions.iter().find_map(|a| a.input)
}

#[test]
fn a_commit_streams_at_once_and_acks_after_the_write() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, false, 0)]));
    rig.hold_jobs = true;
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);

    // Committed: streaming, cut over, an IDR, before anything is durable.
    let session_id = rig.session.v3_session_id().expect("committed");
    assert!(rig.any_action(|a| a.force_idr));
    assert!(rig.any_action(|a| a.new_target == Some(PeerId::udp(pad.addr))));
    assert_eq!(rig.state(0x21), Some(RecordState::Pending));
    assert!(
        !pad.saw(|o| matches!(o, ClientOutput::Status { .. })),
        "no ack before the write"
    );

    // The write lands: Finalize made it active, and only now the ack.
    let sends = rig.pump();
    assert_eq!(rig.state(0x21), Some(RecordState::Active));
    assert!(rig.store().snapshot().last_committed_timestamp(&id(0x21)) > 0);
    to_pad(&mut rig, &mut pad, sends);
    assert_eq!(pad.live(), Some(session_id));
    assert!(pad.saw(|o| matches!(o, ClientOutput::Status { status, .. }
        if status.held == vec![(id(0x21), RecordState::Active)])));
    rig.host.table().check_invariants();
}

#[test]
fn heartbeats_go_sealed_and_keep_a_quiet_session_alive() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");

    // Ten seconds with no input: the iPad's own 3 s liveness check, which
    // counts only what the host sends, never fires, because the host's
    // heartbeat arrives sealed every second.
    let sends = rig.tick(true);
    for (_, datagram) in &sends {
        assert_eq!(
            datagram[3],
            eternal_wire::v3::SEALED_TYPE,
            "nothing in the clear"
        );
    }
    to_pad(&mut rig, &mut pad, sends);
    let before = pad.delivered(PacketType::Heartbeat as u8);
    // The iPad reports every 500 ms, as the real one does, which keeps the
    // host's side alive.
    for _ in 0..20 {
        advance(&mut rig, &mut pad, Duration::from_millis(500));
        let report = eternal_wire::v2::control::ReceiverReport {
            frames_complete: 1,
            ..Default::default()
        };
        let body =
            &encode_control(0, 0, &ControlMessage::ReceiverReport(report))[CONTROL_HEADER_SIZE..];
        let record = pad
            .client
            .seal(rig.now, PacketType::ReceiverReport as u8, body)
            .unwrap();
        let sends = rig.receive(pad.addr, &record);
        to_pad(&mut rig, &mut pad, sends);
    }
    assert!(pad.delivered(PacketType::Heartbeat as u8) >= before + 9);
    assert_eq!(pad.live(), Some(session_id));
    assert!(!pad.saw(|o| matches!(o, ClientOutput::Closed { .. })));
}

#[test]
fn input_reaches_the_session_only_sealed() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");

    let (relayed_session, event) = send_input(&mut rig, &mut pad, 41).expect("relayed");
    assert_eq!((relayed_session, event.event_id), (session_id, 41));

    // The same message in the clear, naming the live session, is dropped:
    // the session id in a record header proves nothing.
    let forged = encode_control(session_id, 9, &ControlMessage::InputEvent(input(42)));
    rig.actions.clear();
    let sends = rig.receive(pad.addr, &forged);
    assert!(sends.is_empty());
    assert!(!rig.any_action(|a| a.input.is_some()));

    // A replayed record is dropped too.
    let record = {
        let body =
            &encode_control(0, 0, &ControlMessage::InputEvent(input(43)))[CONTROL_HEADER_SIZE..];
        pad.client
            .seal(rig.now, PacketType::InputEvent as u8, body)
            .unwrap()
    };
    rig.actions.clear();
    rig.receive(pad.addr, &record);
    assert!(rig.any_action(|a| a.input.is_some()));
    rig.actions.clear();
    rig.receive(pad.addr, &record);
    assert!(!rig.any_action(|a| a.input.is_some()), "a replay");
}

fn v2_hello() -> Vec<u8> {
    hello(2, [0; 16])
}

/// A HELLO2 as an iPad of 0.4 and later sends it with `proto_max` 3.
fn hello(proto_max: u8, auth_token: Id16) -> Vec<u8> {
    let hello = eternal_wire::v2::control::Hello2 {
        proto_min: 2,
        proto_max,
        client_nonce: 5,
        listen_port: 50_000,
        decoder_caps: 0,
        feature_caps: 0,
        screen_px_w: 0,
        screen_px_h: 0,
        screen_pt_w: 0,
        screen_pt_h: 0,
        refresh_hz: 0,
        device_name: "Old iPad".into(),
        device_id: 77,
        preferred_fps: 0,
        auth_token,
        pairing_code: 0,
    };
    encode_control(0, 1, &ControlMessage::Hello2(hello))
}

fn assert_version_3_refusal(sends: &[(PeerId, Vec<u8>)]) {
    assert_eq!(sends.len(), 1);
    let (_, ControlMessage::HelloAck(ack)) =
        eternal_wire::v2::control::parse_control(&sends[0].1).unwrap()
    else {
        panic!("a HelloAck");
    };
    assert_eq!(
        ack.status,
        eternal_wire::v2::control::HelloStatus::VersionUnsupported
    );
    assert_eq!(ack.accepted_version, 3);
}

#[test]
fn a_v2_hello_is_turned_away_naming_version_3() {
    let mut rig = Rig::new(&world(&[]));
    let sends = rig.receive(SocketAddr::from(([10, 0, 0, 9], 50_000)), &v2_hello());
    assert_version_3_refusal(&sends);
    assert!(!rig.session.is_active());
}

/// An iPad that has yet to pair asks for the code, and the PC shows it. Not
/// while another device is connected: no code lets it in then.
#[test]
fn a_new_ipad_asks_for_the_code_unless_another_one_is_connected() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let new = SocketAddr::from(([10, 0, 0, 9], 50_000));
    let asks = |rig: &Rig| rig.session.asking_for_code(rig.at()).map(str::to_owned);
    // An older app has to be updated first.
    assert_version_3_refusal(&rig.receive(new, &v2_hello()));
    assert_eq!(asks(&rig), None);

    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    assert!(pad.live().is_some());
    let asked = |rig: &mut Rig, nonce| {
        let (header, message) =
            eternal_wire::v2::control::parse_control(&hello(3, [0; 16])).unwrap();
        let ControlMessage::Hello2(mut hello) = message else {
            panic!("a HELLO2");
        };
        hello.client_nonce = nonce;
        let hello = encode_control(0, header.msg_seq, &ControlMessage::Hello2(hello));
        rig.receive(new, &hello)
    };
    assert_version_3_refusal(&asked(&mut rig, 6));
    assert_eq!(asks(&rig), None);
    // An older app hears the same as ever.
    assert_version_3_refusal(&rig.receive(new, &v2_hello()));

    rig.remove(&[id(0x21)]);
    assert!(!rig.session.is_active());
    assert_version_3_refusal(&asked(&mut rig, 7));
    assert_eq!(asks(&rig).as_deref(), Some("Old iPad"));
}

#[test]
fn a_v2_hello_over_usb_is_turned_away_too() {
    let mut rig = Rig::new(&world(&[]));
    let usb = PeerId::usb(17);
    let sends = rig.receive_on(usb, &v2_hello());
    assert_eq!(sends[0].0, usb);
    assert_version_3_refusal(&sends);
    assert!(!rig.session.is_active());
}

#[test]
fn a_failed_commit_write_keeps_a_queued_removal() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    rig.hold_jobs = true;
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21); // its commit's write waits
    let at = rig.at();
    let actions = rig
        .host
        .remove(&mut rig.session, &[id(0x21)], &TestConfig, at);
    rig.take(actions);

    // The commit's write fails; the Remove behind it hasn't run.
    let base = rig.live.steps.count.get();
    rig.live.steps.crash_at.set(Some(base));
    rig.pump_one().unwrap();
    assert_eq!(
        rig.state(0x21),
        Some(RecordState::Active),
        "not removed yet"
    );
    let handshakes = rig.host.table().handshakes_performed();
    connect(&mut rig, &mut pad, 0x21);
    assert_eq!(
        rig.host.table().handshakes_performed(),
        handshakes,
        "still invalid: the Remove holds it"
    );

    rig.pump();
    assert!(rig.tombstoned(0x21));
    assert_eq!(rig.host.held_invalid(), 0);
}

#[test]
fn a_second_finalize_conflicts_with_one_still_being_written() {
    // Slot 1: active 0x11, and two pending records that both replace it.
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x12, 1, Some(0x11), false, 0),
        (0x13, 1, Some(0x11), false, 0),
    ]));
    rig.hold_jobs = true;
    let mut first = Pad::new(50_000);
    connect(&mut rig, &mut first, 0x12);
    let streaming = rig.session.v3_session_id().expect("0x12 committed");

    // 0x13 confirms before 0x12's Finalize is written.
    let mut second = Pad::new(50_001);
    connect(&mut rig, &mut second, 0x13);
    assert_eq!(
        rig.session.v3_session_id(),
        Some(streaming),
        "0x12 untouched"
    );

    let sends = rig.pump();
    to_pad(&mut rig, &mut second, sends);
    assert_eq!(rig.state(0x12), Some(RecordState::Active), "the first wins");
    assert!(rig.tombstoned(0x11));
    assert!(rig.tombstoned(0x13), "the second is retired");
    assert!(
        second.saw(|o| matches!(o, ClientOutput::Refused { dev_id, status }
        if *dev_id == id(0x13) && status.tombstones.contains(&id(0x13))))
    );
    assert!(!second.saw(|o| matches!(o, ClientOutput::Closed { .. })));
    assert_eq!(rig.session.v3_session_id(), Some(streaming));
    assert!(rig.host.table().live_session(&id(0x12)).is_some());
}

#[test]
fn a_confirm_replacing_a_record_being_removed_is_refused() {
    // Slot 1: active 0x11, and 0x12 that replaces it.
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x12, 1, Some(0x11), false, 0),
    ]));
    rig.hold_jobs = true;
    let at = rig.at();
    let actions = rig
        .host
        .remove(&mut rig.session, &[id(0x11)], &TestConfig, at);
    rig.take(actions);

    // 0x12 confirms before the Remove is written: by the time its Finalize
    // ran, the record it replaces would be gone, so it conflicts.
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x12);
    assert!(rig.session.v3_session_id().is_none(), "not committed");
    let sends = rig.pump();
    to_pad(&mut rig, &mut pad, sends);
    assert!(
        pad.saw(|o| matches!(o, ClientOutput::Refused { dev_id, status }
        if *dev_id == id(0x12) && status.tombstones.contains(&id(0x12))))
    );
    assert!(rig.tombstoned(0x11) && rig.tombstoned(0x12));
    assert_eq!(rig.host.held_invalid(), 0);
}

/// A writer thread that's gone: every job comes back closed, whether it
/// couldn't be handed over or was never answered, and the pairings become
/// unavailable with nothing left held.
#[test]
fn a_writer_thats_gone_closes_the_store() {
    for answered_never in [false, true] {
        let world = world(&[(0x21, 2, None, true, 0)]);
        let (store, _, _) = world.open();
        let (jobs, job_rx) = std::sync::mpsc::channel();
        let (done_tx, done) = std::sync::mpsc::channel();
        // Either nothing takes jobs, or the thread took them and died.
        let _keep = answered_never.then_some(job_rx);
        drop(done_tx);
        let writer = Writer {
            jobs,
            done,
            notify: Arc::new(tokio::sync::Notify::new()),
        };
        let start = Instant::now();
        let host = V3Host::new(
            HOST_ID,
            Some(store.snapshot()),
            Pairings::Ready,
            Box::new(SeededRandom::new(9)),
            start,
            WALL_S * 1_000_000,
        );
        let mut runtime = V3Runtime::new(host, Some(writer));
        let mut session = Session::new(100);
        session.set_connections(Connections::V3);
        runtime
            .host
            .remove(&mut session, &[id(0x21)], &TestConfig, start);
        runtime.flush();
        assert_eq!(runtime.jobs_in_flight(), 1);
        assert_eq!(runtime.host.held_invalid(), 1);
        let done = runtime.take_done();
        assert_eq!(done.len(), 1);
        assert!(done[0].closed && done[0].result.is_err());
        assert_eq!(runtime.jobs_in_flight(), 0);
        for done in done {
            runtime
                .host
                .job_done(&mut session, done, &TestConfig, start);
        }
        assert!(matches!(runtime.host.pairings(), Pairings::Unavailable(_)));
        assert!(runtime.host.snapshot().is_empty());
        assert_eq!(runtime.host.held_invalid(), 0);
    }
}

#[test]
fn an_expiry_check_racing_a_finalize_leaves_the_record_active() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, false, 8)]));
    rig.hold_jobs = true;
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21); // its Finalize waits
    let streaming = rig.session.v3_session_id().expect("committed");
    rig.tick(false); // the expiry check, on the old snapshot
    assert_eq!(rig.session.v3_session_id(), Some(streaming), "not ended");
    rig.pump();
    assert_eq!(rig.session.v3_session_id(), Some(streaming));
    assert!(rig.host.table().live_session(&id(0x21)).is_some());
    assert_eq!(rig.state(0x21), Some(RecordState::Active));
    assert!(!rig.tombstoned(0x21));
    assert_eq!(rig.host.held_invalid(), 0);
    rig.hold_jobs = false;
    connect(&mut rig, &mut pad, 0x21);
    assert!(pad.live().is_some(), "it still connects");
}

#[test]
fn a_replacing_commit_keeps_the_stream_going_to_the_new_session() {
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x12, 1, Some(0x11), false, 0),
    ]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x11);
    rig.actions.clear();
    connect(&mut rig, &mut pad, 0x12);
    rig.session.v3_session_id().expect("the new session");
    let pass = rig
        .actions
        .iter()
        .find(|a| a.new_target.is_some())
        .expect("the commit's pass");
    assert_eq!(pass.new_target, Some(PeerId::udp(pad.addr)));
    assert!(!pass.client_lost, "the stream goes on");
}

#[test]
fn a_takeover_of_a_held_session_keeps_the_stream_going() {
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x21, 2, None, true, 0),
    ]));
    let mut first = Pad::new(50_000);
    connect(&mut rig, &mut first, 0x11);
    hold(&mut rig, &mut first);

    let mut second = Pad::new(50_001);
    second.addr = SocketAddr::from(([10, 0, 0, 6], 50_001));
    rig.actions.clear();
    connect(&mut rig, &mut second, 0x21);
    rig.session.v3_session_id().expect("taken over");
    let pass = rig
        .actions
        .iter()
        .find(|a| a.new_target.is_some())
        .expect("the commit's pass");
    assert_eq!(pass.new_target, Some(PeerId::udp(second.addr)));
    assert!(!pass.client_lost);
}

#[test]
fn a_store_that_cant_reopen_makes_pairings_unavailable() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");

    // Every store step fails from here, the reopen's too.
    rig.transient = false;
    let base = rig.live.steps.count.get();
    rig.live.steps.crash_at.set(Some(base));
    let sends = rig.remove(&[id(0x21)]);
    to_pad(&mut rig, &mut pad, sends);
    assert!(rig.store.is_none(), "it couldn't reopen");
    assert!(matches!(rig.host.pairings(), Pairings::Unavailable(_)));
    assert!(rig.host.snapshot().is_empty());
    assert!(
        pad.saw(|o| matches!(o, ClientOutput::Closed { session_id: s, .. } if *s == session_id))
    );

    // Nothing connects any more.
    let handshakes = rig.host.table().handshakes_performed();
    connect(&mut rig, &mut pad, 0x21);
    assert_eq!(rig.host.table().handshakes_performed(), handshakes);
    assert!(!rig.session.is_active());
}

/// The writer thread itself: a store that fails and can't reopen says so,
/// and every later job fails at once.
#[test]
fn the_writer_reports_a_store_it_cant_reopen() {
    use eternal_credstore::disk::MemDisk;
    use eternal_credstore::CredentialStore;
    let world = world(&[(0x21, 2, None, true, 0)]);
    // How many disk calls an open makes, so the next one after it fails.
    let calls = {
        let mut disk = world.disk.clone();
        disk.crash_at(usize::MAX);
        let (store, _) =
            CredentialStore::open(disk, world.keyring.clone(), Box::new(SeededRandom::new(1)))
                .unwrap();
        store.into_parts().0.calls()
    };
    let mut disk: MemDisk = world.disk.clone();
    disk.crash_at(calls);
    let (store, _) =
        CredentialStore::open(disk, world.keyring.clone(), Box::new(SeededRandom::new(1))).unwrap();
    let writer = Writer::spawn(store, || Box::new(SeededRandom::new(2))).unwrap();
    for _ in 0..2 {
        writer
            .jobs
            .send(StoreJob::Remove {
                dev_ids: vec![id(0x21)],
            })
            .unwrap();
        let done = writer.done.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(done.result.is_err());
        assert!(done.closed);
        assert!(done.snapshot.is_empty());
    }
}

#[test]
fn a_reconnect_supersedes_and_cuts_over_once() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let first = pad.live().expect("live");
    #[cfg(target_os = "linux")]
    assert_eq!(rig.host.screen_owner(first), Some(id(0x21)));
    advance(&mut rig, &mut pad, Duration::from_millis(100));

    rig.actions.clear();
    connect(&mut rig, &mut pad, 0x21);
    let second = pad.live().expect("live again");
    assert_ne!(first, second);
    #[cfg(target_os = "linux")]
    {
        assert_eq!(rig.host.screen_owner(first), None);
        assert_eq!(rig.host.screen_owner(second), Some(id(0x21)));
    }
    assert_eq!(rig.session.v3_session_id(), Some(second));
    let cutovers = rig.actions.iter().filter(|a| a.new_target.is_some());
    assert_eq!(cutovers.count(), 1, "the relay lets go once");
    assert!(
        !pad.saw(|o| matches!(
            o,
            ClientOutput::Closed {
                reason: ClientClose::HostBye(_),
                ..
            }
        )),
        "no BYE on supersede"
    );
    assert!(rig.any_action(|a| a
        .ended
        .as_ref()
        .is_some_and(|e| e.reason == EndReason::Superseded)));
    // Input under the old session is gone with its keys.
    assert_eq!(
        send_input(&mut rig, &mut pad, 7).map(|(s, _)| s),
        Some(second)
    );
}

#[test]
fn media_and_control_follow_a_roaming_ipad() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");

    pad.addr = SocketAddr::from(([10, 0, 7, 7], 50_000));
    rig.actions.clear();
    let (relayed, _) = send_input(&mut rig, &mut pad, 3).expect("input from the new address");
    assert_eq!(relayed, session_id);
    assert!(rig.any_action(|a| a.updated_route == Some(PeerId::udp(pad.addr))));
    assert!(
        !rig.any_action(|a| a.new_target.is_some()),
        "a move is not a new session: nothing is released"
    );
    let sends = rig.tick(true);
    assert!(sends.iter().all(|(to, _)| *to == PeerId::udp(pad.addr)));
}

#[test]
fn remove_ends_the_session_at_once_and_retires_the_record() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");

    rig.actions.clear();
    let sends = rig.remove(&[id(0x21)]);
    to_pad(&mut rig, &mut pad, sends);
    assert!(pad.saw(|o| matches!(o, ClientOutput::Closed { session_id: s, reason: ClientClose::HostBye(_) } if *s == session_id)));
    assert!(rig.any_action(|a| a.client_lost));
    assert!(!rig.session.is_active());
    assert!(rig.tombstoned(0x21));
    assert_eq!(rig.state(0x21), None);

    // The key can't connect again: its message 1s get no answer at all.
    connect(&mut rig, &mut pad, 0x21);
    advance(&mut rig, &mut pad, Duration::from_secs(3));
    assert!(pad.saw(|o| matches!(o, ClientOutput::AttemptFailed { .. })));
    assert!(pad.live().is_none());
}

#[test]
fn a_removed_key_is_refused_while_the_remove_is_still_being_written() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    assert!(pad.live().is_some());

    // Step 1 only: the store hasn't run the Remove yet.
    rig.hold_jobs = true;
    let at = rig.at();
    let actions = rig
        .host
        .remove(&mut rig.session, &[id(0x21)], &TestConfig, at);
    let sends = rig.take(actions);
    to_pad(&mut rig, &mut pad, sends);
    assert_eq!(
        rig.state(0x21),
        Some(RecordState::Active),
        "not written yet"
    );
    let handshakes = rig.host.table().handshakes_performed();
    connect(&mut rig, &mut pad, 0x21);
    assert_eq!(
        rig.host.table().handshakes_performed(),
        handshakes,
        "dropped before any Diffie-Hellman"
    );
    assert!(rig.host.table().pending_session(&id(0x21)).is_none());
    assert!(rig.host.table().live_session(&id(0x21)).is_none());
    assert!(!rig.session.is_active());

    rig.pump();
    assert!(rig.tombstoned(0x21));
}

#[test]
fn a_conflicting_pairing_is_refused_with_its_tombstone() {
    // Slot 1: active 0x11, and a pending 0x13 that replaces nothing, so
    // its Finalize conflicts.
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x13, 1, None, false, 0),
    ]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x13);
    assert!(pad.live().is_none());
    assert!(
        pad.saw(|o| matches!(o, ClientOutput::Refused { dev_id, status }
        if *dev_id == id(0x13) && status.tombstones.contains(&id(0x13))))
    );
    assert!(rig.tombstoned(0x13));
    assert_eq!(rig.state(0x11), Some(RecordState::Active), "untouched");
    assert!(!rig.session.is_active(), "never committed");

    // The active record still connects.
    connect(&mut rig, &mut pad, 0x11);
    assert!(pad.live().is_some());
}

#[test]
fn a_replacing_pairing_retires_the_record_it_replaces() {
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x12, 1, Some(0x11), false, 0),
    ]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x11);
    assert!(pad.live().is_some());

    // The same iPad finalizes its new record: its old session is superseded,
    // not a second client, and the old record is retired.
    connect(&mut rig, &mut pad, 0x12);
    let session_id = pad.live().expect("live under the new record");
    assert_eq!(rig.session.v3_session_id(), Some(session_id));
    assert_eq!(rig.state(0x12), Some(RecordState::Active));
    assert!(rig.tombstoned(0x11));
    assert!(pad.saw(|o| matches!(o, ClientOutput::Status { status, .. }
        if status.tombstones.contains(&id(0x11)))));
}

#[test]
fn a_second_ipad_is_told_the_host_is_busy() {
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x21, 2, None, true, 0),
    ]));
    let mut first = Pad::new(50_000);
    connect(&mut rig, &mut first, 0x11);
    let streaming = rig.session.v3_session_id();
    let mut second = Pad::new(50_001);
    second.addr = SocketAddr::from(([10, 0, 0, 6], 50_001));
    connect(&mut rig, &mut second, 0x21);
    assert!(second.live().is_none());
    assert_eq!(second.declined(), Some(&declined(HelloStatus::Busy, "")));
    assert!(rig.host.table().pending_session(&id(0x21)).is_none());
    assert_eq!(rig.session.v3_session_id(), streaming);
    assert_eq!(
        rig.state(0x21),
        Some(RecordState::Active),
        "nothing changed"
    );
    // Once the first iPad is gone, the second connects.
    let sends = rig.remove(&[id(0x11)]);
    to_pad(&mut rig, &mut first, sends);
    connect(&mut rig, &mut second, 0x21);
    assert!(second.live().is_some());
}

#[test]
fn old_pending_records_expire_and_their_keys_stop_working() {
    let mut rig = Rig::new(&world(&[
        (0x21, 2, None, false, 8),
        (0x31, 3, None, false, 1),
    ]));
    let mut pad = Pad::new(50_000);
    rig.tick(false);
    assert!(rig.tombstoned(0x21));
    assert_eq!(
        rig.state(0x31),
        Some(RecordState::Pending),
        "not old enough"
    );
    connect(&mut rig, &mut pad, 0x21);
    advance(&mut rig, &mut pad, Duration::from_secs(3));
    assert!(pad.live().is_none());
}

#[test]
fn liveness_ends_the_v3_session_with_a_sealed_goodbye() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");
    // The iPad goes away: nothing more from it.
    let mut sends = Vec::new();
    for _ in 0..(HOLD_LIMIT.as_millis() / 250 + 2) {
        rig.now += Duration::from_millis(250);
        sends.extend(rig.tick(rig.now.as_millis().is_multiple_of(1000)));
    }
    assert!(!rig.session.is_active());
    assert!(rig.host.table().live_session(&id(0x21)).is_none());
    assert!(sends
        .iter()
        .all(|(_, d)| d[3] == eternal_wire::v3::SEALED_TYPE));
    to_pad(&mut rig, &mut pad, sends);
    assert!(
        pad.saw(|o| matches!(o, ClientOutput::Closed { session_id: s, .. } if *s == session_id))
    );
}

/// Fails the store at every step of a job, with the session live. The store
/// reopens as the writer does: the record is exactly before or after the
/// job, nothing is left invalid in memory, the session never gets an ack
/// for state that isn't durable, and a restart finds the same state.
///
/// With `in_commit` the crash points are those of the commit itself;
/// otherwise the session commits first and `job` is killed.
/// Each crash point runs with and without message 1's cookie round trip.
fn crash_each_step(
    records: &[(u8, u8, Option<u8>, bool, u64)],
    dev: u8,
    in_commit: bool,
    job: fn(&mut Rig, &mut Pad),
    check: fn(&Store, bool),
) {
    for cookies in [CookieMode::UnderLoad, CookieMode::Always] {
        crash_each_step_with(records, dev, in_commit, job, check, cookies);
    }
}

fn crash_each_step_with(
    records: &[(u8, u8, Option<u8>, bool, u64)],
    dev: u8,
    in_commit: bool,
    job: fn(&mut Rig, &mut Pad),
    check: fn(&Store, bool),
    cookies: CookieMode,
) {
    let world = world(records);
    for k in 0.. {
        let (store, _, live) = world.open();
        let mut rig = Rig::with_cookies(store, live, cookies);
        let mut pad = Pad::new(50_000);
        if !in_commit {
            connect(&mut rig, &mut pad, dev);
        }
        let base = rig.live.steps.count.get();
        rig.live.steps.crash_at.set(Some(base + k));
        if in_commit {
            connect(&mut rig, &mut pad, dev);
        }
        job(&mut rig, &mut pad);
        let crashed = rig.live.steps.count.get() > base + k;
        rig.live.steps.crash_at.set(None);
        assert_eq!(
            rig.host.table().cookie_replies() > 0,
            cookies == CookieMode::Always,
            "the cookie path ran only when required"
        );
        check_invariants(rig.store());
        check(rig.store(), crashed);
        assert_eq!(rig.host.held_invalid(), 0, "every job released its holds");
        let restarted = rig.live.same_boot();
        let (reopened, report, _) = restarted.open();
        check_invariants(&reopened);
        check(&reopened, crashed);
        if !crashed {
            assert!(report.recovery.is_empty() || report.recovery == vec![Recovery::RotatedAgain]);
            break;
        }
        assert!(k < 200, "a job of bounded steps");
    }
}

#[test]
fn a_crash_in_a_commit_never_acks_what_isnt_durable() {
    crash_each_step(
        &[(0x21, 2, None, false, 0)],
        0x21,
        true,
        |_, _| {},
        |store, crashed| {
            let state = store
                .records()
                .into_iter()
                .find(|r| r.dev_id == id(0x21))
                .map(|r| r.state);
            if crashed {
                assert!(matches!(
                    state,
                    Some(RecordState::Pending | RecordState::Active)
                ));
            } else {
                assert_eq!(state, Some(RecordState::Active));
            }
        },
    );
    // And a session whose write failed got no ack, and ended.
    let world = world(&[(0x21, 2, None, false, 0)]);
    let (store, _, live) = world.open();
    let mut rig = Rig::with(store, live);
    let base = rig.live.steps.count.get();
    rig.live.steps.crash_at.set(Some(base));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    assert!(
        !pad.saw(|o| matches!(o, ClientOutput::Status { .. })),
        "no ack"
    );
    assert!(!rig.session.is_active());
    assert!(rig.host.table().live_session(&id(0x21)).is_none());
}

#[test]
fn a_crash_in_a_conflict_refusal_leaves_it_retired_or_untouched() {
    crash_each_step(
        &[(0x11, 1, None, true, 0), (0x13, 1, None, false, 0)],
        0x13,
        true,
        |_, _| {},
        |store, crashed| {
            let held = store.records().iter().any(|r| r.dev_id == id(0x13));
            let tombstoned = store
                .tombstones()
                .iter()
                .any(|(_, ids)| ids.contains(&id(0x13)));
            assert_ne!(held, tombstoned, "exactly before or after");
            if !crashed {
                assert!(tombstoned);
            }
            assert!(store.records().iter().any(|r| r.dev_id == id(0x11)));
        },
    );
}

#[test]
fn a_crash_in_a_remove_mid_session_ends_the_session_either_way() {
    crash_each_step(
        &[(0x21, 2, None, true, 0)],
        0x21,
        false,
        |rig, pad| {
            let session_id = pad.live().expect("live before the remove");
            let sends = rig.remove(&[id(0x21)]);
            to_pad(rig, pad, sends);
            assert!(pad.saw(
                |o| matches!(o, ClientOutput::Closed { session_id: s, .. } if *s == session_id)
            ));
            assert!(!rig.session.is_active());
        },
        |store, crashed| {
            let held = store.records().iter().any(|r| r.dev_id == id(0x21));
            let tombstoned = store
                .tombstones()
                .iter()
                .any(|(_, ids)| ids.contains(&id(0x21)));
            assert_ne!(held, tombstoned, "exactly before or after");
            if !crashed {
                assert!(tombstoned);
            }
        },
    );
}

#[test]
fn a_crash_in_an_expiry_leaves_it_retired_or_untouched() {
    crash_each_step(
        &[(0x11, 1, None, true, 0), (0x21, 2, None, false, 8)],
        0x11,
        false,
        |rig, _| {
            rig.tick(false);
        },
        |store, crashed| {
            let held = store.records().iter().any(|r| r.dev_id == id(0x21));
            let tombstoned = store
                .tombstones()
                .iter()
                .any(|(_, ids)| ids.contains(&id(0x21)));
            assert_ne!(held, tombstoned);
            if !crashed {
                assert!(tombstoned);
            }
            assert!(store.records().iter().any(|r| r.dev_id == id(0x11)));
        },
    );
}

#[test]
fn a_store_that_cant_open_leaves_pairings_unavailable_and_changes_nothing() {
    let mut world = world(&[(0x21, 2, None, true, 0)]);
    world.keyring.put(Some(b"not a keyring blob".to_vec()));
    let before = world.clone();
    let opened = world.open_live(1, None, false).1;
    let Err(error) = opened else {
        panic!("an unreadable keyring can't open");
    };
    assert!(matches!(error, StoreError::KeyringUnreadable(_)));
    let host = V3Host::new(
        HOST_ID,
        None,
        Pairings::Unavailable(error.to_string()),
        Box::new(SeededRandom::new(1)),
        Instant::now(),
        WALL_S * 1_000_000,
    );
    assert!(matches!(host.pairings(), Pairings::Unavailable(_)));
    assert!(host.snapshot().is_empty());
    assert_eq!(
        world.keyring.get(),
        before.keyring.get(),
        "the blob is untouched"
    );
    assert_eq!(world.disk.list().unwrap(), before.disk.list().unwrap());
}

/// A Mac takes only v3, also when its pairings can't be opened.
#[cfg(target_os = "macos")]
#[test]
fn a_mac_takes_only_v3() {
    let base = std::env::var("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
                .join("Library/Application Support")
        });
    let app = if cfg!(feature = "developer") {
        "EternalMonitor Dev"
    } else {
        "EternalMonitor"
    };
    assert_eq!(store_dir().unwrap(), base.join(app).join("credentials"));
    let dir = std::env::temp_dir().join(format!("em-v3-mac-{}", std::process::id()));
    let shared = crate::control::SharedControl::new(0, 10_000_000);
    enable_in(&shared, &dir, MemKeyring::new());
    assert_eq!(shared.session.lock().connections(), Connections::V3);
    assert!(matches!(
        shared.v3.lock().as_ref().unwrap().host.pairings(),
        Pairings::Ready
    ));
    assert_eq!(takes_older(&shared), None);
    // A copy that isn't signed for the Keychain, as this test isn't.
    enable_in(&shared, &dir, keyring());
    assert_eq!(paired(&shared).unwrap().unwrap_err(), NoList::Unsigned);
    assert_eq!(shared.session.lock().connections(), Connections::V3);
    std::fs::write(dir.join("host-id"), b"short").unwrap();
    enable_in(&shared, &dir, MemKeyring::new());
    assert_eq!(paired(&shared).unwrap().unwrap_err(), NoList::Unreadable);
    assert_eq!(shared.session.lock().connections(), Connections::V3);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Natively on Windows: the store in the folder given (the host uses
/// `%LOCALAPPDATA%`), its keyring a DPAPI value under a test key, and a
/// commit through the real writer thread, acked once it's durable.
#[cfg(windows)]
#[test]
fn on_windows_a_commit_goes_through_dpapi_and_the_writer() {
    use eternal_credstore::keyring::DpapiRegistry;
    use eternal_credstore::{CredentialStore, Keyring, StdDisk};

    const SUBKEY: &str =
        r"Software\Classes\Local Settings\Software\EternalMonitor-Test-V3\credstore";
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = DpapiRegistry::new(SUBKEY, KEYRING_VALUE).delete();
            use windows::core::w;
            use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
            // SAFETY: a constant NUL-terminated key name.
            unsafe {
                let _ = RegDeleteTreeW(
                    HKEY_CURRENT_USER,
                    w!(r"Software\Classes\Local Settings\Software\EternalMonitor-Test-V3"),
                );
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    // The host's own folder is local app data, never roaming. (The test
    // writes to a folder of its own instead.)
    let local = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
    assert_eq!(
        store_dir().unwrap(),
        local.join(crate::build_identity::NAME).join("credentials")
    );
    let dir = std::env::temp_dir().join(format!("em-v3-native-{}", std::process::id()));
    let _cleanup = Cleanup(dir.clone());

    // The first start makes the id, before there is any pairing.
    let own = host_id(&dir, &mut eternal_wire::v3::SystemRandom::default()).unwrap();
    // A pending record, written as pairing will.
    {
        let (mut store, _) = CredentialStore::open(
            StdDisk::new(&dir).unwrap(),
            DpapiRegistry::new(SUBKEY, KEYRING_VALUE),
            Box::new(eternal_wire::v3::SystemRandom::default()),
        )
        .unwrap();
        store.add_pending(record(0x21, 2, None), WALL_S).unwrap();
    }
    assert!(DpapiRegistry::new(SUBKEY, KEYRING_VALUE)
        .load()
        .unwrap()
        .is_some());

    let shared = crate::control::SharedControl::new(0, 10_000_000);
    enable_in(&shared, &dir, DpapiRegistry::new(SUBKEY, KEYRING_VALUE));
    assert_eq!(std::fs::read(dir.join("host-id")).unwrap(), own);
    assert!(matches!(
        shared.v3.lock().as_ref().unwrap().host.pairings(),
        Pairings::Ready
    ));

    let mut config = ClientConfig::new(own);
    config.msg1_window = Duration::from_secs(5);
    let mut client = Client::new(
        config,
        HelloPayload::default(),
        Box::new(SeededRandom::new(1)),
    );
    let start = Instant::now();
    let from = PeerId::udp(SocketAddr::from(([10, 0, 0, 5], 50_000)));
    let clock = || wall_us();
    let mut to_host: VecDeque<Vec<u8>> = client
        .connect(
            Duration::ZERO,
            ClientKey {
                dev_id: id(0x21),
                k_dev: key(0x21),
            },
            clock(),
        )
        .into_iter()
        .filter_map(|o| match o {
            ClientOutput::Send(d) => Some(d),
            _ => None,
        })
        .collect();
    let mut acked = false;
    let limit = std::time::Instant::now() + Duration::from_secs(10);
    while !acked {
        assert!(std::time::Instant::now() < limit, "no ack from the writer");
        let mut replies = Vec::new();
        while let Some(datagram) = to_host.pop_front() {
            let actions =
                on_datagram(&shared, from, &datagram, &TestConfig, Instant::now()).unwrap();
            replies.extend(actions.replies);
        }
        std::thread::sleep(Duration::from_millis(5));
        replies.extend(
            on_jobs_done(&shared, &TestConfig, Instant::now())
                .unwrap()
                .replies,
        );
        for (_, datagram) in replies {
            for output in client.handle_datagram(start.elapsed(), &datagram, clock()) {
                match output {
                    ClientOutput::Send(d) => to_host.push_back(d),
                    ClientOutput::Status { status, .. } => {
                        acked = status.held == vec![(id(0x21), RecordState::Active)];
                    }
                    _ => {}
                }
            }
        }
    }
    drop(shared);

    // Durable: a store opened again on the same folder and key has it active.
    let (store, _) = CredentialStore::open(
        StdDisk::new(&dir).unwrap(),
        DpapiRegistry::new(SUBKEY, KEYRING_VALUE),
        Box::new(eternal_wire::v3::SystemRandom::default()),
    )
    .unwrap();
    assert_eq!(
        store.records().first().map(|r| r.state),
        Some(RecordState::Active)
    );
}

/// A writer thread over a store of its own: it waits for `go`, answers
/// `answer` jobs, takes one more and panics, as the real writer would on a
/// bug inside a job.
fn panicking_writer(
    world: &World,
    answer: usize,
) -> (
    Writer,
    Arc<CredentialSnapshot>,
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<()>,
) {
    let (mut store, _) = eternal_credstore::CredentialStore::open(
        world.disk.clone(),
        world.keyring.clone(),
        Box::new(SeededRandom::new(4)),
    )
    .unwrap();
    let snapshot = store.snapshot();
    let (jobs, job_rx) = std::sync::mpsc::channel::<StoreJob>();
    let (done_tx, done) = std::sync::mpsc::channel::<JobDone>();
    let (go, go_rx) = std::sync::mpsc::channel::<()>();
    let thread = std::thread::spawn(move || {
        let _ = go_rx.recv();
        for _ in 0..answer {
            let job = job_rx.recv().unwrap();
            done_tx.send(run_job(&mut store, job)).unwrap();
        }
        let _job = job_rx.recv().unwrap();
        panic!("the writer panics in a job");
    });
    let writer = Writer {
        jobs,
        done,
        notify: Arc::new(tokio::sync::Notify::new()),
    };
    (writer, snapshot, go, thread)
}

fn runtime_with(
    writer: Writer,
    snapshot: Arc<CredentialSnapshot>,
    start: Instant,
) -> crate::control::SharedControl {
    let host = V3Host::new(
        HOST_ID,
        Some(snapshot),
        Pairings::Ready,
        Box::new(SeededRandom::new(9)),
        start,
        WALL_S * 1_000_000,
    );
    let shared = crate::control::SharedControl::new(0, 10_000_000);
    shared.session.lock().set_connections(Connections::V3);
    *shared.v3.lock() = Some(V3Runtime::new(host, Some(writer)));
    shared
}

/// The writer panics after taking a job: nothing wakes the transport, but
/// its next tick sees the writer gone and closes the store.
#[test]
fn a_writer_that_panics_mid_job_is_seen_on_the_next_tick() {
    let world = world(&[(0x21, 2, None, true, 0)]);
    let (writer, snapshot, go, thread) = panicking_writer(&world, 0);
    let start = Instant::now();
    let shared = runtime_with(writer, snapshot, start);
    shared
        .v3
        .lock()
        .as_mut()
        .unwrap()
        .request_remove(vec![id(0x21)]);
    tick(&shared, &TestConfig, false, start);
    assert_eq!(shared.v3.lock().as_ref().unwrap().jobs_in_flight(), 1);
    go.send(()).unwrap();
    assert!(thread.join().is_err(), "the writer panicked");

    tick(
        &shared,
        &TestConfig,
        false,
        start + Duration::from_millis(250),
    );
    let v3 = shared.v3.lock();
    let runtime = v3.as_ref().unwrap();
    assert_eq!(runtime.jobs_in_flight(), 0);
    assert_eq!(runtime.host.held_invalid(), 0);
    assert!(matches!(runtime.host.pairings(), Pairings::Unavailable(_)));
    assert!(runtime.host.snapshot().is_empty(), "no key left");
    drop(v3);

    // A new iPad isn't let in with a code now, so the PC doesn't show one.
    let hello = hello(3, [0; 16]);
    let (header, message) = eternal_wire::v2::control::parse_control(&hello).unwrap();
    let from = PeerId::udp(SocketAddr::from(([10, 0, 0, 9], 50_000)));
    let actions = handle_v2(
        &shared,
        from,
        &header,
        message,
        hello.len(),
        &TestConfig,
        start,
    );
    assert_version_3_refusal(&actions.replies);
    assert_eq!(shared.session.lock().asking_for_code(start), None);
}

/// The writer is going (its job receiver is gone, its answers not yet):
/// an answer still unread when a later job finds no writer comes before
/// that job's close, and nothing read after the close brings a key back.
#[test]
fn a_close_never_comes_before_an_older_answer() {
    let world = world(&[(0x21, 2, None, true, 0), (0x22, 3, None, true, 0)]);
    let (mut store, _) = eternal_credstore::CredentialStore::open(
        world.disk.clone(),
        world.keyring.clone(),
        Box::new(SeededRandom::new(4)),
    )
    .unwrap();
    let (jobs, job_rx) = std::sync::mpsc::channel::<StoreJob>();
    let (done_tx, done) = std::sync::mpsc::channel::<JobDone>();
    let writer = Writer {
        jobs,
        done,
        notify: Arc::new(tokio::sync::Notify::new()),
    };
    let start = Instant::now();
    let shared = runtime_with(writer, store.snapshot(), start);
    let remove = |dev: u8| {
        shared
            .v3
            .lock()
            .as_mut()
            .unwrap()
            .request_remove(vec![id(dev)]);
    };

    // The writer takes a Remove and answers it, but nothing reads the
    // answer yet; then its job receiver goes.
    remove(0x21);
    tick(&shared, &TestConfig, false, start);
    let job = job_rx.recv().unwrap();
    done_tx.send(run_job(&mut store, job)).unwrap();
    drop(job_rx);

    // The next job finds no writer: it closes, after the older answer.
    remove(0x22);
    tick(
        &shared,
        &TestConfig,
        false,
        start + Duration::from_millis(250),
    );
    let check = |what: &str| {
        let v3 = shared.v3.lock();
        let runtime = v3.as_ref().unwrap();
        assert_eq!(runtime.jobs_in_flight(), 0, "{what}");
        assert_eq!(runtime.host.held_invalid(), 0, "{what}");
        assert!(
            matches!(runtime.host.pairings(), Pairings::Unavailable(_)),
            "{what}"
        );
        assert!(
            runtime.host.snapshot().is_empty(),
            "{what}: no key comes back"
        );
    };
    check("after the tick");
    // The store-done wake runs late, and the writer's last end goes.
    on_jobs_done(&shared, &TestConfig, start + Duration::from_millis(260)).unwrap();
    check("after the late wake");
    drop(done_tx);
    on_jobs_done(&shared, &TestConfig, start + Duration::from_millis(270)).unwrap();
    check("after the writer's end");
}

/// Once a job comes back with the store closed, an answer read after it
/// (from before the close) changes nothing: no key comes back, and the
/// commit it finished gets no ack.
#[test]
fn a_closed_store_stays_closed() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, false, 0)]));
    rig.hold_jobs = true;
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21); // its commit's write waits
    let at = rig.at();
    let actions = rig.host.job_done(
        &mut rig.session,
        JobDone {
            job: StoreJob::Remove { dev_ids: vec![] },
            result: Err(StoreError::NeedsReopen),
            snapshot: Arc::default(),
            closed: true,
        },
        &TestConfig,
        at,
    );
    let sends = rig.take(actions);
    to_pad(&mut rig, &mut pad, sends);
    assert!(matches!(rig.host.pairings(), Pairings::Unavailable(_)));

    // The commit's answer, from a store that was still open.
    let sends = rig.pump();
    to_pad(&mut rig, &mut pad, sends);
    assert_eq!(rig.state(0x21), Some(RecordState::Active), "it was written");
    assert!(rig.host.snapshot().is_empty(), "but no key comes back");
    assert!(
        !pad.saw(|o| matches!(o, ClientOutput::Status { .. })),
        "no ack"
    );
    assert!(matches!(rig.host.pairings(), Pairings::Unavailable(_)));
    assert_eq!(rig.host.held_invalid(), 0);
}

use eternal_wire::v3::pairing::{Invitation, PairResult, PairingClient};

fn host_addr() -> SocketAddr {
    SocketAddr::from(([10, 0, 0, 1], 47_700))
}

/// An iPad that asks for the screen and its controls.
fn asking(device_name: &str) -> PairHello {
    PairHello {
        device_name: device_name.into(),
        rights: RIGHT_SCREEN | RIGHT_CONTROLS,
    }
}

/// Runs a QR pairing from slot `slot`, optionally proving `old`. Returns the
/// iPad's pairing side and its new key, and what the host answered.
fn pair(
    rig: &mut Rig,
    from: SocketAddr,
    slot: u8,
    old: Option<u8>,
) -> (PairingClient, ClientKey, Option<PairResult>) {
    let at = rig.at();
    let qr = rig
        .host
        .open_pairing(at, host_addr(), "PC")
        .expect("the window opens");
    pair_with(rig, &qr, from, slot, old)
}

/// [`pair`] with a QR that's open.
fn pair_with(
    rig: &mut Rig,
    qr: &QrPayload,
    from: SocketAddr,
    slot: u8,
    old: Option<u8>,
) -> (PairingClient, ClientKey, Option<PairResult>) {
    let mut ipad = PairingClient::start(
        qr,
        &id(slot),
        "0.4.0",
        &asking("Paired iPad"),
        from.port(),
        &mut SeededRandom::new(u64::from(slot) + 40),
    )
    .unwrap();
    let msg2 = pair_msg1(rig, from, &mut ipad);
    assert_eq!(msg2.len(), 1, "message 2");
    let accept = ipad.read_msg2(&msg2[0].1).unwrap();
    let key = ClientKey {
        dev_id: accept.dev_id,
        k_dev: *accept.k_new,
    };
    let proof = old.map(|n| ClientKey {
        dev_id: id(n),
        k_dev: self::key(n),
    });
    let confirm = ipad.confirm(proof.as_ref()).unwrap();
    let answer = rig
        .receive(from, &confirm)
        .iter()
        .find_map(|(_, d)| ipad.handle_record(d));
    (ipad, key, answer)
}

fn connect_with(rig: &mut Rig, pad: &mut Pad, key: &ClientKey) {
    let clock = Pad::clock(rig);
    let outputs = pad.client.connect(rig.now, key.clone(), clock);
    settle(rig, pad, outputs);
}

#[test]
fn the_pc_shows_one_qr_until_an_ipad_used_it() {
    let mut rig = Rig::new(&world(&[]));
    let link = |rig: &mut Rig, addr| {
        let at = rig.at();
        let link = rig.host.qr_link(at, addr, "PC", Some([5; 16])).unwrap();
        QrPayload::parse(&link).unwrap()
    };
    let first = link(&mut rig, host_addr());
    assert_eq!(first.v2_token, Some([5; 16]));
    rig.now += QR_SHOWN - Duration::from_millis(1);
    assert_eq!(link(&mut rig, host_addr()), first);
    rig.now += Duration::from_millis(1);
    let second = link(&mut rig, host_addr());
    assert_ne!(second.nonce_r, first.nonce_r, "its time is up");
    let from = Pad::new(50_000).addr;
    let elsewhere = SocketAddr::from(([10, 0, 0, 2], 47_700));
    let third = link(&mut rig, elsewhere);
    assert_eq!(third.addr, elsewhere);
    assert_ne!(third.nonce_r, second.nonce_r);
    let (_, _, answer) = pair_with(&mut rig, &third, from, 7, None);
    assert!(matches!(answer, Some(PairResult::Done(_))), "{answer:?}");
    let fourth = link(&mut rig, elsewhere);
    assert_ne!(fourth.nonce_r, third.nonce_r, "used");
    // One scanned just before the next came up still pairs, and ends both.
    rig.now += QR_SHOWN;
    let fifth = link(&mut rig, elsewhere);
    let (_, _, answer) = pair_with(&mut rig, &fourth, from, 8, None);
    assert!(matches!(answer, Some(PairResult::Done(_))), "{answer:?}");
    assert_ne!(link(&mut rig, elsewhere).nonce_r, fifth.nonce_r);
}

fn offer_in(sends: &[(PeerId, Vec<u8>)]) -> Offer {
    match sends {
        [(_, datagram)] => match parse_control(datagram) {
            Ok((_, ControlMessage::Offer(offer))) => offer,
            other => panic!("no offer: {other:?}"),
        },
        _ => panic!("{} datagrams", sends.len()),
    }
}

/// On the cable an iPad needs no code: it pairs with the host's offer, or
/// connects with the key it has. Pictures and sound go sealed there, too.
#[tokio::test]
async fn an_ipad_on_the_cable_pairs_with_the_offer_and_gets_a_sealed_picture() {
    use super::super::link::{read_datagram, FramedLink, Link, PREAMBLE};
    use eternal_wire::v2::audio::AudioHeader;
    use eternal_wire::v2::media::{MediaHeader, MEDIA_HEADER_SIZE};
    let cable = PeerId::usb(3);
    let mut rig = Rig::new(&world(&[]));
    let offer = offer_in(&rig.receive_on(cable, &hello(3, [0; 16])));
    assert!(!offer.with_token);
    assert_eq!(offer.host_id, HOST_ID);
    let again = offer_in(&rig.receive_on(cable, &hello(3, [0; 16])));
    assert_eq!(again, offer, "its HELLO2 came twice");

    let mut ipad = PairingClient::start_from(
        &Invitation::from_offer(&offer, &[0; 16]),
        &id(7),
        "0.4.0",
        &asking("Paired iPad"),
        9877,
        &mut SeededRandom::new(40),
    )
    .unwrap();
    let msg2 = rig.receive_on(cable, ipad.msg1());
    let accept = ipad.read_msg2(&msg2[0].1).unwrap();
    let key = ClientKey {
        dev_id: accept.dev_id,
        k_dev: *accept.k_new,
    };
    let confirm = ipad.confirm(None).unwrap();
    let answer = rig.receive_on(cable, &confirm);
    assert!(matches!(
        ipad.handle_record(&answer[0].1),
        Some(PairResult::Done(_))
    ));

    let next = offer_in(&rig.receive_on(cable, &hello(3, [0; 16])));
    assert_ne!(next.nonce_r, offer.nonce_r, "used");
    let mut pad = Pad::new(9877);
    pad.cable = Some(cable);
    connect_with(&mut rig, &mut pad, &key);
    let session_id = pad.live().expect("connected");
    assert!(rig.session.is_active());

    let (host_end, mut pad_end) = tokio::io::duplex(64 * 1024);
    let link = FramedLink::connect(host_end, cable, Default::default())
        .await
        .unwrap();
    let runtime = V3Runtime::new(rig.host, None);
    link.serve_v3(&Arc::new(parking_lot::Mutex::new(Some(runtime))));
    let mut preamble = [0; PREAMBLE.len()];
    tokio::io::AsyncReadExt::read_exact(&mut pad_end, &mut preamble)
        .await
        .unwrap();
    let mut picture = vec![0xAB; MEDIA_HEADER_SIZE + 500];
    MediaHeader {
        session_id,
        stream_epoch: 1,
        frame_seq: 9,
        frag_index: 0,
        frag_count: 1,
        is_keyframe: true,
        is_retransmit: false,
        capture_ts_us: 1234,
        payload_len: 500,
    }
    .encode_into(&mut picture);
    let sound = |seq| {
        AudioHeader {
            session_id,
            stream_epoch: 7,
            audio_seq: seq,
            capture_ts_us: 1000,
            discontinuity: false,
        }
        .encode(&[0xF8, 0xFF, 0xFE])
        .unwrap()
    };
    let clock = Pad::clock(&Rig::new(&world(&[])));
    for sent in [picture, sound(4)] {
        link.send(cable, &sent).await.unwrap();
        let record = read_datagram(&mut pad_end).await.unwrap();
        assert_ne!(record, sent);
        let opened = pad.client.handle_datagram(rig.now, &record, clock);
        assert!(opened.iter().any(|output| matches!(output,
            ClientOutput::Deliver { inner_type, .. } if *inner_type == sent[3])));
    }
}

struct WithPairing<'a>(&'a parking_lot::Mutex<Pairing>);

impl ConfigSource for WithPairing<'_> {
    fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
        Some(self.0)
    }
    fn stream_config(&self) -> StreamConfig {
        TestConfig.stream_config()
    }
    fn host_name(&self) -> String {
        TestConfig.host_name()
    }
}

/// An iPad paired before v3 is offered it for its token, as long as the host
/// takes v2. Everyone else gets the answer they always did.
#[test]
fn a_paired_ipad_on_wifi_is_offered_v3() {
    const TOKEN: Id16 = [0x22; 16];
    let pairing = |required| parking_lot::Mutex::new(Pairing::new(required, TOKEN).unwrap());
    let mut rig = Rig::new(&world(&[]));
    let from = PeerId::udp(SocketAddr::from(([10, 0, 0, 5], 50_000)));
    let at = rig.at();
    let mut ask = |connections, required, proto_max, token| {
        rig.session.set_connections(connections);
        let datagram = hello(proto_max, token);
        let pairing = pairing(required);
        rig.host
            .handle_datagram(
                &mut rig.session,
                from,
                &datagram,
                &WithPairing(&pairing),
                at,
            )
            .map(|actions| offer_in(&actions.replies).with_token)
    };
    use Connections::{Both, V3};
    assert_eq!(ask(Both, true, 3, TOKEN), Some(true));
    assert_eq!(ask(Both, true, 2, TOKEN), None, "an app from before v3");
    assert_eq!(ask(Both, true, 3, [0x11; 16]), None, "another PC's token");
    assert_eq!(ask(Both, true, 3, [0; 16]), None);
    assert_eq!(ask(V3, true, 3, TOKEN), None, "v2 is closed");
    assert_eq!(ask(Both, false, 3, TOKEN), None, "pairing is off");
}

/// An iPad pairs with the six digits the host shows, which then shows others.
/// Wrong ones are refused, and too many pause pairing with a code.
#[test]
fn an_ipad_pairs_with_the_typed_code() {
    let pairing = parking_lot::Mutex::new(Pairing::new(true, [0x22; 16]).unwrap());
    pairing.lock().turn_private();
    let config = WithPairing(&pairing);
    let mut rig = Rig::new(&world(&[]));
    let mut rng = SeededRandom::new(5);
    // What the host answers, once it stored what it has to.
    let send = |rig: &mut Rig, from: PeerId, datagram: &[u8]| {
        let at = rig.at();
        let host = &mut rig.host;
        let mut actions = host
            .handle_datagram(&mut rig.session, from, datagram, &config, at)
            .expect("v3's own");
        for job in host.take_jobs() {
            let done = run_job(rig.store.as_mut().unwrap(), job);
            actions.merge(host.job_done(&mut rig.session, done, &config, at));
        }
        actions.replies.pop().map(|(_, datagram)| datagram)
    };
    let mut pair = |rig: &mut Rig, from: PeerId, code: u32| {
        let mut ipad = CodeClient::new(code, "0.4.0", &mut rng);
        let mut ask = ipad.ask();
        let invitation = loop {
            let answer = send(rig, from, &ask)?;
            match ipad.handle(&answer, |_| id(2), &mut rng)? {
                CodeEvent::Send(next) => ask = next,
                CodeEvent::Agreed(invitation) => break invitation,
                CodeEvent::Refused(why) => return Some(Err(why)),
            }
        };
        let hello = asking("iPad");
        let mut paired =
            PairingClient::start_from(&invitation, &id(2), "0.4.0", &hello, 50_000, &mut rng)
                .unwrap();
        let answer = send(rig, from, paired.msg1())?;
        if let Ok(Answer::Refused { why, .. }) = Answer::parse(&answer) {
            return Some(Err(why));
        }
        let accept = paired.read_msg2(&answer).unwrap();
        assert_eq!(accept.host_name, TestConfig.host_name());
        let confirm = paired.confirm(None).unwrap();
        paired.handle_record(&send(rig, from, &confirm)?).map(Ok)
    };
    let peer = |last| PeerId::udp(SocketAddr::from(([10, 0, 0, last], 50_000)));

    let code = pairing.lock().code();
    let result = pair(&mut rig, peer(5), code);
    assert!(matches!(result, Some(Ok(PairResult::Done(_)))));
    assert_eq!(rig.host.snapshot().devices().len(), 1);
    assert_ne!(pairing.lock().code(), code, "one iPad for each code");
    assert_eq!(
        pair(&mut rig, PeerId::usb(3), code),
        None,
        "over Wi-Fi only"
    );

    let wrong = pairing.lock().code() % 999_999 + 1;
    let tries = crate::pairing::CODE_BUDGET as u8;
    for n in 0..tries {
        rig.now += Duration::from_secs(1);
        let result = pair(&mut rig, peer(10 + n), wrong);
        assert_eq!(result, Some(Err(Refusal::Wrong)));
    }
    rig.now += Duration::from_secs(1);
    assert!(pairing.lock().code_pairing_paused(rig.at()).is_some());
    let code = pairing.lock().code();
    let result = pair(&mut rig, peer(5), code);
    assert_eq!(result, Some(Err(Refusal::Paused)));

    // Without its store nobody pairs, also when v2 is open.
    rig.host.pairings = Pairings::Unavailable("a test".into());
    let result = pair(&mut rig, peer(5), code);
    assert_eq!(result, Some(Err(Refusal::Closed)));
    rig.session.set_connections(Connections::Both);
    let result = pair(&mut rig, peer(5), code);
    assert_eq!(result, Some(Err(Refusal::Closed)));
}

/// An iPad that names a key it holds gets the proof of that key or none. The
/// token shows which PC this is only while iPads use it.
#[test]
fn an_ipad_asks_whether_this_is_the_host_of_its_key() {
    use eternal_wire::v2::control::{encode_control, identity_message, Identify, IDENTIFY_VERSION};

    struct AtHome(parking_lot::Mutex<Pairing>);
    impl ConfigSource for AtHome {
        fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
            Some(&self.0)
        }
        fn stream_config(&self) -> StreamConfig {
            TestConfig.stream_config()
        }
        fn host_name(&self) -> String {
            TestConfig.host_name()
        }
        fn identity_endpoints(&self) -> Option<(u16, Vec<[u8; 4]>)> {
            Some((9876, vec![[192, 168, 1, 20]]))
        }
    }

    let mut rig = Rig::new(&world(&[(1, 1, None, true, 0)]));
    rig.session.set_connections(Connections::Both);
    let config = AtHome(parking_lot::Mutex::new(
        Pairing::new(true, [0x22; 16]).unwrap(),
    ));
    let at = rig.at();
    let mut last = 0;
    let mut ask = |rig: &mut Rig, dev_id| {
        // One address asks only so often.
        last += 1;
        let nonce = [9; 16];
        let asked = ControlMessage::Identify(Identify {
            version: IDENTIFY_VERSION,
            nonce,
            dev_id,
        });
        let from = PeerId::udp(SocketAddr::from(([10, 0, 0, last], 50_000)));
        rig.host
            .handle_datagram(
                &mut rig.session,
                from,
                &encode_control(0, 1, &asked),
                &config,
                at,
            )
            .and_then(|actions| Some(parsed(&actions.replies.first()?.1)))
            .map(|answer| match answer {
                ControlMessage::Identity(identity) => identity,
                other => panic!("no identity: {other:?}"),
            })
    };
    let identity = ask(&mut rig, Some(id(1))).expect("the host has this key");
    let signed = identity_message(&identity.nonce, identity.port, &identity.addresses);
    assert_eq!(identity.addresses, [[192, 168, 1, 20]]);
    assert_eq!(
        identity.proof,
        eternal_wire::v3::pairing::identity_mac(&key(1), &signed)
    );

    let identity = ask(&mut rig, None).expect("an iPad with the token");
    let (port, addresses) = (identity.port, &identity.addresses);
    let proof = config.0.lock().identity_proof(&[9; 16], port, addresses);
    assert_eq!(identity.proof, proof);
    for connections in [Connections::Both, Connections::V3] {
        rig.session.set_connections(connections);
        // Without the key it shows none, and the same one each time.
        let without = ask(&mut rig, Some(id(2))).expect("the host is there");
        let signed = identity_message(&without.nonce, without.port, &without.addresses);
        let mac = |key| eternal_wire::v3::pairing::identity_mac(key, &signed);
        assert_ne!(without.proof, mac(&key(2)));
        let by_token = config.0.lock().identity_proof(&[9; 16], port, addresses);
        assert_ne!(without.proof, by_token);
        assert_eq!(ask(&mut rig, Some(id(2))), Some(without.clone()));
        let another = ask(&mut rig, Some(id(3))).unwrap();
        assert_ne!(another.proof, without.proof);
    }
    assert_eq!(ask(&mut rig, None), None, "nobody uses the token any more");
    assert!(ask(&mut rig, Some(id(1))).is_some());
}

#[test]
fn an_ipad_pairs_by_qr_then_connects_and_finalizes() {
    let mut rig = Rig::new(&world(&[]));
    let mut pad = Pad::new(50_000);
    let (_, key, answer) = pair(&mut rig, pad.addr, 7, None);
    let Some(PairResult::Done(status)) = answer else {
        panic!("PairDone, after the write: {answer:?}");
    };
    assert_eq!(status.held, vec![(key.dev_id, RecordState::Pending)]);
    let stored = rig
        .store()
        .records()
        .into_iter()
        .find(|r| r.dev_id == key.dev_id)
        .expect("written");
    assert_eq!(
        (
            stored.slot_id,
            stored.state,
            stored.replaces,
            stored.device_name.as_str()
        ),
        (id(7), RecordState::Pending, None, "Paired iPad")
    );
    assert!(rig
        .store()
        .snapshot()
        .key(&key.dev_id)
        .is_some_and(|k| *k == key.k_dev));

    // The new key connects, and that commit finalizes it.
    connect_with(&mut rig, &mut pad, &key);
    assert!(pad.live().is_some());
    assert_eq!(
        rig.store()
            .records()
            .into_iter()
            .find(|r| r.dev_id == key.dev_id)
            .map(|r| r.state),
        Some(RecordState::Active)
    );

    // The QR is used up: pairing again needs a new one.
    let at = rig.at();
    assert!(rig.host.open_pairing(at, host_addr(), "PC").is_ok());
}

#[test]
fn a_re_pairing_with_a_replace_proof_takes_over_the_slot() {
    let mut rig = Rig::new(&world(&[(0x11, 1, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    let (_, key, answer) = pair(&mut rig, pad.addr, 1, Some(0x11));
    assert!(matches!(answer, Some(PairResult::Done(_))));
    let stored = rig
        .store()
        .records()
        .into_iter()
        .find(|r| r.dev_id == key.dev_id)
        .unwrap();
    assert_eq!(stored.replaces, Some(id(0x11)), "the proof checked out");
    connect_with(&mut rig, &mut pad, &key);
    assert!(pad.live().is_some());
    assert!(
        rig.tombstoned(0x11),
        "the old record is retired at Finalize"
    );

    // Without a proof the device hears that the slot is in use.
    let mut rig = Rig::new(&world(&[(0x11, 1, None, true, 0)]));
    let pad = Pad::new(50_000);
    let (_, key, answer) = pair(&mut rig, pad.addr, 1, None);
    let taken = eternal_wire::v3::wire::PAIR_REFUSED_SLOT_TAKEN;
    assert_eq!(answer, Some(PairResult::Refused(taken)));
    assert_eq!(rig.state(0x11), Some(RecordState::Active));
    assert!(rig.store().snapshot().key(&key.dev_id).is_none());
}

#[test]
fn caps_refuse_a_pairing_and_a_full_host_opens_no_window() {
    // Slot 1 holds 1 active and 3 pending: the write is refused.
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x12, 1, Some(0x11), false, 0),
        (0x13, 1, Some(0x11), false, 0),
        (0x14, 1, Some(0x11), false, 0),
    ]));
    let pad = Pad::new(50_000);
    let (_, key, answer) = pair(&mut rig, pad.addr, 1, Some(0x11));
    assert_eq!(
        answer,
        Some(PairResult::Refused(
            eternal_wire::v3::wire::PAIR_REFUSED_TOO_MANY
        ))
    );
    assert!(rig.store().snapshot().key(&key.dev_id).is_none());

    // 64 records: no QR at all.
    let records: Vec<(u8, u8, Option<u8>, bool, u64)> =
        (0..64u8).map(|n| (0x40 + n, n, None, true, 0)).collect();
    let mut rig = Rig::new(&world(&records));
    let at = rig.at();
    assert_eq!(
        rig.host.open_pairing(at, host_addr(), "PC").err(),
        Some(PairingClosed::Full)
    );
}

#[test]
fn pairings_that_are_unavailable_open_no_window() {
    let host = &mut V3Host::new(
        HOST_ID,
        None,
        Pairings::Unavailable("test".into()),
        Box::new(SeededRandom::new(1)),
        Instant::now(),
        WALL_S * 1_000_000,
    );
    assert_eq!(
        host.open_pairing(Instant::now(), host_addr(), "PC").err(),
        Some(PairingClosed::Unavailable)
    );
}

/// Fails the store at every step of the pairing write, with the store
/// reopened the way the writer does: the record is there or not, PairDone
/// went out only if it is, and the iPad's next confirm finishes the job.
#[test]
fn a_crash_in_the_pairing_write_never_answers_what_isnt_stored() {
    for cookies in [CookieMode::UnderLoad, CookieMode::Always] {
        crash_in_the_pairing_write(cookies);
    }
}

fn crash_in_the_pairing_write(cookies: CookieMode) {
    for k in 0.. {
        let world = world(&[]);
        let (store, _, live) = world.open();
        let mut rig = Rig::with_cookies(store, live, cookies);
        let pad = Pad::new(50_000);
        let at = rig.at();
        let qr = rig.host.open_pairing(at, host_addr(), "PC").unwrap();
        let mut ipad = PairingClient::start(
            &qr,
            &id(7),
            "0.4.0",
            &asking("iPad"),
            pad.addr.port(),
            &mut SeededRandom::new(3),
        )
        .unwrap();
        let msg2 = pair_msg1(&mut rig, pad.addr, &mut ipad);
        let accept = ipad.read_msg2(&msg2[0].1).unwrap();
        let dev_id = accept.dev_id;
        assert_eq!(
            rig.host.pairing.cookie_replies() > 0,
            cookies == CookieMode::Always
        );
        let base = rig.live.steps.count.get();
        rig.live.steps.crash_at.set(Some(base + k));
        let confirm = ipad.confirm(None).unwrap();
        let answer = rig
            .receive(pad.addr, &confirm)
            .iter()
            .find_map(|(_, d)| ipad.handle_record(d));
        let crashed = rig.live.steps.count.get() > base + k;
        rig.live.steps.crash_at.set(None);
        let held = rig.store().snapshot().key(&dev_id).is_some();
        assert_eq!(matches!(answer, Some(PairResult::Done(_))), held, "k={k}");
        assert_eq!(rig.host.held_invalid(), 0);
        // A restart finds the same.
        let (reopened, _, _) = rig.live.same_boot().open();
        check_invariants(&reopened);
        assert_eq!(reopened.snapshot().key(&dev_id).is_some(), held);
        if !held {
            // The iPad retries its confirm: written now, and answered.
            rig.now += Duration::from_millis(100);
            let retry = ipad.confirm(None).unwrap();
            let answer = rig
                .receive(pad.addr, &retry)
                .iter()
                .find_map(|(_, d)| ipad.handle_record(d));
            assert!(matches!(answer, Some(PairResult::Done(_))), "k={k}");
            assert!(rig.store().snapshot().key(&dev_id).is_some());
        }
        if !crashed {
            break;
        }
        assert!(k < 100, "a write of bounded steps");
    }
}

/// The store closes while a pairing write is in flight, or while a QR is
/// open: the window closes, the pairing ends unanswered, and no message 1
/// gets a message 2 any more.
#[test]
fn a_store_that_closes_ends_pairing() {
    for writing in [true, false] {
        let mut rig = Rig::new(&world(&[(0x11, 1, None, true, 0)]));
        rig.hold_jobs = true;
        let pad = Pad::new(50_000);
        let at = rig.at();
        let qr = rig.host.open_pairing(at, host_addr(), "PC").unwrap();
        let mut ipad = PairingClient::start(
            &qr,
            &id(7),
            "0.4.0",
            &asking("iPad"),
            pad.addr.port(),
            &mut SeededRandom::new(5),
        )
        .unwrap();
        if writing {
            let msg2 = rig.receive(pad.addr, ipad.msg1());
            ipad.read_msg2(&msg2[0].1).unwrap();
            let confirm = ipad.confirm(None).unwrap();
            rig.receive(pad.addr, &confirm);
            assert!(
                rig.host.pairing.in_flight(Duration::ZERO),
                "the write is in flight"
            );
        }
        // Every store step fails from here, the reopen's too.
        rig.transient = false;
        let base = rig.live.steps.count.get();
        rig.live.steps.crash_at.set(Some(base));
        let sends = if writing {
            rig.pump()
        } else {
            let at = rig.at();
            let actions = rig
                .host
                .remove(&mut rig.session, &[id(0x11)], &TestConfig, at);
            let mut sends = rig.take(actions);
            sends.extend(rig.pump());
            sends
        };
        assert!(matches!(rig.host.pairings(), Pairings::Unavailable(_)));
        assert!(
            sends.iter().all(|(_, d)| ipad.handle_record(d).is_none()),
            "no answer for a write that may or may not have landed"
        );
        assert!(!rig.host.pairing.is_open());
        assert_eq!(rig.host.pairing.session_id(), None);
        // A message 1 now gets nothing.
        let mut fresh = PairingClient::start(
            &qr,
            &id(8),
            "0.4.0",
            &asking("iPad"),
            pad.addr.port(),
            &mut SeededRandom::new(6),
        )
        .unwrap();
        assert!(rig.receive(pad.addr, fresh.msg1()).is_empty());
        assert!(fresh.read_msg2(&[]).is_err());
    }
}

/// Connects `pad` with record 0x21 and returns its session.
fn connect_shared(shared: &crate::control::SharedControl, pad: &mut Pad, start: Instant) -> u32 {
    connect_shared_as(shared, pad, 0x21, start, &TestConfig)
}

fn connect_shared_as(
    shared: &crate::control::SharedControl,
    pad: &mut Pad,
    dev: u8,
    start: Instant,
    config: &impl ConfigSource,
) -> u32 {
    let clock = WALL_S * 1_000_000;
    let key = ClientKey {
        dev_id: id(dev),
        k_dev: key(dev),
    };
    let from = PeerId::udp(pad.addr);
    let mut to_host: VecDeque<_> = pad.client.connect(Duration::ZERO, key, clock).into();
    while let Some(output) = to_host.pop_front() {
        let ClientOutput::Send(datagram) = output else {
            continue;
        };
        let actions = on_datagram(shared, from, &datagram, config, start).unwrap();
        for (_, reply) in actions.replies {
            to_host.extend(pad.client.handle_datagram(Duration::ZERO, &reply, clock));
        }
    }
    // Its ack waits for the store; a heartbeat makes it live as well.
    for (_, reply) in tick(shared, config, true, start).replies {
        pad.client.handle_datagram(Duration::ZERO, &reply, clock);
    }
    let limit = Instant::now() + Duration::from_secs(10);
    while pad.live().is_none() {
        assert!(Instant::now() < limit, "connected");
        std::thread::sleep(Duration::from_millis(1));
        for (_, reply) in on_jobs_done(shared, config, start).unwrap().replies {
            pad.client.handle_datagram(Duration::ZERO, &reply, clock);
        }
    }
    pad.live().unwrap()
}

/// The host stops taking older iPads once the only one it knows has moved.
/// The list shows it, and a removed one is off the list and has to pair again.
#[test]
fn an_ipad_that_moved_is_on_the_list_and_can_be_removed() {
    let world = world(&[(0x21, 2, None, true, 0)]);
    let start = Instant::now();
    // The list doesn't wait for the store.
    let (writer, snapshot, _go, _thread) = panicking_writer(&world, 0);
    let shared = runtime_with(writer, snapshot, start);
    shared.session.lock().set_connections(Connections::Both);
    let connections = || shared.session.lock().connections();
    let pairing = shared.pairing.clone();
    let token = pairing.lock().token();
    let config = WithPairing(&pairing);
    pairing.lock().ipads = crate::ipads::Ipads::kept_from_the_start();
    pairing.lock().ipads.seen(77, false, WALL_S);
    let row = |connected| Paired {
        slot: id(2),
        name: "iPad 33".into(),
        connected,
    };
    let list = || paired(&shared).unwrap().unwrap();
    assert_eq!(list(), [row(false)]);
    tick(&shared, &config, false, start);
    assert_eq!(connections(), Connections::Both, "it has yet to move");
    connect_shared_as(&shared, &mut Pad::new(50_000), 0x21, start, &config);
    assert_eq!(list(), [row(true)]);
    tick(&shared, &config, false, start + EXPIRE_CHECK);
    assert_eq!(connections(), Connections::V3);
    assert!(!pairing.lock().ipads.takes_older());

    let closed = pairing.lock().token();
    assert_ne!(closed, token, "no iPad needs the old one");
    remove(&shared, Some(&id(2))).unwrap();
    assert_ne!(pairing.lock().token(), closed);
    tick(&shared, &config, false, start + EXPIRE_CHECK);
    assert_eq!(list(), []);
    let peer = PeerId::udp(Pad::new(50_000).addr);
    let hello = |auth_token| {
        let datagram = hello(3, auth_token);
        match parse_control(&datagram) {
            Ok((_, ControlMessage::Hello2(hello))) => hello,
            _ => unreachable!(),
        }
    };
    let mut pairing = pairing.lock();
    let hello = hello(token);
    assert_eq!(pairing.offers(peer, &hello, false), None);
    assert!(pairing.authorize(peer, &hello, start).is_err());
    let cable = PeerId::usb(3);
    assert_eq!(
        pairing.offers(cable, &hello, false),
        Some(None),
        "as any iPad on it"
    );
}

#[test]
fn wake_information_only_reaches_a_device_that_asked_inside_its_private_session() {
    use crate::power::wake::packet;
    use eternal_wire::v2::control::{Wake, FEATURE_WAKE};
    let facts = Wake {
        armed: true,
        sleep: true,
        prefix: 24,
        ipv4: [10, 0, 0, 2],
        mac: [2, 17, 34, 51, 68, 85],
    };
    for features in [0, FEATURE_WAKE] {
        let world = world(&[(0x21, 2, None, true, 0)]);
        let (store, _, _live) = world.open();
        let start = Instant::now();
        let (writer, snapshot, _go, _thread) = panicking_writer(&world, 0);
        drop(store);
        let shared = runtime_with(writer, snapshot, start);
        let mut pad = Pad::with_features(50_000, features);
        connect_shared(&shared, &mut pad, start);
        for cards in [&[facts][..], &[]] {
            let queued = packet(
                &mut shared.session.lock(),
                cards.first().copied().unwrap_or_default(),
            );
            if features == 0 {
                assert!(queued.is_none());
                continue;
            }
            let (to, bytes) = queued.unwrap();
            assert_eq!(to, pad.peer());
            let Seal::Sealed(record) = seal(&shared.v3, &bytes, start) else {
                panic!("private session")
            };
            let delivered = pad
                .client
                .handle_datagram(Duration::ZERO, &record, WALL_S * 1_000_000);
            let expected = cards.first().copied().unwrap_or_default();
            let clear = encode_control(0, 0, &ControlMessage::Wake(expected));
            assert!(delivered.iter().any(|message| matches!(message,
                ClientOutput::Deliver{inner_type,body,..} if *inner_type == PacketType::Wake as u8 && body[..] == clear[CONTROL_HEADER_SIZE..])));
        }
    }
}

/// Any other v2 message the host has for the iPad goes sealed, too, and
/// nowhere once its session is over.
#[test]
fn a_screen_state_reaches_the_ipad_sealed() {
    let world = world(&[(0x21, 2, None, true, 0)]);
    let (store, _, _live) = world.open();
    let start = Instant::now();
    let (writer, snapshot, _go, _thread) = panicking_writer(&world, 0);
    drop(store);
    let shared = runtime_with(writer, snapshot, start);
    let mut pad = Pad::new(50_000);
    let from = PeerId::udp(pad.addr);
    let state = ControlMessage::ScreenState(Default::default());
    connect_shared(&shared, &mut pad, start);

    let (to, datagram) = shared.session.lock().encode_for_client(&state).unwrap();
    assert_eq!(to, from);
    let Seal::Sealed(datagram) = seal(&shared.v3, &datagram, start) else {
        panic!("connected");
    };
    let body = encode_control(0, 0, &state)[CONTROL_HEADER_SIZE..].to_vec();
    let clock = WALL_S * 1_000_000;
    let delivered = pad.client.handle_datagram(Duration::ZERO, &datagram, clock);
    assert!(delivered.iter().any(
        |o| matches!(o, ClientOutput::Deliver { inner_type, body: b, .. }
            if *inner_type == PacketType::ScreenState as u8 && *b == body)
    ));
    let (_, datagram) = shared.session.lock().encode_for_client(&state).unwrap();
    assert!(matches!(
        seal(&parking_lot::Mutex::new(None), &datagram, start),
        Seal::Over
    ));
}

#[test]
fn a_goodbye_tells_the_ipad_the_hosts_own_reason() {
    use eternal_wire::v2::control::FEATURE_SCREEN_CONTROLS;
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::with_features(50_000, FEATURE_SCREEN_CONTROLS);
    connect(&mut rig, &mut pad, 0x21);
    let at = rig.at();
    assert!(rig.session.disconnect(at));
    // A packet from the iPad may already be on its way.
    ping(&mut rig, &mut pad);
    let sends = rig.tick(false);
    to_pad(&mut rig, &mut pad, sends);
    assert!(pad.saw(
        |o| matches!(o, ClientOutput::Closed { reason: ClientClose::HostBye(reason), .. }
        if *reason == ByeReason::HostDisconnected as u8)
    ));
    assert!(rig.host.table().live_session(&id(0x21)).is_none());
}

/// Disconnect leaves the iPad's goodbye for the next tick. Another iPad
/// whose HELLO commits first must not turn it into a lost signal.
#[test]
fn a_new_ipad_admitted_before_the_tick_keeps_the_disconnects_reason() {
    use eternal_wire::v2::control::FEATURE_SCREEN_CONTROLS;
    let mut rig = Rig::new(&world(&[
        (0x11, 1, None, true, 0),
        (0x21, 2, None, true, 0),
    ]));
    let mut first = Pad::with_features(50_000, FEATURE_SCREEN_CONTROLS);
    connect(&mut rig, &mut first, 0x11);
    let old = first.live().expect("live");
    let at = rig.at();
    assert!(rig.session.disconnect(at));

    let mut second = Pad::new(50_001);
    second.addr = SocketAddr::from(([10, 0, 0, 6], 50_001));
    let clock = Pad::clock(&rig);
    let hello = ClientKey {
        dev_id: id(0x21),
        k_dev: key(0x21),
    };
    let mut to_host: VecDeque<Vec<u8>> = VecDeque::new();
    let mut for_first = Vec::new();
    let absorb = |pad: &mut Pad, outputs: Vec<ClientOutput>, to_host: &mut VecDeque<_>| {
        for output in outputs {
            match output {
                ClientOutput::Send(datagram) => to_host.push_back(datagram),
                other => pad.seen.push(other),
            }
        }
    };
    let outputs = second.client.connect(rig.now, hello, clock);
    absorb(&mut second, outputs, &mut to_host);
    while let Some(datagram) = to_host.pop_front() {
        for (to, reply) in rig.receive(second.addr, &datagram) {
            if to.addr == Some(first.addr) {
                for_first.push((to, reply));
                continue;
            }
            let clock = Pad::clock(&rig);
            let outputs = second.client.handle_datagram(rig.now, &reply, clock);
            absorb(&mut second, outputs, &mut to_host);
        }
    }
    assert!(second.live().is_some(), "the second iPad streams");
    for_first.extend(rig.tick(false));
    to_pad(&mut rig, &mut first, for_first);
    let closed: Vec<_> = first
        .seen
        .iter()
        .filter_map(|o| match o {
            ClientOutput::Closed { session_id, reason } if *session_id == old => Some(*reason),
            _ => None,
        })
        .collect();
    assert_eq!(
        closed,
        [ClientClose::HostBye(ByeReason::HostDisconnected as u8)]
    );
}

/// While the PC can't serve a client, a v3 one isn't let in either.
#[test]
fn no_session_starts_while_the_stream_is_closed_to_clients() {
    use super::super::session::NotStreaming;
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::new(50_000);
    for (state, answer) in [
        (NotStreaming::Stopped, declined(HelloStatus::Stopped, "")),
        (
            NotStreaming::Restarting,
            declined(HelloStatus::Restarting, ""),
        ),
        (
            NotStreaming::Failed(FailedReason::Encoder),
            declined(HelloStatus::Failed, FailedReason::Encoder.token()),
        ),
    ] {
        rig.session.set_not_streaming(Some(state));
        connect(&mut rig, &mut pad, 0x21);
        assert!(!rig.session.is_active());
        assert_eq!(pad.declined(), Some(&answer));
    }

    rig.session.set_not_streaming(None);
    rig.session.begin_update(false);
    let mut asking = Pad::new(50_001);
    connect(&mut rig, &mut asking, 0x21);
    assert!(!rig.session.is_active());
    assert_eq!(asking.declined(), None, "not a word, as from v2");

    rig.session.end_update();
    connect(&mut rig, &mut pad, 0x21);
    assert!(rig.session.v3_session_id().is_some());
}

/// The browser viewer encrypts its own links: a browser keeps its v2
/// session, and hears it as it is.
#[test]
fn a_browser_connects_beside_v3_and_an_ipad_waits_its_turn() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let browser = PeerId::browser(3);
    let (header, hello) = eternal_wire::v2::control::parse_control(&v2_hello()).unwrap();
    let at = rig.at();
    let actions = rig
        .session
        .handle_datagram(browser, &header, hello, 71, &TestConfig, at);
    assert_eq!(actions.new_target, Some(browser));

    let sends = rig.tick(true);
    assert!(matches!(
        eternal_wire::v2::control::parse_control(&sends[0].1),
        Ok((_, ControlMessage::Heartbeat(_)))
    ));
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    assert_eq!(pad.declined(), Some(&declined(HelloStatus::Busy, "")));

    let at = rig.at();
    assert!(rig.session.disconnect(at));
    let sends = rig.tick(false);
    assert!(matches!(
        eternal_wire::v2::control::parse_control(&sends[0].1),
        Ok((_, ControlMessage::Bye(ByeReason::UserDisconnect)))
    ));
}

/// The transport's own links and a connected v3 iPad on a socket of its own.
struct Connected {
    shared: crate::control::SharedControl,
    links: TransportLinks,
    host: SocketAddr,
    client: tokio::net::UdpSocket,
    pad: Pad,
    session_id: u32,
    /// Keeps the store's writer waiting.
    _go: std::sync::mpsc::Sender<()>,
}

impl Connected {
    async fn with_features(features: u16) -> Self {
        Self::with_hello(0x21, |hello| hello.feature_caps = features).await
    }

    async fn with_hello(dev: u8, change: impl FnOnce(&mut HelloPayload)) -> Self {
        let world = world(&[(0x21, 2, None, true, 0), (0xC1, 3, None, true, 0)]);
        let start = Instant::now();
        let (writer, snapshot, go, _thread) = panicking_writer(&world, 1);
        let shared = runtime_with(writer, snapshot, start);
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host = socket.local_addr().unwrap();
        let links = TransportLinks::new(socket, &shared);
        let client = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let address = client.local_addr().unwrap();
        let mut pad = Pad::with_hello(address.port(), change);
        pad.addr = address;
        if dev == 0xC1 {
            // The one beside the screen gets no heartbeat: only the ack
            // makes its session live.
            go.send(()).unwrap();
        }
        let session_id = connect_shared_as(&shared, &mut pad, dev, start, &TestConfig);
        *shared.target_addr.lock() = PeerId::udp(address);
        Self {
            shared,
            links,
            host,
            client,
            pad,
            session_id,
            _go: go,
        }
    }

    /// The next packet from the PC, which must be sealed, as the v2 datagram
    /// it carries.
    async fn next(&mut self) -> Vec<u8> {
        let mut buffer = [0; 2048];
        let (len, _) =
            tokio::time::timeout(Duration::from_secs(10), self.client.recv_from(&mut buffer))
                .await
                .expect("a packet from the PC")
                .unwrap();
        assert!(len <= eternal_wire::v2::MAX_DGRAM_SIZE, "{len} bytes");
        assert_eq!(buffer[3], eternal_wire::v3::SEALED_TYPE);
        let clock = WALL_S * 1_000_000;
        let out = self
            .pad
            .client
            .handle_datagram(Duration::ZERO, &buffer[..len], clock);
        let [ClientOutput::Deliver {
            session_id,
            counter,
            inner_type,
            body,
            ..
        }] = &out[..]
        else {
            panic!("one message: {out:?}");
        };
        media_datagram(*inner_type, *session_id, body)
            .or_else(|| rebuild_control(*inner_type, *session_id, *counter, body))
            .unwrap()
    }

    async fn send(&mut self, kind: PacketType, message: &ControlMessage) {
        let body = encode_control(0, 0, message)[CONTROL_HEADER_SIZE..].to_vec();
        let record = self
            .pad
            .client
            .seal(Duration::ZERO, kind as u8, &body)
            .unwrap();
        self.client.send_to(&record, self.host).await.unwrap();
    }
}

/// The largest pointer image chunks and the position both arrive, sealed.
#[tokio::test]
async fn an_ipad_that_draws_the_pointer_gets_it_apart_from_the_video() {
    use crate::capture::pointer::{PointerImage, Position};
    use eternal_wire::v2::control::{FEATURE_DRAWS_POINTER, POINTER_CHUNK_MAX};
    let mut link = Connected::with_features(FEATURE_DRAWS_POINTER).await;
    assert_eq!(
        link.shared.session.lock().pointer_session_id(),
        Some(link.session_id)
    );
    let live = crate::supervisor::Publisher::live(&link.shared);
    let bytes: Vec<u8> = (0..64 * 64 * 4).map(|n| (n % 251) as u8).collect();
    let image = PointerImage {
        source_type: 2,
        flags: 0,
        width: 64,
        height: 64,
        hot: (0, 0),
        bytes: bytes.clone(),
    };
    link.shared.pointer.set_shape(live, image);
    let live = crate::supervisor::Publisher::live(&link.shared);
    let position = Position {
        visible: true,
        x: 10,
        y: 20,
        host_time_us: 0,
    };
    link.shared.pointer.set_position(live, position);
    let mut sender = crate::transport::pointer::PointerSender::default();
    crate::transport::send_pointer(&mut sender, &link.links, &link.shared).await;
    let mut got = vec![0; bytes.len()];
    let mut placed = None;
    let mut chunks = 0;
    while chunks < bytes.len().div_ceil(POINTER_CHUNK_MAX) || placed.is_none() {
        match parsed(&link.next().await) {
            ControlMessage::PointerShape(chunk) => {
                let at = chunk.offset as usize;
                got[at..at + chunk.data.len()].copy_from_slice(&chunk.data);
                chunks += 1;
            }
            ControlMessage::PointerState(state) => placed = Some((state.x, state.y)),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got, bytes);
    assert_eq!(placed, Some((10, 20)));
}

#[tokio::test]
async fn sound_goes_sealed() {
    use eternal_wire::v2::control::FEATURE_WANTS_AUDIO;
    let mut link = Connected::with_features(FEATURE_WANTS_AUDIO).await;
    link.shared
        .audio_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let packet = crate::audio::SessionPacket {
        session_id: link.session_id,
        stream: crate::stats::PIPELINE_STATS.lock().audio.stream,
        packet: crate::audio::AudioPacket {
            seq: 3,
            capture_ts_us: crate::clock::host_now_us(),
            discontinuity: false,
            opus: vec![0xF8, 0xFF, 0xFE],
        },
    };
    crate::transport::audio::AudioSender::default()
        .send(packet, &link.links, &link.shared, 7)
        .await;
    let datagram = link.next().await;
    let (header, opus) = eternal_wire::v2::audio::AudioHeader::decode(&datagram).unwrap();
    assert_eq!((header.audio_seq, header.stream_epoch), (3, 7));
    assert_eq!(opus, [0xF8, 0xFF, 0xFE]);
}

/// The iPad asks for a lost packet while the frame is still being sent: the
/// answer doesn't wait for the frame's end. Its other messages do, unopened.
#[tokio::test]
async fn a_lost_packet_is_answered_while_its_frame_is_still_being_sent() {
    use crate::transport::*;
    use eternal_wire::v2::control::{Nack, Ping, FEATURE_SUPPORTS_NACK};
    let mut link = Connected::with_features(FEATURE_SUPPORTS_NACK).await;
    let mut state = LoopState {
        awaiting_keyframe: true,
        tablet_display: None,
        tablet_gate: Default::default(),
        retransmit_ring: Default::default(),
        fault: FaultInjector::new(0.0, 0.0, Duration::ZERO),
        input: crate::input::InputThread::default().begin(Default::default()),
        abr: AbrController::new(15_000_000, true),
        pointer: Default::default(),
        on_the_way: Default::default(),
    };
    let mut original = vec![0xAB; MEDIA_HEADER_SIZE + 1];
    MediaHeader {
        session_id: link.session_id,
        stream_epoch: 1,
        frame_seq: 9,
        frag_index: 0,
        frag_count: 1,
        is_keyframe: false,
        is_retransmit: false,
        capture_ts_us: 1234,
        payload_len: 1,
    }
    .encode_into(&mut original);
    state.retransmit_ring.insert(1, 9, vec![original]);
    link.send(PacketType::Ping, &ControlMessage::Ping(Ping { t1_us: 42 }))
        .await;
    let nack = ControlMessage::Nack(Nack {
        stream_epoch: 1,
        frame_seq: 9,
        frag_count: 1,
        missing: vec![0],
    });
    link.send(PacketType::Nack, &nack).await;

    let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
    let supervisor = StreamSupervisor {
        tx: supervisor_tx,
        generation: 1,
    };
    let mut waiting = WaitingControl::default();
    // The links leave the fixture: the frame is sent by one task, and the
    // iPad's side of the test runs beside it.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let links = std::mem::replace(&mut link.links, TransportLinks::new(socket, &link.shared));
    let shared = link.shared.clone();
    let (sent, still_sending) = tokio::sync::oneshot::channel::<()>();
    let sending = async {
        let timer = async {
            let _ = still_sending.await;
        };
        repair_while_pacing(
            &links,
            &mut state,
            &shared,
            &TestConfig,
            &supervisor,
            timer,
            &mut waiting,
        )
        .await;
    };
    let repaired = async {
        let datagram = link.next().await;
        let (header, _) = MediaHeader::decode(&datagram).unwrap();
        assert!(header.is_retransmit && header.frame_seq == 9);
        sent.send(()).unwrap();
    };
    tokio::join!(sending, repaired);

    let Some(LinkEvent::Datagram(from, ping)) = waiting.client.pop_front() else {
        panic!("the ping waits");
    };
    assert!(waiting.client.is_empty() && waiting.next().is_none());
    let answered = on_datagram(&shared, from, &ping, &TestConfig, Instant::now()).unwrap();
    assert_eq!(answered.replies.len(), 1, "a pong");
}

/// A host that takes both, with `records` in its store.
fn both(records: &[(u8, u8, Option<u8>, bool, u64)]) -> Rig {
    let mut rig = Rig::new(&world(records));
    rig.session.set_connections(Connections::Both);
    rig
}

fn parsed(datagram: &[u8]) -> ControlMessage {
    eternal_wire::v2::control::parse_control(datagram)
        .expect("a v2 message, as it is")
        .1
}

const OLD_IPAD: SocketAddr =
    SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 9)), 50_000);

/// The old iPad's HELLO2, and the answer.
fn connect_v2(rig: &mut Rig) -> HelloAck {
    let sends = rig.receive(OLD_IPAD, &v2_hello());
    let Some(ControlMessage::HelloAck(ack)) = sends.last().map(|(_, sent)| parsed(sent)) else {
        panic!("a HelloAck");
    };
    ack
}

#[test]
fn a_host_that_takes_both_serves_either_ipad_in_its_own_way() {
    let mut rig = both(&[(0x21, 2, None, true, 0)]);
    let ack = connect_v2(&mut rig);
    assert_eq!((ack.status, ack.accepted_version), (HelloStatus::Ok, 2));
    assert_ne!(ack.host_caps & HOSTCAP_V3, 0);
    let sends = rig.tick(true);
    assert!(matches!(parsed(&sends[0].1), ControlMessage::Heartbeat(_)));

    // One iPad at a time, whichever way it connects.
    let mut new = Pad::with_hello(50_000, |hello| hello.device_id = 78);
    connect(&mut rig, &mut new, 0x21);
    assert_eq!(new.declined(), Some(&declined(HelloStatus::Busy, "")));
    let bye = encode_control(
        ack.session_id,
        2,
        &ControlMessage::Bye(ByeReason::UserDisconnect),
    );
    rig.receive(OLD_IPAD, &bye);
    assert!(!rig.session.is_active());

    connect(&mut rig, &mut new, 0x21);
    let session_id = new.live().expect("live");
    let sends = rig.tick(true);
    assert_eq!(sends[0].1[3], eternal_wire::v3::SEALED_TYPE);
    let busy = connect_v2(&mut rig);
    assert_eq!(busy.status, HelloStatus::Busy);
    assert_eq!(rig.session.v3_session_id(), Some(session_id));

    // A v2 message is never the v3 session's.
    rig.actions.clear();
    let event = encode_control(session_id, 9, &ControlMessage::InputEvent(input(42)));
    assert!(rig.receive(new.addr, &event).is_empty());
    assert!(!rig.any_action(|a| a.input.is_some()));
}

#[test]
fn an_ipad_moves_from_v2_to_v3_without_a_wait() {
    let mut rig = both(&[(0x21, 2, None, true, 0)]);
    assert_eq!(connect_v2(&mut rig).status, HelloStatus::Ok);
    rig.actions.clear();
    let mut pad = Pad::new(50_001);
    connect(&mut rig, &mut pad, 0x21);
    assert_eq!(rig.session.v3_session_id(), pad.live());
    assert!(pad.live().is_some());
    let pass = rig
        .actions
        .iter()
        .find(|a| a.new_target.is_some())
        .expect("the commit's pass");
    assert_eq!(pass.new_target, Some(PeerId::udp(pad.addr)));
    assert_eq!(
        pass.ended.as_ref().map(|end| end.reason),
        Some(EndReason::Superseded)
    );
    assert!(!pass.client_lost);
}

/// Makes `pad`'s session one that is held once it goes silent, and waits
/// until it is.
fn hold(rig: &mut Rig, pad: &mut Pad) {
    let report = eternal_wire::v2::control::ReceiverReport {
        frames_complete: 1,
        ..Default::default()
    };
    let body =
        &encode_control(0, 0, &ControlMessage::ReceiverReport(report))[CONTROL_HEADER_SIZE..];
    let record = pad
        .client
        .seal(rig.now, PacketType::ReceiverReport as u8, body)
        .unwrap();
    rig.receive(pad.addr, &record);
    for _ in 0..14 {
        rig.now += Duration::from_millis(250);
        rig.tick(false);
    }
    assert!(rig.session.on_hold());
}

#[test]
fn a_silent_v3_ipad_gives_way_to_a_v2_one_and_hears_it_sealed() {
    let mut rig = both(&[(0x21, 2, None, true, 0)]);
    let mut pad = Pad::new(50_001);
    connect(&mut rig, &mut pad, 0x21);
    hold(&mut rig, &mut pad);

    let sends = rig.receive(OLD_IPAD, &v2_hello());
    let (mine, theirs): (Vec<_>, Vec<_>) = sends
        .into_iter()
        .partition(|(to, _)| to.addr == Some(OLD_IPAD));
    assert!(
        matches!(parsed(&mine[0].1), ControlMessage::HelloAck(ack) if ack.status == HelloStatus::Ok)
    );
    assert_eq!(rig.session.v3_session_id(), None);
    to_pad(&mut rig, &mut pad, theirs);
    assert!(pad.saw(|o| matches!(
        o,
        ClientOutput::Closed {
            reason: ClientClose::HostBye(_),
            ..
        }
    )));
}

#[test]
fn a_mode_change_reaches_the_ipad_before_its_goodbye() {
    mode_change_goodbye(false);
}

#[test]
fn a_ping_in_flight_cannot_replace_a_mode_change_with_a_lost_signal() {
    mode_change_goodbye(true);
}

fn mode_change_goodbye(ping_in_flight: bool) {
    use super::super::session::StreamStop;
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::with_features(50_000, FEATURE_SCREEN_CONTROLS);
    connect(&mut rig, &mut pad, 0x21);
    let at = rig.at();
    rig.session
        .shut_down(at, StreamStop::ModeChange(Some(ScreenState::default())));
    if ping_in_flight {
        ping(&mut rig, &mut pad);
    }
    let sends = rig.tick(false);
    to_pad(&mut rig, &mut pad, sends);
    let heard = |f: &dyn Fn(&ClientOutput) -> bool| pad.seen.iter().position(f);
    let state = heard(&|o| {
        matches!(o, ClientOutput::Deliver { inner_type, .. }
            if *inner_type == PacketType::ScreenState as u8)
    });
    let bye = heard(&|o| {
        matches!(o, ClientOutput::Closed { reason: ClientClose::HostBye(reason), .. }
            if *reason == ByeReason::Error as u8)
    });
    assert!(state.is_some() && state < bye);
}

#[test]
fn a_graphics_tablet_takes_an_ipad_with_input_and_sends_it_no_picture() {
    TABLET.set(true);
    let mut rig = Rig::new(&world(&[
        (0x21, 2, None, true, 0),
        (0xB1, 3, None, true, 0),
    ]));
    // One without input, or that isn't allowed any, can't be one.
    for (dev, features) in [
        (0x21, FEATURE_TABLET),
        (0xB1, FEATURE_TABLET | FEATURE_WANTS_INPUT),
    ] {
        let mut pad = Pad::with_features(50_000, features);
        connect(&mut rig, &mut pad, dev);
        assert_eq!(
            pad.declined(),
            Some(&declined(HelloStatus::TabletNeedsInput, ""))
        );
    }

    rig.actions.clear();
    let mut pad = Pad::with_features(50_000, FEATURE_TABLET | FEATURE_WANTS_INPUT);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");
    assert!(pad.saw(|o| matches!(o, ClientOutput::Live { accept, .. }
        if accept.host_caps & (HOSTCAP_TABLET | HOSTCAP_NACK) == HOSTCAP_TABLET)));
    assert!(!rig.any_action(|a| a.force_idr));
    let at = rig.at();
    assert!(!rig.session.may_send_media(session_id, 1000, at));
    assert!(send_input(&mut rig, &mut pad, 7).is_some());
}

/// The device beside the screen.
fn companion(port: u16) -> Pad {
    let mut pad = Pad::with_hello(port, |hello| {
        hello.role = ROLE_COMPANION;
        hello.device_id = u64::from(port);
    });
    pad.addr = SocketAddr::from(([10, 0, 0, 7], port));
    pad
}

fn ping(rig: &mut Rig, pad: &mut Pad) {
    let ping = ControlMessage::Ping(eternal_wire::v2::control::Ping { t1_us: 5 });
    let body = &encode_control(0, 0, &ping)[CONTROL_HEADER_SIZE..];
    let record = pad
        .client
        .seal(rig.now, PacketType::Ping as u8, body)
        .unwrap();
    let sends = rig.receive(pad.addr, &record);
    to_pad(rig, pad, sends);
}

#[test]
fn a_device_beside_the_screen_has_a_session_of_its_own() {
    let mut rig = both(&[
        (0x21, 2, None, true, 0),
        (0xC1, 3, None, true, 0),
        (0xC2, 4, None, true, 0),
    ]);
    let mut screen = Pad::new(50_000);
    connect(&mut rig, &mut screen, 0x21);
    let streaming = screen.live().expect("live");
    rig.actions.clear();

    let mut phone = companion(50_010);
    connect(&mut rig, &mut phone, 0xC1);
    assert!(phone.live().is_some());
    #[cfg(target_os = "linux")]
    {
        assert_eq!(rig.host.screen_owner(streaming), Some(id(0x21)));
        assert_eq!(rig.host.screen_owner(phone.live().unwrap()), None);
    }
    assert_eq!(rig.session.v3_session_id(), Some(streaming));
    ping(&mut rig, &mut phone);
    assert_eq!(phone.delivered(PacketType::Pong as u8), 1);
    // Nothing else it says does anything, nor does it change the stream.
    let event = encode_control(0, 0, &ControlMessage::InputEvent(input(1)));
    let record = phone
        .client
        .seal(
            rig.now,
            PacketType::InputEvent as u8,
            &event[CONTROL_HEADER_SIZE..],
        )
        .unwrap();
    assert!(rig.receive(phone.addr, &record).is_empty());
    assert!(!rig.any_action(|a| {
        a.new_target.is_some() || a.force_idr || a.client_lost || a.input.is_some()
    }));

    // One at a time.
    let mut other = companion(50_020);
    connect(&mut rig, &mut other, 0xC2);
    assert_eq!(other.declined(), Some(&declined(HelloStatus::Busy, "")));

    // Each is removed alone.
    let sends = rig.remove(&[id(0xC1)]);
    assert!(sends.iter().all(|(to, _)| to.addr == Some(phone.addr)));
    to_pad(&mut rig, &mut phone, sends);
    assert!(phone.live().is_none());
    assert_eq!(rig.session.v3_session_id(), Some(streaming));
    connect(&mut rig, &mut other, 0xC2);
    assert!(other.live().is_some());
    let sends = rig.remove(&[id(0x21)]);
    to_pad(&mut rig, &mut screen, sends);
    assert!(!rig.session.is_active());
    ping(&mut rig, &mut other);
    assert_eq!(other.delivered(PacketType::Pong as u8), 1);
}

/// Asks for a session over the cable; the host's answer is still on its way.
fn asking_over_the_cable(rig: &mut Rig, port: u16, dev: u8, k_dev: Key32) -> (Pad, Sends) {
    let mut pad = Pad::new(port);
    pad.cable = Some(PeerId::usb(3));
    let clock = Pad::clock(rig);
    let key = ClientKey {
        dev_id: id(dev),
        k_dev,
    };
    let asked = pad.client.connect(rig.now, key, clock);
    let [ClientOutput::Send(msg1)] = &asked[..] else {
        panic!("{asked:?}")
    };
    let answer = rig.receive_on(pad.peer(), msg1);
    (pad, answer)
}

/// An iPad on Wi-Fi that said it goes on over the cable, a moment ago.
fn leaving_wifi() -> Rig {
    let mut rig = Rig::new(&world(&[
        (0x21, 2, None, true, 0),
        (0x31, 3, None, true, 0),
    ]));
    let mut wifi = Pad::new(50_000);
    connect(&mut rig, &mut wifi, 0x21);
    let bye = encode_control(0, 0, &ControlMessage::Bye(ByeReason::Superseded));
    let body = &bye[CONTROL_HEADER_SIZE..];
    let record = wifi
        .client
        .seal(rig.now, PacketType::Bye as u8, body)
        .unwrap();
    rig.receive(wifi.addr, &record);
    rig.now += Duration::from_millis(600);
    rig
}

/// The cable may take longer than the old session waits for it. The new one
/// goes on where it was then.
#[test]
fn a_slow_change_to_the_cable_is_not_started_over() {
    let mut rig = leaving_wifi();
    let (mut pad, answer) = asking_over_the_cable(&mut rig, 9877, 0x21, key(0x21));
    rig.now += Duration::from_millis(500);
    rig.tick(false);
    assert!(!rig.session.is_active(), "the old one is over");
    to_pad(&mut rig, &mut pad, answer);
    assert!(pad.live().is_some());
    assert_eq!(rig.session.v3_session_id(), pad.live());
}

/// Only its key says which device a session is for: the name, the device id
/// and the cable are the same here.
#[test]
fn another_device_starting_as_a_session_ends_gets_only_its_own() {
    let mut rig = leaving_wifi();
    let (_, none) = asking_over_the_cable(&mut rig, 9878, 0x21, key(0x31));
    assert!(none.is_empty(), "not the key it says");
    let (mut other, for_other) = asking_over_the_cable(&mut rig, 9879, 0x31, key(0x31));
    let (mut pad, for_pad) = asking_over_the_cable(&mut rig, 9877, 0x21, key(0x21));
    rig.now += Duration::from_millis(500);
    rig.tick(false);
    assert!(!rig.session.is_active(), "the old one is over");

    to_pad(&mut rig, &mut other, for_other);
    assert_eq!(rig.session.v3_session_id(), other.live());
    assert!(other.live().is_some());
    assert_eq!(rig.host.table().live_session(&id(0x31)), other.live());
    assert_eq!(rig.host.table().live_session(&id(0x21)), None);
    // The first iPad comes second then, as at any other time.
    to_pad(&mut rig, &mut pad, for_pad);
    assert_eq!(pad.declined(), Some(&declined(HelloStatus::Busy, "")));
    assert_eq!(rig.session.v3_session_id(), other.live());
}

/// One that goes on over another link says so, and leaves its place at once.
#[test]
fn a_device_beside_the_screen_that_says_goodbye_is_gone() {
    let mut rig = both(&[(0xC1, 3, None, true, 0), (0xC2, 4, None, true, 0)]);
    for reason in [ByeReason::Superseded, ByeReason::UserDisconnect] {
        let mut phone = companion(50_010);
        rig.now += Duration::from_millis(10);
        connect(&mut rig, &mut phone, 0xC1);
        assert!(phone.live().is_some());
        let bye = encode_control(0, 0, &ControlMessage::Bye(reason));
        let body = &bye[CONTROL_HEADER_SIZE..];
        let record = phone
            .client
            .seal(rig.now, PacketType::Bye as u8, body)
            .unwrap();
        rig.receive(phone.addr, &record);
        assert!(rig.host.companion.is_none(), "{reason:?}");
    }
    let mut other = companion(50_020);
    connect(&mut rig, &mut other, 0xC2);
    assert!(other.live().is_some());
}

#[test]
fn a_device_beside_the_screen_connects_while_nothing_streams() {
    use super::super::session::NotStreaming;
    let mut rig = both(&[(0xC1, 3, None, true, 0)]);
    rig.session.set_not_streaming(Some(NotStreaming::Stopped));
    let mut phone = companion(50_010);
    connect(&mut rig, &mut phone, 0xC1);
    assert!(phone.live().is_some());
    // Silent, it leaves by itself.
    for _ in 0..45 {
        rig.now += Duration::from_millis(250);
        rig.tick(false);
    }
    assert!(rig.host.table().live_session(&id(0xC1)).is_none());
}

#[test]
fn a_device_gets_only_the_session_it_has_the_right_to() {
    let mut rig = both(&[
        (0x21, 2, None, true, 0),
        (0xB1, 3, None, true, 0),
        (0xC1, 4, None, true, 0),
    ]);
    let unauthorized = declined(HelloStatus::Unauthorized, "");
    for (mut pad, dev) in [
        (Pad::new(50_000), 0xC1),
        (companion(50_010), 0xB1),
        (Pad::with_hello(50_020, |hello| hello.role = 9), 0x21),
    ] {
        connect(&mut rig, &mut pad, dev);
        assert_eq!(pad.declined(), Some(&unauthorized), "{dev:#x}");
    }

    // The screen without its controls: a picture, and no input.
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0xB1);
    assert!(pad.live().is_some());
    assert!(pad
        .saw(|o| matches!(o, ClientOutput::Live { accept, .. } if accept.rights == RIGHT_SCREEN)));
    assert!(send_input(&mut rig, &mut pad, 7).is_none());
}

/// What a device without the right says about its camera goes nowhere.
#[test]
fn only_a_device_with_the_right_talks_about_the_camera() {
    use eternal_wire::camera::wire::{PIECE, SPARE};
    for (mut pad, dev, may) in [
        (Pad::new(50_000), 0xB1, false),
        (Pad::new(50_000), 0x21, true),
        (companion(50_000), 0x21, true),
        (companion(50_000), 0xC1, false),
    ] {
        let mut rig = both(&[(dev, 2, None, true, 0)]);
        connect(&mut rig, &mut pad, dev);
        let session_id = pad.live().expect("live");
        let device = rig.host.camera_device(session_id);
        assert_eq!(device.is_some(), may);
        for kind in PIECE - 1..=SPARE + 1 {
            let record = pad.client.seal(rig.now, kind, b"camera").expect("live");
            rig.receive(pad.addr, &record);
            let heard = std::mem::take(&mut rig.host.from_camera);
            let is_camera = may && (PIECE..=SPARE).contains(&kind);
            let one = device.filter(|_| is_camera);
            let one = one.map(|device| (device, kind, b"camera".to_vec()));
            assert_eq!(heard, Vec::from_iter(one), "{kind:#x}");
        }
    }
}

/// Everything there was before the camera is everything still.
#[test]
fn a_device_from_before_the_camera_has_the_right_to_it() {
    let mut rig = both(&[(0x21, 2, None, true, 0)]);
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let all = RIGHT_SCREEN | RIGHT_CONTROLS | RIGHT_CAMERA;
    assert!(pad.saw(|o| matches!(o, ClientOutput::Live { accept, .. } if accept.rights == all)));
}

#[test]
fn a_device_that_showed_the_screen_can_stand_beside_it() {
    let mut rig = both(&[(0x21, 2, None, true, 0)]);
    let mut pad = Pad::new(50_000);
    connect(&mut rig, &mut pad, 0x21);
    let mut again = companion(50_010);
    // Its next session: a later timestamp, as from the same device.
    rig.now += Duration::from_millis(10);
    connect(&mut rig, &mut again, 0x21);
    assert!(again.live().is_some());
    assert!(!rig.session.is_active());
    assert!(rig.any_action(|a| a.client_lost));

    rig.now += Duration::from_millis(10);
    connect(&mut rig, &mut pad, 0x21);
    assert_eq!(rig.session.v3_session_id(), pad.live());
    assert!(pad.live().is_some() && rig.host.companion.is_none());
}

/// What the two sides say about the buttons travels as everything else does,
/// also a piece of the full size.
#[test]
fn the_buttons_talk_inside_the_sealed_session() {
    use eternal_wire::v2::talk::{Talk, TalkEnd, TalkPiece, TALK_PIECE_MAX};
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::with_features(50_000, FEATURE_DECK | FEATURE_WANTS_INPUT);
    connect(&mut rig, &mut pad, 0x21);
    let session_id = pad.live().expect("live");
    assert!(has_buttons(&pad));
    assert_eq!(rig.session.deck_session(), Some(session_id));

    let mut ipad = TalkEnd::default();
    ipad.say(b"which buttons", rig.at());
    let said = ControlMessage::Talk(ipad.next(rig.at()).unwrap());
    let body = &encode_control(0, 0, &said)[CONTROL_HEADER_SIZE..];
    let record = pad.client.seal(rig.now, PacketType::Talk as u8, body);
    rig.actions.clear();
    rig.receive(pad.addr, &record.unwrap());
    let heard = rig.actions.iter().find_map(|a| a.talk.clone());
    let (from, talk) = heard.expect("heard");
    assert_eq!((from, ControlMessage::Talk(talk)), (session_id, said));

    let answer = ControlMessage::Talk(Talk {
        got: 1,
        piece: Some(TalkPiece {
            number: 0,
            last: true,
            data: vec![7; TALK_PIECE_MAX],
        }),
    });
    let (to, clear) = rig.session.encode_for_client(&answer).unwrap();
    let at = rig.at();
    let sealed = rig.host.seal_datagram(at, &clear).expect("sealed");
    assert!(sealed.len() <= eternal_wire::v2::MAX_DGRAM_SIZE);
    assert!(!sealed.windows(16).any(|part| part == [7; 16]));
    to_pad(&mut rig, &mut pad, vec![(to, sealed)]);
    let body = &encode_control(0, 0, &answer)[CONTROL_HEADER_SIZE..];
    assert!(pad.saw(
        |o| matches!(o, ClientOutput::Deliver { inner_type, body: heard, .. }
        if *inner_type == PacketType::Talk as u8 && heard == body)
    ));
}

/// The device says how its own settings are, and the host hears it.
fn say_settings(rig: &mut Rig, pad: &mut Pad, flags: u8) -> Option<DeviceState> {
    let state = ControlMessage::DeviceState(DeviceState {
        version: DEVICE_SETTINGS_VERSION,
        flags,
        preferred_fps: 60,
        ..Default::default()
    });
    let body = &encode_control(0, 0, &state)[CONTROL_HEADER_SIZE..];
    let sealed = pad
        .client
        .seal(rig.now, PacketType::DeviceState as u8, body)
        .expect("live");
    rig.actions.clear();
    let sends = rig.receive(pad.addr, &sealed);
    to_pad(rig, pad, sends);
    let heard = rig.actions.iter().find_map(|a| a.device_state.clone());
    heard.map(|(_, state)| state)
}

/// The device's own settings, both ways.
#[test]
fn the_devices_settings_travel_inside_the_sealed_session() {
    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let mut pad = Pad::with_features(50_000, FEATURE_DEVICE_SETTINGS);
    connect(&mut rig, &mut pad, 0x21);
    assert!(says(&pad, HOSTCAP_DEVICE_SETTINGS));
    assert!(send_input(&mut rig, &mut pad, 1).is_none(), "touch is off");

    let flags = DEVICE_ALLOWS | DEVICE_SENDS_INPUT;
    let heard = say_settings(&mut rig, &mut pad, flags).expect("heard");
    assert_eq!((heard.flags, heard.preferred_fps), (flags, 60));
    assert!(send_input(&mut rig, &mut pad, 2).is_some(), "touch is on");

    let ask = ControlMessage::DeviceAsk(DeviceAsk {
        version: DEVICE_SETTINGS_VERSION,
        wishes: vec![DeviceWish {
            number: 1,
            revision: 0,
            kind: DEVICE_NAME,
            value: b"The desk by the window".to_vec(),
        }],
    });
    let (to, clear) = rig.session.encode_for_client(&ask).unwrap();
    let at = rig.at();
    let sealed = rig.host.seal_datagram(at, &clear).expect("sealed");
    assert!(!sealed.windows(8).any(|part| part == b"The desk"));
    to_pad(&mut rig, &mut pad, vec![(to, sealed)]);
    let body = &encode_control(0, 0, &ask)[CONTROL_HEADER_SIZE..];
    assert!(pad.saw(
        |o| matches!(o, ClientOutput::Deliver { inner_type, body: heard, .. }
        if *inner_type == PacketType::DeviceAsk as u8 && heard == body)
    ));
}

/// What such a device says of itself doesn't let it control the host.
#[test]
fn a_device_that_may_only_show_the_screen_cannot_turn_its_input_on() {
    let mut rig = Rig::new(&world(&[(0xB1, 3, None, true, 0)]));
    let mut pad = Pad::with_features(50_000, FEATURE_DEVICE_SETTINGS | FEATURE_WANTS_INPUT);
    connect(&mut rig, &mut pad, 0xB1);
    assert!(pad.live().is_some());
    assert!(!says(&pad, HOSTCAP_DEVICE_SETTINGS));
    assert_eq!(rig.session.device_settings_asker(), None);
    let flags = DEVICE_ALLOWS | DEVICE_SENDS_INPUT;
    assert!(say_settings(&mut rig, &mut pad, flags).is_none());
    assert!(send_input(&mut rig, &mut pad, 1).is_none());
}

/// Whether the host said that it can do `cap` for this device.
fn says(pad: &Pad, cap: u16) -> bool {
    pad.saw(|o| matches!(o, ClientOutput::Live { accept, .. } if accept.host_caps & cap != 0))
}

/// Whether the host said that it has buttons for this device.
fn has_buttons(pad: &Pad) -> bool {
    says(pad, HOSTCAP_DECK)
}

#[cfg(target_os = "linux")]
#[test]
fn desktop_access_help_requires_an_eligible_device_and_never_grants_buttons() {
    for (device, caps, eligible) in [
        (0x21, FEATURE_DECK, true),
        (0x21, 0, false),
        (0xB1, FEATURE_DECK, false),
    ] {
        let mut rig = Rig::new(&world(&[(device, 3, None, true, 0)]));
        rig.host.creds.deck_enabled = false;
        rig.host.creds.allowed_rights = RIGHT_SCREEN;
        let mut pad = Pad::with_features(50_000, caps);
        connect(&mut rig, &mut pad, device);
        assert!(pad.live().is_some());
        assert!(!has_buttons(&pad));
        assert_eq!(rig.session.deck_session(), None);
        assert_eq!(rig.session.can_set_up_deck(), eligible);
    }
}

#[test]
fn a_device_that_may_only_show_the_screen_has_no_buttons() {
    let mut rig = Rig::new(&world(&[(0xB1, 3, None, true, 0)]));
    let mut pad = Pad::with_features(50_000, FEATURE_DECK);
    connect(&mut rig, &mut pad, 0xB1);
    assert!(pad.live().is_some());
    assert!(!has_buttons(&pad));
    assert_eq!(rig.session.deck_session(), None);
}

/// It gets no picture, no mouse and no keyboard, whatever it asks for, and
/// the PC may be a graphics tablet for another device.
#[test]
fn a_device_with_nothing_but_buttons_has_a_sealed_session() {
    for tablet in [false, true] {
        TABLET.set(tablet);
        let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
        let features = FEATURE_DECK | FEATURE_ONLY_DECK | FEATURE_WANTS_INPUT;
        let mut pad = Pad::with_features(50_000, features);
        connect(&mut rig, &mut pad, 0x21);
        assert!(has_buttons(&pad), "{:?}", pad.declined());
        assert!(!says(&pad, HOSTCAP_TABLET));
        assert!(!tablet || says(&pad, HOSTCAP_CONTIGUOUS_FRAME_SEQ));
        assert!(rig.session.only_deck());
        assert_eq!(rig.session.deck_session(), pad.live());
        assert!(!rig.any_action(|a| a.force_idr));
        assert!(send_input(&mut rig, &mut pad, 7).is_none());
        for _ in 0..16 {
            advance(&mut rig, &mut pad, Duration::from_millis(500));
            ping(&mut rig, &mut pad);
        }
        assert!(rig.session.only_deck(), "it stays");
    }
    TABLET.set(false);
}

/// While a frame is being sent, a sealed packet is opened only when it comes
/// from the connected device's address. The device's own from another one
/// waits, and is handled after the frame.
#[tokio::test]
async fn only_the_devices_own_packets_are_opened_while_a_frame_is_being_sent() {
    use crate::transport::{tests::loop_state, *};
    use eternal_wire::v2::control::{Nack, FEATURE_SUPPORTS_NACK};
    let mut link = Connected::with_features(FEATURE_SUPPORTS_NACK).await;
    let mut state = loop_state();
    let nack = |frame_seq| {
        ControlMessage::Nack(Nack {
            stream_epoch: 1,
            frame_seq,
            frag_count: 1,
            missing: vec![0],
        })
    };
    for frame_seq in [9, 10] {
        let mut original = vec![0xAB; MEDIA_HEADER_SIZE + 1];
        MediaHeader {
            session_id: link.session_id,
            stream_epoch: 1,
            frame_seq,
            frag_index: 0,
            frag_count: 1,
            is_keyframe: false,
            is_retransmit: false,
            capture_ts_us: 1234,
            payload_len: 1,
        }
        .encode_into(&mut original);
        state.retransmit_ring.insert(1, frame_seq, vec![original]);
    }
    let elsewhere = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let body = encode_control(0, 0, &nack(9))[CONTROL_HEADER_SIZE..].to_vec();
    let moved = link
        .pad
        .client
        .seal(Duration::ZERO, PacketType::Nack as u8, &body)
        .unwrap();
    elsewhere.send_to(&moved, link.host).await.unwrap();
    link.send(PacketType::Nack, &nack(10)).await;

    let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
    let supervisor = StreamSupervisor {
        tx: supervisor_tx,
        generation: 1,
    };
    let mut waiting = WaitingControl::default();
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let links = std::mem::replace(&mut link.links, TransportLinks::new(socket, &link.shared));
    let shared = link.shared.clone();
    let repaired = async {
        let datagram = link.next().await;
        let (header, _) = MediaHeader::decode(&datagram).unwrap();
        assert!(header.is_retransmit && header.frame_seq == 10);
    };
    repair_while_pacing(
        &links,
        &mut state,
        &shared,
        &TestConfig,
        &supervisor,
        repaired,
        &mut waiting,
    )
    .await;

    assert!(waiting.client.is_empty() && waiting.others.is_empty());
    let Some(Ok(LinkEvent::Datagram(from, record))) = waiting.next() else {
        panic!("the one from another address waits");
    };
    assert_eq!(from.addr, elsewhere.local_addr().ok());
    assert_eq!(record, moved);
    let asked = on_datagram(&shared, from, &record, &TestConfig, Instant::now()).unwrap();
    assert_eq!(asked.retransmit.map(|nack| nack.frame_seq), Some(9));
}

/// More packets of others than may wait.
const MANY: usize = 20;

async fn many_others(other: &tokio::net::UdpSocket, host: SocketAddr) {
    for _ in 0..MANY {
        other.send_to(&[0xFF], host).await.unwrap();
    }
}

/// Every connected device's sealed packets pass those of others: of the one
/// that shows the screen, of one with nothing but buttons, and of the one
/// beside the screen.
#[tokio::test]
async fn a_connected_devices_sealed_packets_go_before_others() {
    use crate::transport::tests::{arrived, next_datagram};
    use crate::transport::WaitingControl;
    use eternal_wire::v2::control::Ping;
    let only_deck = FEATURE_DECK | FEATURE_ONLY_DECK;
    for (dev, role, features) in [
        (0x21, ROLE_SCREEN, FEATURE_WANTS_INPUT),
        (0x21, ROLE_SCREEN, only_deck),
        (0xC1, ROLE_COMPANION, only_deck),
    ] {
        let mut link = Connected::with_hello(dev, |hello| {
            hello.role = role;
            hello.feature_caps = features;
        })
        .await;
        let _cables = link.links.without_cables();
        let session = link.shared.session.lock().session_id();
        assert_eq!(
            session,
            (role == ROLE_SCREEN).then_some(link.session_id),
            "the one beside the screen has its session elsewhere"
        );
        let other = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        many_others(&other, link.host).await;
        let hello = v2_hello();
        other.send_to(&hello, link.host).await.unwrap();
        link.send(PacketType::Ping, &ControlMessage::Ping(Ping { t1_us: 42 }))
            .await;
        arrived(&link.links, MANY + 2).await;

        let mut waiting = WaitingControl::default();
        let (from, ping) = next_datagram(&mut link.links, &mut waiting, &link.shared).await;
        assert_eq!(from.addr, Some(link.pad.addr));
        let answered = on_datagram(&link.shared, from, &ping, &TestConfig, Instant::now());
        assert_eq!(answered.unwrap().replies.len(), 1, "a pong");
        let (_, next) = next_datagram(&mut link.links, &mut waiting, &link.shared).await;
        assert_eq!(next, hello);

        // Its session from elsewhere is only a hello.
        let peer = PeerId::udp(link.pad.addr);
        assert!(crate::transport::is_from_client(&link.shared, peer, &ping));
        let moved = PeerId::udp(other.local_addr().unwrap());
        assert!(!crate::transport::is_from_client(
            &link.shared,
            moved,
            &ping
        ));
    }
}

/// What a device says before it has a session passes the packets of others:
/// its question who the PC is, the handshake, and both ways to pair.
#[tokio::test]
async fn a_devices_first_packets_go_before_others() {
    use crate::transport::tests::{arrived, next_datagram};
    use crate::transport::WaitingControl;
    use eternal_wire::v2::control::Identify;
    let mut said: Vec<(&str, Vec<u8>)> = Vec::new();

    let mut rig = Rig::new(&world(&[(0x21, 2, None, true, 0)]));
    let identify = ControlMessage::Identify(Identify {
        version: 1,
        nonce: [1; 16],
        dev_id: Some(id(0x21)),
    });
    said.push(("the question who is there", encode_control(0, 1, &identify)));

    let mut pad = Pad::new(50_000);
    let clock = Pad::clock(&rig);
    let known = ClientKey {
        dev_id: id(0x21),
        k_dev: key(0x21),
    };
    let sends = |outputs: Vec<ClientOutput>| {
        let mut sends = outputs.into_iter().filter_map(|output| match output {
            ClientOutput::Send(datagram) => Some(datagram),
            _ => None,
        });
        sends.next().expect("a packet to the PC")
    };
    let msg1 = sends(pad.client.connect(rig.now, known, clock));
    let msg2 = rig.receive(pad.addr, &msg1).remove(0).1;
    let confirm = sends(pad.client.handle_datagram(rig.now, &msg2, clock));
    said.extend([
        ("the handshake", msg1),
        ("the handshake's confirmation", confirm),
    ]);

    let at = rig.at();
    let qr = rig.host.open_pairing(at, host_addr(), "PC").unwrap();
    let mut rng = SeededRandom::new(5);
    let hello = asking("iPad");
    let mut ipad = PairingClient::start(&qr, &id(7), "0.4.0", &hello, 50_000, &mut rng).unwrap();
    let msg2 = rig.receive(pad.addr, ipad.msg1()).remove(0).1;
    ipad.read_msg2(&msg2).unwrap();
    said.push(("pairing", ipad.msg1().to_vec()));
    said.push(("pairing's confirmation", ipad.confirm(None).unwrap()));

    let pairing = parking_lot::Mutex::new(Pairing::new(true, [0x22; 16]).unwrap());
    pairing.lock().turn_private();
    let config = WithPairing(&pairing);
    let mut code = CodeClient::new(pairing.lock().code(), "0.4.0", &mut rng);
    let mut ask = code.ask();
    let invitation = loop {
        said.push(("the typed code", ask.clone()));
        let at = rig.at();
        let from = PeerId::udp(pad.addr);
        let answers = rig
            .host
            .handle_datagram(&mut rig.session, from, &ask, &config, at)
            .unwrap()
            .replies;
        match code.handle(&answers[0].1, |_| id(8), &mut rng).unwrap() {
            CodeEvent::Send(next) => ask = next,
            CodeEvent::Agreed(invitation) => break invitation,
            CodeEvent::Refused(why) => panic!("{why:?}"),
        }
    };
    let ipad =
        PairingClient::start_from(&invitation, &id(8), "0.4.0", &hello, 50_000, &mut rng).unwrap();
    said.push(("pairing with the code", ipad.msg1().to_vec()));

    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let host = socket.local_addr().unwrap();
    let shared = crate::control::SharedControl::new(host.port(), 10_000_000);
    let mut links = TransportLinks::new(socket, &shared);
    let _cables = links.without_cables();
    let other = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let device = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for (what, datagram) in said {
        many_others(&other, host).await;
        device.send_to(&datagram, host).await.unwrap();
        arrived(&links, MANY + 1).await;
        let mut waiting = WaitingControl::default();
        let (from, first) = next_datagram(&mut links, &mut waiting, &shared).await;
        assert_eq!(from.addr, device.local_addr().ok(), "{what}");
        assert_eq!(first, datagram, "{what}");
    }
}

/// The scripts override APPDATA. On Windows that alone doesn't move the
/// database out of LOCALAPPDATA. Run in a child so other tests in this process
/// keep their own environment.
#[cfg(all(feature = "test-hooks", any(windows, target_os = "macos")))]
#[test]
fn a_temporary_keyring_never_opens_the_installed_database() {
    use std::{env, fs, process};

    const CHILD: &str = "EM_TEST_PAIRING_SANDBOX";
    if let Some(root) = env::var_os(CHILD) {
        let root = std::path::PathBuf::from(root);
        let settings = crate::settings::app_data_dir().unwrap();
        assert!(settings.starts_with(&root));
        let list = settings.join(crate::ipads::RECORD);
        #[cfg(feature = "browser-viewer")]
        let browsers = settings.join("browser-pairings");
        fs::create_dir_all(&settings).unwrap();
        fs::write(&list, b"saved devices").unwrap();
        let local = if cfg!(windows) {
            root.join("local").join(settings.file_name().unwrap())
        } else {
            settings
        };
        let db = local.join("credentials");
        fs::create_dir_all(&db).unwrap();
        let existing = [
            ("host-id", vec![7u8; 16]),
            ("older-apps", b"turned away".to_vec()),
            ("credentials-1.db", b"installed database".to_vec()),
        ];
        for (name, bytes) in &existing {
            fs::write(db.join(name), bytes).unwrap();
        }
        let shared = crate::control::SharedControl::new(0, 10_000_000);
        shared.pairing.lock().ipads = crate::ipads::Ipads::open(list.clone(), true, 1, 2);
        enable(&shared);
        assert!(paired(&shared).unwrap().unwrap().is_empty());
        #[cfg(feature = "browser-viewer")]
        {
            fs::write(&browsers, b"saved browsers").unwrap();
            let door = shared.pairing.lock().browser_door();
            door.open_book();
            assert!(door.saved().is_empty());
            assert!(door.remove(None));
            assert_eq!(fs::read(browsers).unwrap(), b"saved browsers");
        }
        start_over(&shared).unwrap();
        assert!(paired(&shared).unwrap().unwrap().is_empty());
        for saver in shared.pairing.lock().ipads.savers() {
            assert!(saver.flush(Duration::from_secs(5)));
        }
        assert_eq!(fs::read(list).unwrap(), b"saved devices");
        for (name, bytes) in &existing {
            assert_eq!(&fs::read(db.join(name)).unwrap(), bytes);
        }
        assert_eq!(fs::read_dir(&db).unwrap().count(), existing.len());
        assert!(store_dir().is_none());
        return;
    }

    let root = env::temp_dir().join(format!("em-pairings-{}", process::id()));
    fs::create_dir(&root).unwrap();
    let result = process::Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "transport::v3::tests::a_temporary_keyring_never_opens_the_installed_database",
        ])
        .env(CHILD, &root)
        .env("ETERNAL_KEYRING_IN_MEMORY", "1")
        .env("APPDATA", root.join("roaming"))
        .env("LOCALAPPDATA", root.join("local"))
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && output.contains("1 passed"),
        "{output}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
