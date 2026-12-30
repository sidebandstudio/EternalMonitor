//! The PC as the app has it, with its settings, its pairings and a store on
//! disk: what pairs a device, for how long, and what ends it.

use super::*;
use crate::ipads::{now_s, Ipads};
use crate::pairing::{NewPairing, CODE_BUDGET, CODE_SHOWN};
use eternal_wire::v2::control::{Hello2, FEATURE_STANDBY_STATUS};
use eternal_wire::v3::wire::PAIR_REFUSED_SLOT_TAKEN;

pub(super) const TOKEN: Id16 = [0x22; 16];
const NONE: Id16 = [0; 16];
const ADDRESS: &str = "10.0.0.1:9876";

pub(super) struct Pc {
    pub(super) shared: crate::control::SharedControl,
    pairing: Arc<parking_lot::Mutex<Pairing>>,
    dir: std::path::PathBuf,
    now: Instant,
    locked: bool,
}

struct Config<'a>(&'a Pc);

impl ConfigSource for Config<'_> {
    fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
        Some(&self.0.pairing)
    }
    fn stream_config(&self) -> StreamConfig {
        TestConfig.stream_config()
    }
    fn host_name(&self) -> String {
        TestConfig.host_name()
    }
    fn tablet_mode(&self) -> bool {
        self.real().tablet_mode()
    }
    fn host_caps(&self) -> u16 {
        self.real().host_caps()
    }
    fn locked(&self) -> bool {
        self.0.locked
    }
    fn identity_endpoints(&self) -> Option<(u16, Vec<[u8; 4]>)> {
        Some((9876, vec![[10, 0, 0, 1]]))
    }
}

impl Config<'_> {
    /// What the stream answers with.
    fn real(&self) -> crate::transport::SharedConfigSource<'_> {
        crate::transport::SharedConfigSource {
            shared: &self.0.shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([10, 0, 0, 1], 9876)),
        }
    }
}

impl Pc {
    pub(super) fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("em-pc-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = crate::control::SharedControl::new(0, 10_000_000);
        shared.pairing.lock().configure(true, TOKEN);
        shared.pairing.lock().ipads = Ipads::kept_from_the_start();
        enable_in(&shared, &dir, MemKeyring::flushing());
        // A Mac never takes older iPads.
        shared.session.lock().set_connections(Connections::Both);
        Self {
            pairing: shared.pairing.clone(),
            shared,
            dir,
            now: Instant::now(),
            locked: false,
        }
    }

    fn say(&self, from: PeerId, datagram: &[u8]) -> Vec<Vec<u8>> {
        let (shared, config) = (&self.shared, &Config(self));
        let mut actions =
            on_datagram(shared, from, datagram, config, self.now).unwrap_or_else(|| {
                let (header, message) = parse_control(datagram).unwrap();
                let len = datagram.len();
                handle_v2(shared, from, &header, message, len, config, self.now)
            });
        self.settle(&mut actions);
        actions.replies.into_iter().map(|(_, d)| d).collect()
    }

    /// Waits for the store.
    fn settle(&self, actions: &mut Actions) {
        let busy = || self.shared.v3.lock().as_ref().unwrap().jobs_in_flight() > 0;
        let deadline = Instant::now() + Duration::from_secs(20);
        while busy() {
            assert!(Instant::now() < deadline, "the store never answered");
            std::thread::sleep(Duration::from_millis(1));
            if let Some(more) = on_jobs_done(&self.shared, &Config(self), self.now) {
                actions.merge(more);
            }
        }
    }

    fn tick(&self) -> Vec<Vec<u8>> {
        let mut actions = tick(&self.shared, &Config(self), true, self.now);
        self.settle(&mut actions);
        actions.replies.into_iter().map(|(_, d)| d).collect()
    }

    fn list(&self) -> Vec<Paired> {
        paired(&self.shared).unwrap().unwrap()
    }

    fn remove(&self, slot: Option<Id16>) {
        remove(&self.shared, slot.as_ref()).unwrap();
        self.tick();
    }

    /// What an iPad hears for its HELLO2.
    fn hello(&self, from: PeerId, device_id: u64, token: Id16, code: u32) -> Vec<ControlMessage> {
        self.hello_of(from, 3, device_id, token, code)
    }

    fn hello_of(
        &self,
        from: PeerId,
        proto_max: u8,
        device_id: u64,
        token: Id16,
        code: u32,
    ) -> Vec<ControlMessage> {
        self.hello_with(from, proto_max, device_id, token, code, 0)
    }

    pub(super) fn hello_with(
        &self,
        from: PeerId,
        proto_max: u8,
        device_id: u64,
        token: Id16,
        code: u32,
        features: u16,
    ) -> Vec<ControlMessage> {
        let ControlMessage::Hello2(base) = parsed(&hello(proto_max, token)) else {
            unreachable!()
        };
        let mut nonce = [0; 4];
        getrandom::fill(&mut nonce).unwrap();
        let hello = Hello2 {
            device_id,
            pairing_code: code,
            client_nonce: u32::from_ne_bytes(nonce) | 1,
            feature_caps: FEATURE_STANDBY_STATUS | features,
            ..base
        };
        self.say(from, &encode_control(0, 1, &ControlMessage::Hello2(hello)))
            .iter()
            .map(|datagram| parsed(datagram))
            .collect()
    }

    /// Pairs as an iPad does with an offer or a QR code.
    fn pair(&self, from: PeerId, invitation: &Invitation, slot: u8) -> Option<ClientKey> {
        let (key, end) = self.pair_to_the_end(from, invitation, slot)?;
        matches!(end, PairResult::Done(_)).then_some(key)
    }

    /// The key it gets, and what the PC says at the end.
    fn pair_to_the_end(
        &self,
        from: PeerId,
        invitation: &Invitation,
        slot: u8,
    ) -> Option<(ClientKey, PairResult)> {
        let mut ipad = PairingClient::start_from(
            invitation,
            &id(slot),
            "0.4.0",
            &asking("New iPad"),
            50_000,
            &mut SeededRandom::new(u64::from(slot)),
        )
        .unwrap();
        let mut answers = self.say(from, ipad.msg1());
        if let Some(again) = answers.first().and_then(|a| ipad.handle_cookie(a)) {
            answers = self.say(from, &again);
        }
        let accept = ipad.read_msg2(answers.first()?).ok()?;
        let key = ClientKey {
            dev_id: accept.dev_id,
            k_dev: *accept.k_new,
        };
        let confirm = ipad.confirm(None).unwrap();
        let answers = self.say(from, &confirm);
        let end = answers.iter().find_map(|d| ipad.handle_record(d))?;
        Some((key, end))
    }

    /// The iPad `device_id`, which has the token from before v3, moves over.
    pub(super) fn move_over(&self, from: PeerId, device_id: u64, slot: u8) -> ClientKey {
        let offer = offer(&self.hello(from, device_id, TOKEN, 0)).expect("an offer");
        self.pair(from, &Invitation::from_offer(&offer, &TOKEN), slot)
            .expect("paired")
    }

    fn connect(&self, last: u8, port: u16, device_id: u64, key: &ClientKey) -> Option<Pad> {
        self.connect_with(last, port, device_id, key, FEATURE_WANTS_INPUT)
    }

    fn connect_with(
        &self,
        last: u8,
        port: u16,
        device_id: u64,
        key: &ClientKey,
        feature_caps: u16,
    ) -> Option<Pad> {
        let pad = self.ask_with(last, port, device_id, key, feature_caps);
        pad.live().map(|_| pad)
    }

    /// The same, whether it gets in or not.
    pub(super) fn ask_with(
        &self,
        last: u8,
        port: u16,
        device_id: u64,
        key: &ClientKey,
        feature_caps: u16,
    ) -> Pad {
        let mut pad = Pad::with_hello(port, |hello| hello.device_id = device_id);
        let own = host_id(&self.dir, &mut SeededRandom::new(1)).unwrap();
        pad.client = Client::new(
            ClientConfig::new(own),
            HelloPayload {
                listen_port: port,
                feature_caps,
                device_id,
                device_name: "New iPad".into(),
                ..Default::default()
            },
            Box::new(SeededRandom::new(u64::from(port))),
        );
        pad.addr = SocketAddr::from(([10, 0, 0, last], port));
        let clock = wall_us();
        let first = pad.client.connect(Duration::ZERO, key.clone(), clock);
        let mut out: VecDeque<_> = first.into();
        while let Some(output) = out.pop_front() {
            if let ClientOutput::Send(datagram) = output {
                for reply in self.say(PeerId::udp(pad.addr), &datagram) {
                    out.extend(pad.client.handle_datagram(Duration::ZERO, &reply, clock));
                }
            } else {
                pad.seen.push(output);
            }
        }
        for reply in self.tick() {
            pad.client.handle_datagram(Duration::ZERO, &reply, clock);
        }
        pad
    }

    /// Types `code` on an iPad that seals it: its key, or why there is none.
    fn type_code(&self, from: PeerId, code: u32, slot: u8) -> Result<ClientKey, Refusal> {
        let (key, end) = self.type_code_to_the_end(from, code, slot)?;
        assert!(matches!(end, PairResult::Done(_)), "{end:?}");
        Ok(key)
    }

    fn type_code_to_the_end(
        &self,
        from: PeerId,
        code: u32,
        slot: u8,
    ) -> Result<(ClientKey, PairResult), Refusal> {
        let mut rng = SeededRandom::new(u64::from(slot) + 100);
        let mut ipad = CodeClient::new(code, "0.4.0", &mut rng);
        let mut ask = ipad.ask();
        let invitation = loop {
            let answer = self.say(from, &ask).pop().expect("an answer");
            match ipad.handle(&answer, |_| id(slot), &mut rng) {
                Some(CodeEvent::Send(next)) => ask = next,
                Some(CodeEvent::Agreed(invitation)) => break invitation,
                Some(CodeEvent::Refused(why)) => return Err(why),
                None => panic!("an answer it can't use"),
            }
        };
        let hello = asking("New iPad");
        let mut ipad =
            PairingClient::start_from(&invitation, &id(slot), "0.4.0", &hello, 50_000, &mut rng)
                .unwrap();
        let answer = self.say(from, ipad.msg1()).pop().expect("an answer");
        if let Ok(Answer::Refused { why, .. }) = Answer::parse(&answer) {
            return Err(why);
        }
        let accept = ipad.read_msg2(&answer).unwrap();
        let key = ClientKey {
            dev_id: accept.dev_id,
            k_dev: *accept.k_new,
        };
        let confirm = ipad.confirm(None).unwrap();
        let end = ipad.handle_record(&self.say(from, &confirm).pop().unwrap());
        Ok((key, end.expect("the end")))
    }

    fn qr(&self) -> QrPayload {
        let token = self.pairing.lock().qr_key(self.now).unwrap();
        QrPayload::parse(&qr_link(&self.shared, ADDRESS, Some(token)).unwrap()).unwrap()
    }

    fn news(&self) -> Vec<NewPairing> {
        self.pairing.lock().news().to_vec()
    }
}

impl Drop for Pc {
    fn drop(&mut self) {
        *self.shared.v3.lock() = None;
        for saver in self.pairing.lock().ipads.savers() {
            saver.flush(Duration::from_secs(5));
        }
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
        let _ = std::fs::remove_dir(&self.dir);
    }
}

fn cable() -> PeerId {
    PeerId::usb(3)
}

pub(super) fn wifi(last: u8) -> PeerId {
    PeerId::udp(SocketAddr::from(([10, 0, 0, last], 50_000)))
}

fn offer(messages: &[ControlMessage]) -> Option<Offer> {
    messages.iter().find_map(|message| match message {
        ControlMessage::Offer(offer) => Some(offer.clone()),
        _ => None,
    })
}

fn status(messages: &[ControlMessage]) -> Option<HelloStatus> {
    messages.iter().find_map(|message| match message {
        ControlMessage::HelloAck(ack) => Some(ack.status),
        _ => None,
    })
}

/// The token from before v3 ends with Remove, for the iPad that was removed
/// and under any other id, also while another iPad has yet to move.
#[test]
fn a_removed_ipad_needs_the_code_whatever_it_calls_itself() {
    for (device, others) in [(77, false), (78, false), (77, true), (78, true)] {
        let pc = Pc::new(&format!("removed-{device}-{others}"));
        pc.pairing.lock().ipads.seen(77, false, now_s());
        if others {
            pc.pairing.lock().ipads.seen(999, false, now_s());
        }
        let key = pc.move_over(wifi(5), 77, 2);
        assert!(pc.connect(5, 50_000, 77, &key).is_some());
        pc.remove(Some(id(2)));
        assert_eq!(pc.list(), []);
        assert!(pc.connect(5, 50_001, 77, &key).is_none(), "its key is gone");
        assert!(
            pc.pairing.lock().take_unsaved(),
            "the settings get the new token"
        );

        let back = pc.hello(wifi(5), device, TOKEN, 0);
        assert_eq!(offer(&back), None);
        let older = pc.hello_of(wifi(5), 2, device, TOKEN, 0);
        assert_ne!(status(&older), Some(HelloStatus::Ok));
        assert!(!pc.shared.session.lock().is_active());
    }
}

/// With the code turned off iPads connect as they always did, but none gets
/// a key over Wi-Fi: that would outlast the switch.
#[test]
fn no_key_over_wifi_while_pairing_is_off() {
    let pc = Pc::new("off");
    pc.pairing.lock().required = false;
    let answer = pc.hello(wifi(6), 666, NONE, 0);
    assert_eq!(
        (offer(&answer), status(&answer)),
        (None, Some(HelloStatus::Ok))
    );
}

/// Whichever of the two keys in a QR code is used first ends the other, and
/// itself.
#[test]
fn a_qr_code_pairs_one_device() {
    let pc = Pc::new("qr-new");
    let qr = pc.qr();
    let old_key = qr.v2_token.expect("for older apps");
    assert!(pc.pair(wifi(5), &Invitation::from(&qr), 2).is_some());
    let answer = pc.hello_of(wifi(6), 2, 666, old_key, 0);
    assert_eq!(status(&answer), Some(HelloStatus::Unauthorized));

    let pc = Pc::new("qr-old");
    let qr = pc.qr();
    let old_key = qr.v2_token.unwrap();
    let answer = pc.hello_of(wifi(5), 2, 77, old_key, 0);
    assert_eq!(status(&answer), Some(HelloStatus::Ok));
    assert_eq!(pc.pair(wifi(6), &Invitation::from(&qr), 6), None);
    pc.shared.disconnect_ipad();
    let answer = pc.hello_of(wifi(6), 2, 666, old_key, 0);
    assert_ne!(status(&answer), Some(HelloStatus::Ok));
    assert_ne!(pc.qr().nonce_r, qr.nonce_r, "another one shows");
}

/// Remove, Forget and an older app's Remove leave nothing open: no offer, no
/// QR code, no typed code and no pairing that has begun.
#[test]
fn removing_ends_every_open_invitation() {
    for one in [true, false] {
        let pc = Pc::new(&format!("invitations-{one}"));
        pc.move_over(wifi(4), 76, 1);
        let offered = offer(&pc.hello(wifi(5), 77, TOKEN, 0)).unwrap();
        let qr = pc.qr();
        let code = pc.pairing.lock().code();
        pc.remove(one.then_some(id(1)));
        assert_eq!(
            pc.pair(wifi(5), &Invitation::from_offer(&offered, &TOKEN), 2),
            None
        );
        assert_eq!(pc.pair(wifi(6), &Invitation::from(&qr), 3), None);
        assert_ne!(pc.pairing.lock().code(), code);
        assert_ne!(pc.qr().nonce_r, qr.nonce_r);
        assert_eq!(pc.list(), []);
    }
}

#[test]
fn a_pairing_that_had_begun_ends_with_forget() {
    let pc = Pc::new("begun");
    let offered = offer(&pc.hello(wifi(5), 77, TOKEN, 0)).unwrap();
    let mut ipad = PairingClient::start_from(
        &Invitation::from_offer(&offered, &TOKEN),
        &id(2),
        "0.4.0",
        &asking("New iPad"),
        50_000,
        &mut SeededRandom::new(1),
    )
    .unwrap();
    let msg2 = pc.say(wifi(5), ipad.msg1());
    ipad.read_msg2(&msg2[0]).unwrap();
    pc.remove(None);
    let answers = pc.say(wifi(5), &ipad.confirm(None).unwrap());
    let done = answers.iter().find_map(|d| ipad.handle_record(d));
    assert!(!matches!(done, Some(PairResult::Done(_))), "{done:?}");
    assert_eq!(pc.list(), []);
}

/// Its key may be on the way to the disk just then.
#[test]
fn a_pairing_that_is_being_saved_ends_with_forget() {
    let pc = Pc::new("saving");
    let offered = offer(&pc.hello(wifi(5), 77, TOKEN, 0)).unwrap();
    let mut ipad = PairingClient::start_from(
        &Invitation::from_offer(&offered, &TOKEN),
        &id(2),
        "0.4.0",
        &asking("New iPad"),
        50_000,
        &mut SeededRandom::new(1),
    )
    .unwrap();
    let msg2 = pc.say(wifi(5), ipad.msg1());
    let accept = ipad.read_msg2(&msg2[0]).unwrap();
    let key = ClientKey {
        dev_id: accept.dev_id,
        k_dev: *accept.k_new,
    };
    let confirm = ipad.confirm(None).unwrap();
    on_datagram(&pc.shared, wifi(5), &confirm, &Config(&pc), pc.now).unwrap();
    pc.remove(None);
    assert_eq!(pc.list(), []);
    assert!(pc.connect(5, 50_000, 77, &key).is_none());
}

/// An iPad that streams over Wi-Fi is plugged in. Sealed or not, the PC does
/// the same: a drag it holds ends with Wi-Fi, the picture goes on over the
/// cable with a whole frame, and at no time is there no iPad, so the second
/// screen stays and no window moves.
#[test]
fn the_cable_takes_over_from_wifi_as_without_seals() {
    let bye = |session_id| {
        let bye = ControlMessage::Bye(ByeReason::Superseded);
        encode_control(session_id, 9, &bye)
    };
    let hear = |pc: &Pc, from, datagram: &[u8]| {
        on_datagram(&pc.shared, from, datagram, &Config(pc), pc.now).unwrap_or_else(|| {
            let (header, message) = parse_control(datagram).unwrap();
            let len = datagram.len();
            handle_v2(&pc.shared, from, &header, message, len, &Config(pc), pc.now)
        })
    };
    let told = |actions: &Actions| {
        let ended = actions.ended.as_ref().map(|end| end.reason);
        (
            actions.release_input,
            actions.client_lost,
            actions.new_target,
            actions.force_idr,
            ended,
        )
    };
    let id = |pc: &Pc| pc.shared.session.lock().session_id().unwrap();

    let pc = Pc::new("takeover");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut sealed = Vec::new();
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    let first = id(&pc);
    let kind = PacketType::Bye as u8;
    let body = &bye(first)[CONTROL_HEADER_SIZE..];
    let record = pad.client.seal(Duration::ZERO, kind, body).unwrap();
    sealed.push(told(&hear(&pc, PeerId::udp(pad.addr), &record)));
    let clock = wall_us();
    let mut out: VecDeque<_> = pad.client.connect(Duration::ZERO, key, clock).into();
    while let Some(output) = out.pop_front() {
        let ClientOutput::Send(datagram) = output else {
            continue;
        };
        let mut actions = hear(&pc, cable(), &datagram);
        pc.settle(&mut actions);
        for (_, reply) in &actions.replies {
            out.extend(pad.client.handle_datagram(Duration::ZERO, reply, clock));
        }
        if actions.new_target.is_some() {
            sealed.push(told(&actions));
        }
        assert!(!actions.client_lost);
    }
    assert_ne!(id(&pc), first);

    let pc = Pc::new("takeover-unsealed");
    let hello = |nonce| {
        let ControlMessage::Hello2(base) = parsed(&hello(2, TOKEN)) else {
            unreachable!()
        };
        encode_control(
            0,
            1,
            &ControlMessage::Hello2(Hello2 {
                device_id: 77,
                client_nonce: nonce,
                ..base
            }),
        )
    };
    hear(&pc, wifi(5), &hello(1));
    let open = [(wifi(5), bye(id(&pc))), (cable(), hello(2))];
    let open = open.map(|(from, datagram)| told(&hear(&pc, from, &datagram)));
    assert_eq!(sealed, open);
    let over = Some(EndReason::Superseded);
    assert_eq!(sealed[0], (true, false, None, false, None));
    assert_eq!(sealed[1], (false, false, Some(cable()), true, over));
}

/// Removed while its session runs: nothing it sends counts any more, and its
/// key is in no file.
#[test]
fn a_removed_ipad_leaves_at_once() {
    let pc = Pc::new("leaves");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    let body = encode_control(0, 0, &ControlMessage::InputEvent(input(7)));
    let mut touch = || {
        let kind = PacketType::InputEvent as u8;
        let body = &body[CONTROL_HEADER_SIZE..];
        let record = pad.client.seal(Duration::ZERO, kind, body).unwrap();
        let from = PeerId::udp(pad.addr);
        on_datagram(&pc.shared, from, &record, &Config(&pc), pc.now)
            .is_some_and(|actions| actions.input.is_some())
    };
    assert!(touch());
    pc.remove(Some(id(2)));
    assert!(!touch());
    assert!(!pc.shared.session.lock().is_active());
    assert!(pc.connect(5, 50_001, 77, &key).is_none());
    let files = std::fs::read_dir(&pc.dir).unwrap().flatten();
    let kept = files.filter_map(|file| std::fs::read(file.path()).ok());
    for file in kept {
        assert!(!file.windows(32).any(|bytes| bytes == key.k_dev));
    }
}

/// Turned away and let in again with the switch, or closed by itself: the
/// token from before no longer counts.
#[test]
fn closing_to_older_ipads_ends_their_token() {
    let pc = Pc::new("closing");
    let offered = offer(&pc.hello(wifi(5), 77, TOKEN, 0)).unwrap();
    pc.pairing.lock().required = false;
    take_older(&pc.shared, false);
    assert!(pc.pairing.lock().take_unsaved());
    assert!(pc.pairing.lock().required);
    let invitation = Invitation::from_offer(&offered, &TOKEN);
    assert_eq!(pc.pair(wifi(5), &invitation, 2), None);
    take_older(&pc.shared, true);
    let answer = pc.hello_of(wifi(6), 2, 666, TOKEN, 0);
    assert_eq!(status(&answer), Some(HelloStatus::Unauthorized));

    let mut pc = Pc::new("closes");
    pc.pairing.lock().ipads.take_older(true, 1);
    pc.move_over(wifi(5), 77, 2);
    pc.pairing.lock().required = false;
    pc.now += EXPIRE_CHECK * 2;
    pc.tick();
    assert_eq!(pc.shared.session.lock().connections(), Connections::V3);
    assert!(
        pc.pairing.lock().required,
        "every device needs a code or key"
    );
    assert!(pc.pairing.lock().take_unsaved());
    take_older(&pc.shared, true);
    let answer = pc.hello_of(wifi(6), 2, 666, TOKEN, 0);
    assert_eq!(status(&answer), Some(HelloStatus::Unauthorized));
}

/// The PC stops taking older iPads as soon as the last one has moved.
#[test]
fn the_last_ipad_that_moves_closes_to_older_ones() {
    let pc = Pc::new("last");
    for ipad in [77, 78] {
        pc.pairing.lock().ipads.seen(ipad, false, now_s());
    }
    pc.tick();
    let connections = || pc.shared.session.lock().connections();
    let first = pc.move_over(wifi(5), 77, 2);
    assert!(pc.connect(5, 50_000, 77, &first).is_some());
    assert_eq!(connections(), Connections::Both);
    pc.shared.disconnect_ipad();
    pc.tick();
    let last = pc.move_over(wifi(6), 78, 3);
    assert!(pc.connect(6, 50_000, 78, &last).is_some());
    assert_eq!(connections(), Connections::V3);
}

/// Each iPad moves once: the token gives nobody another key under its id.
#[test]
fn an_ipad_moves_once() {
    let pc = Pc::new("once");
    pc.pairing.lock().ipads.seen(999, false, now_s());
    assert!(offer(&pc.hello(wifi(6), 999, TOKEN, 0)).is_some());
    let key = pc.move_over(wifi(5), 77, 2);
    assert_eq!(
        offer(&pc.hello(wifi(5), 77, TOKEN, 0)),
        None,
        "also before it connects"
    );
    assert!(pc.connect(5, 50_000, 77, &key).is_some());
    assert_eq!(offer(&pc.hello(wifi(6), 77, TOKEN, 0)), None);
    pc.move_over(wifi(6), 999, 3);
    assert_eq!(offer(&pc.hello(wifi(6), 999, TOKEN, 0)), None);
    // One that says no number can't be told from others.
    assert_eq!(offer(&pc.hello(wifi(7), 0, TOKEN, 0)), None);
}

/// An iPad without a pairing hears that the PC has v3 as it is turned down.
#[test]
fn a_pc_that_wants_its_code_says_that_it_has_v3() {
    let pc = Pc::new("says-v3");
    let answers = pc.hello_of(wifi(5), 2, 666, NONE, 0);
    let Some(ControlMessage::HelloAck(ack)) = answers.first() else {
        panic!("{answers:?}");
    };
    assert_eq!(ack.status, HelloStatus::Unauthorized);
    assert_ne!(ack.host_caps & HOSTCAP_V3, 0);
}

/// An offer is for the iPad that asked, wherever its next message comes from:
/// that one has moved, and only that one. Others move beside it.
#[test]
fn an_offer_is_for_one_ipad_wherever_it_answers_from() {
    for (n, answers_from) in [wifi(9), cable()].into_iter().enumerate() {
        let pc = Pc::new(&format!("one-ipad-{n}"));
        let ask = |from, id| offer(&pc.hello(from, id, TOKEN, 0)).expect("an offer");
        let (first, second) = (ask(wifi(5), 77), ask(wifi(6), 78));
        assert_eq!(ask(wifi(5), 77).secret, first.secret, "asked again");
        assert_ne!(second.secret, first.secret);
        // One that says the same number elsewhere has its own.
        assert_ne!(ask(wifi(7), 77).secret, first.secret);
        // So has another iPad behind the same address.
        assert_ne!(ask(wifi(5), 79).secret, first.secret);
        let pairs = |from, offer, slot| {
            let invitation = Invitation::from_offer(offer, &TOKEN);
            pc.pair(from, &invitation, slot).is_some()
        };
        assert!(pairs(answers_from, &first, 2));
        let moved = |id| pc.pairing.lock().ipads.has_moved(id);
        assert!(moved(77) && !moved(78), "{answers_from}");
        assert_eq!(offer(&pc.hello(wifi(5), 77, TOKEN, 0)), None);
        assert!(pairs(wifi(6), &second, 3));
        assert!(moved(78));
    }
}

/// Offers given side by side let no iPad move twice, and no more iPads than
/// may move with the token.
#[test]
fn offers_side_by_side_move_each_ipad_once() {
    let pairs = |pc: &Pc, from, offer: &Offer, slot| {
        let invitation = Invitation::from_offer(offer, &TOKEN);
        pc.pair(from, &invitation, slot).is_some()
    };
    let ask = |pc: &Pc, from, id| offer(&pc.hello(from, id, TOKEN, 0)).expect("an offer");
    let pc = Pc::new("side-by-side");
    let offers: Vec<_> = (1..=4).map(|n| (n, ask(&pc, wifi(n), 77))).collect();
    let moved = offers
        .iter()
        .filter(|(n, offer)| pairs(&pc, wifi(*n), offer, *n));
    assert_eq!(moved.count(), 1);

    let mut pc = Pc::new("side-by-side-last");
    for n in 1..crate::ipads::FREE_MOVES as u8 {
        assert!(pairs(&pc, wifi(n), &ask(&pc, wifi(n), n.into()), n));
    }
    pc.now += Duration::from_secs(3);
    let offers: Vec<_> = (11..=14)
        .map(|n| (n, ask(&pc, wifi(n), n.into())))
        .collect();
    let moved = offers
        .iter()
        .filter(|(n, offer)| pairs(&pc, wifi(*n), offer, *n));
    assert_eq!(moved.count(), 1);
}

/// A new offer takes the place of the oldest one.
#[test]
fn the_newer_offers_stay() {
    let mut pc = Pc::new("newer-offers");
    let mut offers = Vec::new();
    for n in 1..=6u8 {
        let offered = offer(&pc.hello(wifi(n), n.into(), TOKEN, 0));
        offers.push((n, offered.expect("an offer")));
        pc.now += if n < 4 {
            Duration::from_millis(100)
        } else {
            OFFER_FIRST
        };
    }
    offers.retain(|(n, offer)| {
        let invitation = Invitation::from_offer(offer, &TOKEN);
        pc.pair(wifi(*n), &invitation, *n).is_some()
    });
    let left: Vec<_> = offers.iter().map(|(n, _)| *n).collect();
    assert_eq!(left, [3, 4, 5, 6]);
}

/// However many ask to move and never finish, an iPad that this PC knows
/// always has an answer: its offer, or a session as before.
#[test]
fn an_ipad_the_pc_knows_never_waits_for_others() {
    // How often the others ask, and how often the iPad gets an offer.
    for (every_ms, offers_at_least) in [(100, 5), (2_500, 110)] {
        let mut pc = Pc::new(&format!("others-{every_ms}"));
        // The PC takes older iPads as long as one of them hasn't moved.
        pc.pairing.lock().ipads.seen(999, false, now_s());
        let begin = |pc: &Pc, from, id: u64| {
            let Some(offered) = offer(&pc.hello(from, id, TOKEN, 0)) else {
                // It connected as before, and leaves.
                pc.shared.disconnect_ipad();
                pc.tick();
                return None;
            };
            let ipad = PairingClient::start_from(
                &Invitation::from_offer(&offered, &TOKEN),
                &self::id(66),
                "0.4.0",
                &asking("Another iPad"),
                50_000,
                &mut SeededRandom::new(id),
            );
            pc.say(from, ipad.unwrap().msg1()).pop()
        };
        let mut offers = 0;
        for ms in (0..60_000u64).step_by(100) {
            pc.now += Duration::from_millis(100);
            if ms % every_ms == 0 {
                begin(&pc, wifi(66), 100_000 + ms);
            }
            pc.tick();
            if ms % 500 != 0 {
                continue;
            }
            let answer = pc.hello(wifi(5), 77, TOKEN, 0);
            if offer(&answer).is_some() {
                offers += 1;
                continue;
            }
            assert_eq!(status(&answer), Some(HelloStatus::Ok), "{ms} ms");
            pc.shared.disconnect_ipad();
            pc.tick();
        }
        assert!(offers >= offers_at_least, "{every_ms}: {offers}");
        // One it gets lasts long enough to pair with it, among them all.
        let offered = loop {
            pc.now += Duration::from_millis(100);
            let answer = pc.hello(wifi(5), 77, TOKEN, 0);
            if let Some(offered) = offer(&answer) {
                break offered;
            }
            pc.shared.disconnect_ipad();
            pc.tick();
        };
        for n in 0..15 {
            pc.now += Duration::from_millis(100);
            begin(&pc, wifi(66), 200_000 + n);
        }
        let invitation = Invitation::from_offer(&offered, &TOKEN);
        assert!(pc.pair(wifi(5), &invitation, 2).is_some());
        assert!(pc.pairing.lock().ipads.has_moved(77));
    }
}

/// An iPad whose key is just being stored keeps its place.
#[test]
fn an_ipad_that_is_being_stored_is_never_interrupted() {
    let mut pc = Pc::new("moving");
    let confirm = |from, slot| {
        let offered = offer(&pc.hello(from, 77, TOKEN, 0)).unwrap();
        let mut ipad = PairingClient::start_from(
            &Invitation::from_offer(&offered, &TOKEN),
            &id(slot),
            "0.4.0",
            &asking("New iPad"),
            50_000,
            &mut SeededRandom::new(slot.into()),
        )
        .unwrap();
        let answer = pc.say(from, ipad.msg1()).pop().unwrap();
        ipad.read_msg2(&answer).unwrap();
        ipad.confirm(None).unwrap()
    };
    let (first, second) = (confirm(wifi(5), 2), confirm(wifi(6), 3));
    let config = Config(&pc);
    let _ = on_datagram(&pc.shared, wifi(5), &first, &config, pc.now);
    // The same iPad, elsewhere, moves only once.
    let _ = on_datagram(&pc.shared, wifi(6), &second, &config, pc.now);
    pc.now += OFFER_FIRST;
    let config = Config(&pc);
    for n in 0..20u8 {
        let ControlMessage::Hello2(base) = parsed(&hello(3, TOKEN)) else {
            unreachable!()
        };
        let hello = ControlMessage::Hello2(Hello2 {
            device_id: 100 + u64::from(n),
            client_nonce: 100 + u32::from(n),
            ..base
        });
        let hello = encode_control(0, 1, &hello);
        let _ = on_datagram(&pc.shared, wifi(10 + n), &hello, &config, pc.now);
    }
    pc.tick();
    assert!(pc.pairing.lock().ipads.has_moved(77));
    assert_eq!(pc.list().len(), 1);
}

/// One token moves eight iPads, whatever they call themselves and wherever
/// they are. The window names each. Any others pair with the code.
#[test]
fn a_token_moves_only_so_many_ipads() {
    let pc = Pc::new("eight");
    let mut moved = 0;
    for n in 1..=30u8 {
        let Some(offered) = offer(&pc.hello(wifi(n), 1_000 + u64::from(n), TOKEN, 0)) else {
            break;
        };
        let invitation = Invitation::from_offer(&offered, &TOKEN);
        assert!(pc.pair(wifi(n + 100), &invitation, n).is_some());
        moved += 1;
    }
    assert_eq!(moved, crate::ipads::FREE_MOVES as usize);
    assert_eq!(pc.news().len(), moved, "each is named");
    let code = pc.pairing.lock().code();
    assert!(pc.type_code(wifi(40), code, 40).is_ok());
    let offered = offer(&pc.hello(cable(), 2_000, NONE, 0)).unwrap();
    let invitation = Invitation::from_offer(&offered, &NONE);
    assert!(pc.pair(cable(), &invitation, 41).is_some());
    // Another token, and iPads that know it.
    pc.pairing.lock().renew_token().unwrap();
    let token = pc.pairing.lock().token();
    assert!(offer(&pc.hello(wifi(50), 3_000, token, 0)).is_some());
}

/// The token of an iPad that moved opens no unsealed session any more, also
/// where the PC asks for no code. Its user can pair it again.
#[test]
fn an_ipad_that_moved_needs_the_code_to_go_back() {
    let pc = Pc::new("back");
    pc.pairing.lock().ipads.seen(999, false, now_s());
    pc.move_over(wifi(5), 77, 2);
    let code = pc.pairing.lock().code();
    for required in [true, false] {
        pc.pairing.lock().required = required;
        for version in [2, 3] {
            let answer = pc.hello_of(wifi(5), version, 77, TOKEN, 0);
            assert_eq!(status(&answer), Some(HelloStatus::Unauthorized));
        }
    }
    pc.pairing.lock().required = true;
    let answer = pc.hello_of(wifi(5), 2, 77, NONE, code);
    assert_eq!(status(&answer), Some(HelloStatus::Ok));
    pc.shared.disconnect_ipad();
    pc.tick();
    let answer = pc.hello_of(wifi(5), 2, 77, TOKEN, 0);
    assert_eq!(status(&answer), Some(HelloStatus::Ok));
}

/// A place on the list belongs to the key that is in use there. A device that
/// can't show that key hears so while it pairs, whichever way it does, and
/// what it pairs with is good for one more try in a place of its own.
#[test]
fn a_device_whose_place_is_taken_pairs_in_another() {
    let pc = Pc::new("place");
    pc.pairing.lock().ipads.seen(999, false, now_s());
    let first = pc.move_over(wifi(5), 77, 2);
    assert!(pc.connect(5, 50_000, 77, &first).is_some());
    let taken = Some(PairResult::Refused(PAIR_REFUSED_SLOT_TAKEN));

    let offered = offer(&pc.hello(wifi(6), 78, TOKEN, 0)).unwrap();
    let invitation = Invitation::from_offer(&offered, &TOKEN);
    let end = pc.pair_to_the_end(wifi(6), &invitation, 2);
    assert_eq!(end.map(|(_, end)| end), taken);
    assert!(pc.pair(wifi(6), &invitation, 3).is_some());

    let invitation = Invitation::from(&pc.qr());
    let end = pc.pair_to_the_end(wifi(7), &invitation, 2);
    assert_eq!(end.map(|(_, end)| end), taken);
    assert!(pc.pair(wifi(7), &invitation, 4).is_some());

    let code = pc.pairing.lock().code();
    let end = pc.type_code_to_the_end(wifi(8), code, 2);
    assert_eq!(end.ok().map(|(_, end)| end), taken);
    let key = pc.type_code(wifi(8), code, 5).unwrap();

    let mut slots: Vec<_> = pc.list().iter().map(|device| device.slot).collect();
    slots.sort_unstable();
    assert_eq!(slots, [2, 3, 4, 5].map(id));
    assert_eq!(pc.news().len(), 4);
    pc.shared.disconnect_ipad();
    pc.tick();
    assert!(pc.connect(8, 50_001, 80, &key).is_some(), "it connects");
}

/// An iPad on the cable and one on the network each pair with their own offer.
#[test]
fn an_offer_on_the_cable_leaves_the_others_alone() {
    let pc = Pc::new("both-ways");
    let over_wifi = offer(&pc.hello(wifi(5), 77, TOKEN, 0)).unwrap();
    let by_cable = offer(&pc.hello(cable(), 78, NONE, 0)).unwrap();
    let invitation = Invitation::from_offer(&over_wifi, &TOKEN);
    assert!(pc.pair(wifi(5), &invitation, 2).is_some());
    let invitation = Invitation::from_offer(&by_cable, &NONE);
    assert!(pc.pair(cable(), &invitation, 3).is_some());
}

/// An offer says which HELLO2 it answers, also when it's the same one again.
#[test]
fn an_offer_carries_the_number_of_its_question() {
    let pc = Pc::new("number");
    let ControlMessage::Hello2(base) = parsed(&hello(3, TOKEN)) else {
        unreachable!()
    };
    for client_nonce in [5, 6] {
        let hello = Hello2 {
            client_nonce,
            ..base.clone()
        };
        let answer = pc.say(
            wifi(5),
            &encode_control(0, 1, &ControlMessage::Hello2(hello)),
        );
        assert_eq!(
            offer(&[parsed(&answer[0])]).unwrap().client_nonce,
            client_nonce
        );
    }
}

/// An iPad asks for the key it holds. A PC without that key is there and can't
/// show it, over the network and the cable; without its list it says nothing.
#[test]
fn an_ipad_hears_that_its_key_is_gone() {
    use eternal_wire::v2::control::{identity_message, Identify, IDENTIFY_VERSION};
    let mut pc = Pc::new("key-gone");
    let key = pc.move_over(wifi(5), 77, 2);
    let shows = |pc: &mut Pc, dev_id| {
        let ask = Identify {
            version: IDENTIFY_VERSION,
            nonce: [4; 16],
            dev_id: Some(dev_id),
        };
        let ask = encode_control(0, 1, &ControlMessage::Identify(ask));
        pc.now += Duration::from_secs(10);
        let [answer, by_cable] = [wifi(5), cable()].map(|from| {
            let answer = pc.say(from, &ask).pop()?;
            assert!(answer.len() <= ask.len());
            let ControlMessage::Identity(identity) = parsed(&answer) else {
                panic!("not an identity");
            };
            let signed = identity_message(&[4; 16], identity.port, &identity.addresses);
            Some(identity.proof == eternal_wire::v3::pairing::identity_mac(&key.k_dev, &signed))
        });
        assert_eq!(answer, by_cable);
        answer
    };
    assert_eq!(shows(&mut pc, key.dev_id), Some(true));
    let being_saved = [6; 16];
    let hold = |pc: &Pc, ids| pc.shared.v3.lock().as_mut().unwrap().host.adding = ids;
    assert_eq!(shows(&mut pc, being_saved), Some(false));
    hold(&pc, vec![being_saved]);
    assert_eq!(shows(&mut pc, being_saved), None);
    hold(&pc, vec![]);
    pc.remove(Some(id(2)));
    for connections in [Connections::Both, Connections::V3] {
        pc.shared.session.lock().set_connections(connections);
        assert_eq!(shows(&mut pc, key.dev_id), Some(false));
    }
    let asks = pc.shared.session.lock().asking_for_code(pc.now).is_some();
    assert!(!asks, "nobody types a code yet");
    pc.shared.v3.lock().as_mut().unwrap().host.pairings = Pairings::Unavailable("a test".into());
    assert_eq!(shows(&mut pc, key.dev_id), None);
}

/// A PC that takes only sealed connections doesn't look at a code that came
/// unsealed, right or wrong: it lets nobody in, and changes nothing.
#[test]
fn a_code_that_came_unsealed_means_nothing_to_a_pc_with_sealed_connections() {
    let pc = Pc::new("unsealed");
    take_older(&pc.shared, false);
    let code = pc.pairing.lock().code();
    let mut answers = Vec::new();
    for code in [code, code % 999_999 + 1, 0] {
        let answer = pc.hello_of(wifi(5), 2, 77, NONE, code);
        answers.push(status(&answer));
    }
    assert_eq!(answers, [Some(HelloStatus::VersionUnsupported); 3]);
    assert_eq!(pc.pairing.lock().code(), code);
    assert!(pc.type_code(wifi(6), code, 6).is_ok());
}

/// The window hears of an iPad that is turned away for its older app, over
/// Wi-Fi and over the cable. Nothing else about the PC changes by it.
#[test]
fn an_older_app_that_is_turned_away_is_said_in_the_window() {
    let wants = |pc: &Pc| {
        let pairing = pc.pairing.lock();
        pairing.ipads.wants_in(crate::ipads::now_s()).is_some()
    };
    for from in [wifi(5), cable()] {
        let pc = Pc::new("older-said");
        pc.hello_of(from, 2, 77, NONE, 0);
        assert!(!wants(&pc), "this PC takes it");
        take_older(&pc.shared, false);
        pc.hello_of(wifi(6), 3, 78, NONE, 0);
        assert!(!wants(&pc), "a newer app asks for the code");
        let code = pc.pairing.lock().code();
        for _ in 0..3 {
            let answer = pc.hello_of(from, 2, 77, NONE, 0);
            assert_eq!(status(&answer), Some(HelloStatus::VersionUnsupported));
        }
        assert!(wants(&pc));
        assert!(!pc.pairing.lock().ipads.takes_older());
        assert_eq!(pc.pairing.lock().code(), code);
        take_older(&pc.shared, true);
        assert!(!wants(&pc));
    }

    // While an iPad is connected no other can be, so nothing is said.
    let pc = Pc::new("older-taken");
    let key = pc.move_over(wifi(5), 77, 2);
    take_older(&pc.shared, false);
    assert!(pc.connect(5, 50_000, 77, &key).is_some());
    pc.hello_of(wifi(6), 2, 666, NONE, 0);
    assert!(!wants(&pc));
}

/// Over the cable the PC shows that it has the token from before v3, too: for
/// this question alone, in a form that no answer from Wi-Fi has. Who doesn't
/// have the token can't tell whether that was the right one.
#[test]
fn the_token_is_shown_over_the_cable_without_being_told() {
    use eternal_wire::v2::control::{Identify, IDENTIFY_VERSION};
    let mut pc = Pc::new("token-shown");
    let shared = pc.shared.clone();
    let mut proof = |from, nonce| {
        let ask = Identify {
            version: IDENTIFY_VERSION,
            nonce,
            dev_id: None,
        };
        let ask = encode_control(0, 1, &ControlMessage::Identify(ask));
        pc.now += Duration::from_secs(10);
        let answer = pc.say(from, &ask).pop()?;
        assert!(answer.len() <= ask.len());
        match parsed(&answer) {
            ControlMessage::Identity(identity) => Some(identity),
            other => panic!("{other:?}"),
        }
    };
    let by = |token| {
        let pairing = crate::pairing::Pairing::new(true, token).unwrap();
        pairing.identity_proof(&[4; 16], 0, &[])
    };
    let shown = proof(cable(), [4; 16]).unwrap();
    assert_eq!((shown.port, shown.addresses.len()), (0, 0));
    assert_eq!(shown.proof, by(TOKEN));
    assert_ne!(shown.proof, by([9; 16]));
    assert_ne!(proof(cable(), [5; 16]).unwrap().proof, shown.proof);
    assert_ne!(proof(wifi(5), [4; 16]).unwrap().proof, shown.proof);
    take_older(&shared, false);
    assert_eq!(proof(cable(), [4; 16]), None, "it lets nobody in any more");
}

/// The PC's answers to the iPad `device_id` on the cable that shows it has the
/// token, with the word for `said_for`.
fn says_the_word(pc: &Pc, device_id: u64, nonce: u32, said_for: u32) -> Vec<ControlMessage> {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &TOKEN);
    let said = [b"EM v3 cable".as_slice(), &said_for.to_le_bytes()].concat();
    let word = ring::hmac::sign(&key, &said);
    let ControlMessage::Hello2(base) = parsed(&hello(3, NONE)) else {
        unreachable!()
    };
    let hello = ControlMessage::Hello2(Hello2 {
        device_id,
        client_nonce: nonce,
        auth_token: word.as_ref()[..16].try_into().unwrap(),
        feature_caps: FEATURE_STANDBY_STATUS,
        ..base
    });
    let answers = pc.say(cable(), &encode_control(0, 1, &hello));
    answers.iter().map(|answer| parsed(answer)).collect()
}

/// An iPad that shows it has the token moves over the cable with an offer that
/// only the two of them can use. Without it the offer is anyone's.
#[test]
fn an_ipad_moves_over_the_cable_without_saying_its_token() {
    let pc = Pc::new("cable-word");
    let hello_with =
        |nonce, said_for| offer(&says_the_word(&pc, 77, nonce, said_for)).expect("an offer");
    assert!(!hello_with(5, 6).with_token, "said for another question");
    let offer = hello_with(7, 7);
    assert!(offer.with_token);
    let without = Invitation::from_offer(&offer, &[9; 16]);
    assert!(pc.pair(cable(), &without, 2).is_none());
    let invitation = Invitation::from_offer(&offer, &TOKEN);
    assert!(pc.pair(cable(), &invitation, 2).is_some());
}

/// Codes count only while the window shows one.
#[test]
fn a_code_counts_only_while_the_window_shows_it() {
    let mut pc = Pc::new("shown");
    pc.pairing.lock().has_window();
    let code = pc.pairing.lock().code();
    assert_eq!(pc.type_code(wifi(5), code, 2), Err(Refusal::NotShown));
    let answer = pc.hello_of(wifi(5), 2, 77, NONE, code);
    assert_eq!(status(&answer), Some(HelloStatus::Unauthorized));

    pc.pairing.lock().code_is_shown(pc.now);
    pc.now += CODE_SHOWN;
    assert_eq!(
        pc.type_code(wifi(5), code, 2),
        Err(Refusal::NotShown),
        "too long ago"
    );
    pc.pairing.lock().code_is_shown(pc.now);
    pc.now += CODE_SHOWN - Duration::from_secs(1);
    assert!(pc.type_code(wifi(5), code, 2).is_ok());
    let next = pc.pairing.lock().code();
    assert_eq!(
        pc.type_code(wifi(6), next, 3),
        Err(Refusal::NotShown),
        "not shown yet"
    );
}

/// It is paired as any other, also where a picture would need no pairing, and
/// changing the token of the older ones doesn't end it.
#[test]
fn a_device_with_nothing_but_buttons_pairs_with_the_sealed_code() {
    use eternal_wire::v2::control::{FEATURE_DECK, FEATURE_ONLY_DECK};
    for required in [true, false] {
        let pc = Pc::new(&format!("buttons-{required}"));
        pc.pairing.lock().has_window();
        pc.pairing.lock().required = required;
        let buttons = FEATURE_DECK | FEATURE_ONLY_DECK;
        let answer = pc.hello_with(wifi(5), 3, 77, NONE, 0, buttons);
        assert_eq!(status(&answer), Some(HelloStatus::Unauthorized));
        assert!(offer(&answer).is_none());
        let asking = pc.shared.session.lock().asking_for_code(pc.now).is_some();
        assert!(asking, "the PC shows its code");

        pc.pairing.lock().code_is_shown(pc.now);
        let code = pc.pairing.lock().code();
        let key = pc.type_code(wifi(5), code, 2).unwrap();
        let pad = pc.connect_with(5, 50_000, 77, &key, buttons).unwrap();
        let deck = || pc.shared.session.lock().deck_session();
        assert_eq!(deck(), pad.live());
        assert!(pc.shared.session.lock().only_deck());
        pc.pairing.lock().regenerate_token().unwrap();
        pc.tick();
        assert_eq!(deck(), pad.live());
        pc.remove(None);
        assert_eq!(deck(), None);
    }
}

/// An iPad that asks to pair brings up the code on the PC.
#[test]
fn an_ipad_that_asks_privately_brings_up_the_code() {
    let pc = Pc::new("asks");
    let asks = || {
        pc.shared
            .session
            .lock()
            .asking_for_code(pc.now)
            .map(str::to_owned)
    };
    assert_eq!(asks(), None);
    let mut rng = SeededRandom::new(1);
    pc.say(wifi(5), &CodeClient::new(1, "0.4.0", &mut rng).ask());
    assert_eq!(asks(), Some(String::new()), "it has yet to say its name");
}

/// Who isn't paired hears the same whether an iPad is connected or not.
#[test]
fn a_stranger_learns_nothing_about_who_is_connected() {
    let pc = Pc::new("stranger");
    let key = pc.move_over(wifi(5), 77, 2);
    take_older(&pc.shared, false);
    let asks = |pc: &Pc| {
        let mut session = pc.shared.session.lock();
        let asks = session.asking_for_code(pc.now).is_some();
        session.dismiss_asking(pc.now);
        asks
    };
    let without = pc.hello(wifi(6), 666, NONE, 0);
    assert!(asks(&pc));
    assert!(pc.connect(5, 50_000, 77, &key).is_some());
    let with = pc.hello(wifi(6), 666, NONE, 0);
    assert_eq!(status(&without), Some(HelloStatus::VersionUnsupported));
    assert_eq!(status(&with), status(&without));
    assert!(!asks(&pc), "no code does any good now");
}

/// However many addresses ask, and whichever way, the window comes with a
/// question once a minute at most, and after two refused ones not for ten
/// minutes. The code can still be shown there.
#[test]
fn the_window_asks_only_so_often_by_itself() {
    for connections in [Connections::Both, Connections::V3] {
        let mut pc = Pc::new(&format!("questions-{connections:?}"));
        pc.pairing.lock().has_window();
        pc.shared.session.lock().set_connections(connections);
        // Everybody asks each second, and the person always says no.
        let mut asked = Vec::new();
        for second in 0..1_400_u32 {
            let from = wifi((second % 250) as u8);
            pc.hello(from, u64::from(second) + 1, NONE, 0);
            let mut rng = SeededRandom::new(u64::from(second));
            pc.say(from, &CodeClient::new(1, "0.4.0", &mut rng).ask());
            let mut session = pc.shared.session.lock();
            if session.asking_for_code(pc.now).is_some() {
                asked.push(second);
                session.dismiss_asking(pc.now);
            }
            drop(session);
            pc.now += Duration::from_secs(1);
        }
        assert_eq!(asked, [0, 60, 660, 720, 1_320, 1_380], "{connections:?}");

        let code = pc.pairing.lock().code();
        pc.pairing.lock().code_is_shown(pc.now);
        assert!(pc.type_code(wifi(5), code, 2).is_ok());
        // Somebody is there and pairs devices: the next one is asked about.
        let mut rng = SeededRandom::new(1);
        pc.say(wifi(6), &CodeClient::new(1, "0.4.0", &mut rng).ask());
        let session = pc.shared.session.lock();
        assert!(session.asking_for_code(pc.now).is_some());
    }
}

/// A question nobody answers goes after two minutes, however often it is
/// asked meanwhile, and counts as a no.
#[test]
fn a_question_nobody_answers_ends() {
    let mut pc = Pc::new("no-answer");
    let mut open = Vec::new();
    for second in 0..1_000_u32 {
        let mut rng = SeededRandom::new(u64::from(second));
        pc.say(wifi(5), &CodeClient::new(1, "0.4.0", &mut rng).ask());
        let session = pc.shared.session.lock();
        if session.asking_for_code(pc.now).is_some() {
            open.push(second);
        }
        drop(session);
        pc.now += Duration::from_secs(1);
    }
    // The second no in a row, and none for ten minutes.
    let expected: Vec<_> = (0..240).chain(840..1_000).collect();
    assert_eq!(open, expected);
}

/// The window names the device that asks now, not the one before it.
#[test]
fn the_window_names_who_asks_now() {
    let pc = Pc::new("who-asks");
    let asks = || {
        let session = pc.shared.session.lock();
        session.asking_for_code(pc.now).map(str::to_owned)
    };
    pc.hello(wifi(6), 666, NONE, 0);
    assert_eq!(asks().as_deref(), Some("Old iPad"));
    let mut rng = SeededRandom::new(1);
    pc.say(wifi(5), &CodeClient::new(1, "0.4.0", &mut rng).ask());
    assert_eq!(asks().as_deref(), Some(""), "one that says no name");
    pc.hello(wifi(6), 666, NONE, 0);
    assert_eq!(asks().as_deref(), Some("Old iPad"));
}

/// 180 days after its first v3 pairing the PC stops taking older iPads,
/// whoever still connects. The window says so once, and the switch in
/// Settings gives them 30 days more.
#[test]
fn older_ipads_have_a_last_day() {
    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    let mut pc = Pc::new("last-day");
    let connections = |pc: &Pc| pc.shared.session.lock().connections();
    pc.pairing.lock().ipads.seen(1_000, false, now_s());
    pc.move_over(wifi(5), 77, 2);
    pc.tick();
    let token = pc.pairing.lock().token();
    for n in 1..=179 {
        pc.now += DAY;
        pc.pairing
            .lock()
            .ipads
            .seen(1_000 + n, true, now_s() + n * DAY.as_secs());
        pc.tick();
        assert_eq!(connections(&pc), Connections::Both, "day {n}");
    }
    pc.now += DAY + Duration::from_secs(60);
    pc.tick();
    assert_eq!(connections(&pc), Connections::V3);
    assert_ne!(pc.pairing.lock().token(), token);
    assert!(pc.pairing.lock().ipads.last_day_came());
    assert_eq!(offer(&pc.hello(wifi(6), 78, token, 0)), None);
}

/// An iPad on the cable says that it stays disconnected, whatever the PC
/// takes.
#[test]
fn a_disconnected_ipad_on_the_cable_is_heard() {
    use eternal_wire::v2::control::CallWish;
    let pc = Pc::new("quiet");
    let quiet = encode_control(0, 1, &ControlMessage::Call(CallWish::Quiet));
    for connections in [Connections::Both, Connections::V3] {
        pc.shared.session.lock().set_connections(connections);
        let config = Config(&pc);
        assert!(on_datagram(&pc.shared, cable(), &quiet, &config, pc.now).is_none());
    }
    assert!(on_datagram(&pc.shared, wifi(5), &quiet, &Config(&pc), pc.now).is_some());
}

/// iPads read there whether to ask for a sealed connection first.
#[test]
fn a_pc_announces_sealed_connections_only_when_it_has_them() {
    let shared = crate::control::SharedControl::new(0, 10_000_000);
    assert_eq!(shared.computer.proto(), "2");
    let pc = Pc::new("announced");
    assert_eq!(pc.shared.computer.proto(), "3");
}

/// The iPads know the PC by its id. Without it their keys are no use, so the
/// PC says that the list can't be read instead of taking another id.
#[test]
fn a_pc_without_its_id_says_so() {
    let pc = Pc::new("no-id");
    pc.move_over(wifi(5), 77, 2);
    let file = pc.dir.join("host-id");
    std::fs::remove_file(&file).unwrap();
    let mut keys = MemKeyring::flushing();
    eternal_credstore::Keyring::store(&mut keys, b"keys").unwrap();
    enable_in(&pc.shared, &pc.dir, keys);
    assert_eq!(paired(&pc.shared), Some(Err(NoList::Unreadable)));
    assert!(!file.exists());
    // With no keys it is a new PC, or one that starts over.
    enable_in(&pc.shared, &pc.dir, MemKeyring::flushing());
    assert!(file.exists());
}

/// Pauses for typed codes grow until a device pairs or the person asks for
/// another code, up to some hours.
#[test]
fn each_pause_for_typed_codes_is_twice_as_long() {
    let mut pc = Pc::new("pauses");
    let mut tries = 0;
    let mut pause = |pc: &mut Pc| {
        let wrong = pc.pairing.lock().code() % 999_999 + 1;
        for n in 0..CODE_BUDGET as u8 {
            pc.now += Duration::from_secs(1);
            tries += 1;
            let answer = pc.type_code(wifi(10 + n), wrong, tries);
            assert_eq!(answer, Err(Refusal::Wrong));
        }
        let left = pc.pairing.lock().code_pairing_paused(pc.now).unwrap();
        pc.now += left;
        assert_eq!(pc.pairing.lock().code_pairing_paused(pc.now), None);
        left.as_secs() / 60
    };
    let pauses: Vec<_> = (0..8).map(|_| pause(&mut pc)).collect();
    assert_eq!(pauses, [10, 20, 40, 80, 160, 320, 320, 320]);
    let code = pc.pairing.lock().code();
    pc.type_code(wifi(5), code, 200).unwrap();
    assert_eq!(pause(&mut pc), 10, "a device paired");
    assert_eq!(pause(&mut pc), 20);
    pc.pairing.lock().resume_code_pairing().unwrap();
    assert_eq!(pause(&mut pc), 10, "the person asked for another code");
}

/// Codes that come unsealed can carry anybody's address. However many are
/// wrong, a sealed one is judged as if there had been none.
#[test]
fn wrong_codes_that_come_unsealed_never_stop_a_sealed_one() {
    for connections in [Connections::Both, Connections::V3] {
        let pc = Pc::new(&format!("unsealed-{connections:?}"));
        pc.shared.session.lock().set_connections(connections);
        let first = pc.pairing.lock().code();
        for n in 0..60 {
            let wrong = pc.pairing.lock().code() % 999_999 + 1;
            pc.hello_of(wifi(5 + n % 20), 2, 77, NONE, wrong);
        }
        assert_eq!(pc.pairing.lock().code_pairing_paused(pc.now), None);
        let code = pc.pairing.lock().code();
        // It means nothing at all where only sealed ones are taken.
        assert_eq!(code == first, connections == Connections::V3);
        assert!(pc.type_code(wifi(5), code, 2).is_ok());
    }
}

/// The window says that older iPads have to wait, and shows a code that works
/// for the others all the while, also when it had to change. Another code
/// from there ends the wait.
#[test]
fn a_pause_for_unsealed_codes_is_shown_and_ends_with_another_code() {
    let pc = Pc::new("older-pause");
    pc.pairing.lock().has_window();
    pc.pairing.lock().code_is_shown(pc.now);
    let first = pc.pairing.lock().code();
    assert_eq!(pc.pairing.lock().older_paused(pc.now), None);
    for n in 0..CODE_BUDGET as u8 {
        pc.hello_of(wifi(5 + n), 2, 77, NONE, first % 999_999 + 1);
    }
    let left = pc.pairing.lock().older_paused(pc.now);
    assert_eq!(left, Some(crate::pairing::BUDGET_WINDOW));
    let code = pc.pairing.lock().code();
    assert_ne!(code, first);
    assert!(pc.pairing.lock().code_counts(pc.now), "the window shows it");
    let older = |code| status(&pc.hello_of(wifi(50), 2, 78, NONE, code));
    assert_eq!(older(code), Some(HelloStatus::RateLimited));

    pc.pairing.lock().resume_code_pairing().unwrap();
    pc.pairing.lock().code_is_shown(pc.now);
    assert_eq!(pc.pairing.lock().older_paused(pc.now), None);
    let code = pc.pairing.lock().code();
    assert_eq!(older(code), Some(HelloStatus::Ok));
}

/// Each wrong code counts by itself, also when the iPad's random part is the
/// same every time.
#[test]
fn every_wrong_code_counts() {
    let mut pc = Pc::new("counts");
    let shown = pc.pairing.lock().code();
    let wrong = pc.pairing.lock().code() % 999_999 + 1;
    for n in 0..CODE_BUDGET as u8 {
        pc.now += Duration::from_secs(1);
        assert_eq!(pc.type_code(wifi(10 + n), wrong, 1), Err(Refusal::Wrong));
    }
    assert!(pc.pairing.lock().code_pairing_paused(pc.now).is_some());
    assert_ne!(pc.pairing.lock().code(), shown, "with another code");
}

/// The cable pairs without a code, but not while the PC is locked. An iPad
/// that has a key connects there all the same.
#[test]
fn the_cable_pairs_only_while_the_pc_is_unlocked() {
    let mut pc = Pc::new("cable");
    pc.locked = true;
    // Whatever the iPad's app knows, and whether or not the PC asks for codes.
    for (required, version) in [(true, 3), (true, 2), (false, 3), (false, 2)] {
        pc.pairing.lock().required = required;
        let answer = pc.hello_of(cable(), version, 77, NONE, 0);
        let [ControlMessage::HelloAck(ack)] = &answer[..] else {
            panic!("{answer:?}");
        };
        assert_eq!(
            (ack.status, ack.reason.as_str()),
            (HelloStatus::Failed, "locked")
        );
    }
    pc.pairing.lock().required = true;
    pc.locked = false;
    let offered = offer(&pc.hello(cable(), 77, NONE, 0)).expect("unlocked");
    let key = pc
        .pair(cable(), &Invitation::from_offer(&offered, &NONE), 2)
        .unwrap();
    let offered = offer(&pc.hello(cable(), 78, NONE, 0)).expect("unlocked");
    pc.locked = true;
    let invitation = Invitation::from_offer(&offered, &NONE);
    assert_eq!(pc.pair(cable(), &invitation, 3), None, "locked since");
    pc.locked = false;
    assert_eq!(pc.pair(cable(), &invitation, 3), None, "over for good");
    pc.locked = true;
    // One from before v3 that has the token goes on as it was.
    let answer = pc.hello(cable(), 79, TOKEN, 0);
    assert_eq!(offer(&answer), None);
    assert_eq!(status(&answer), Some(HelloStatus::Ok));
    pc.shared.disconnect_ipad();
    pc.tick();
    assert!(pc.connect(5, 50_000, 77, &key).is_some());
}

/// Nobody has to be at a locked PC for an iPad it knows. One with the token
/// from before v3 moves over the cable, as it would over Wi-Fi: once, and only
/// so many of them.
#[test]
fn an_ipad_with_the_token_moves_over_the_cable_of_a_locked_pc() {
    let mut pc = Pc::new("locked-word");
    pc.locked = true;
    let locked = |answers: &[ControlMessage]| matches!(answers, [ControlMessage::HelloAck(ack)] if ack.reason == "locked");
    assert!(
        locked(&says_the_word(&pc, 77, 5, 6)),
        "for another question"
    );
    assert!(locked(&says_the_word(&pc, 0, 7, 7)), "without a number");
    for n in 0..crate::ipads::FREE_MOVES as u8 {
        let device = 77 + u64::from(n);
        let offered = offer(&says_the_word(&pc, device, 7, 7)).expect("it is known");
        assert!(offered.with_token);
        if n == 0 {
            let without = Invitation::from_offer(&offered, &NONE);
            assert!(pc.pair(cable(), &without, 9).is_none(), "nobody else");
        }
        let invitation = Invitation::from_offer(&offered, &TOKEN);
        assert!(pc.pair(cable(), &invitation, 10 + n).is_some());
        assert!(locked(&says_the_word(&pc, device, 8, 8)), "it has moved");
    }
    assert!(locked(&says_the_word(&pc, 200, 7, 7)), "enough of them");
    pc.locked = false;
    assert!(offer(&says_the_word(&pc, 200, 7, 7)).is_some());
}

/// The cable of a locked PC takes over from Wi-Fi for an iPad with a key. It
/// finds out over the cable whose PC that is, and nobody sees a code for it.
#[test]
fn an_ipad_with_a_key_goes_on_over_the_cable_of_a_locked_pc() {
    let mut pc = Pc::new("locked-key");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    let before = pc.shared.session.lock().session_id().unwrap();
    pc.shared.disconnect_ipad();
    pc.tick();
    pc.locked = true;

    let mut ipad = CodeClient::new(1, "0.4.0", &mut SeededRandom::new(1));
    let ask = ipad.ask();
    let answer = Answer::parse(&pc.say(cable(), &ask).pop().expect("an answer"));
    let own = host_id(&pc.dir, &mut SeededRandom::new(1)).unwrap();
    assert!(matches!(answer, Ok(Answer::Here { host_id, .. }) if host_id == own));
    let asking = || {
        let session = pc.shared.session.lock();
        session.asking_for_code(pc.now).is_some()
    };
    assert!(!asking());
    // There is no code to type there.
    let here = pc.say(cable(), &ask).pop().unwrap();
    let next = ipad.handle(&here, |_| id(9), &mut SeededRandom::new(2));
    let Some(CodeEvent::Send(share)) = next else {
        panic!("no agreement");
    };
    assert!(pc.say(cable(), &share).is_empty());

    let clock = wall_us();
    let mut out: VecDeque<_> = pad.client.connect(Duration::ZERO, key, clock).into();
    while let Some(output) = out.pop_front() {
        if let ClientOutput::Send(datagram) = output {
            for reply in pc.say(cable(), &datagram) {
                out.extend(pad.client.handle_datagram(Duration::ZERO, &reply, clock));
            }
        }
    }
    let now = pc.shared.session.lock().session_id();
    assert!(now.is_some_and(|now| now != before));
    assert!(!asking());
    // On the network the question is somebody who wants to pair.
    pc.shared.disconnect_ipad();
    pc.tick();
    pc.say(wifi(6), &ask);
    assert!(asking());
}

/// However a device pairs, the window says which, until it is acknowledged or
/// removed.
#[test]
fn the_window_names_every_device_that_paired() {
    let pc = Pc::new("news");
    take_older(&pc.shared, true);
    let new = |slot| NewPairing {
        name: "New iPad".into(),
        slot: Some(id(slot)),
    };
    pc.move_over(wifi(5), 77, 1);
    assert_eq!(pc.news(), [new(1)], "with the token it had");
    pc.pair(wifi(5), &Invitation::from(&pc.qr()), 2).unwrap();
    let code = pc.pairing.lock().code();
    pc.type_code(wifi(5), code, 3).unwrap();
    let offered = offer(&pc.hello(cable(), 78, NONE, 0)).unwrap();
    pc.pair(cable(), &Invitation::from_offer(&offered, &NONE), 4)
        .unwrap();
    assert_eq!(pc.news(), [1, 2, 3, 4].map(new));
    pc.pairing.lock().seen(&new(2));
    pc.remove(Some(id(3)));
    assert_eq!(pc.news(), [new(1), new(4)]);

    let code = pc.pairing.lock().code();
    let answer = pc.hello_of(wifi(6), 2, 79, NONE, code);
    assert_eq!(status(&answer), Some(HelloStatus::Ok));
    let older = NewPairing {
        name: "Old iPad".into(),
        slot: None,
    };
    assert_eq!(pc.news(), [new(1), new(4), older]);
    remove_older(&pc.shared).unwrap();
    assert_eq!(pc.news(), [new(1), new(4)]);
    let token = pc.pairing.lock().token();
    assert_ne!(token, TOKEN);
}

/// Devices that come by themselves leave the last places on the list to the
/// person at the PC.
#[test]
fn the_last_places_are_for_a_code() {
    let pc = Pc::new("places");
    let mut made = 0;
    for slot in 1..=70u8 {
        let from = wifi(slot);
        if made % 8 == 0 {
            // Eight for each token that there was.
            pc.pairing.lock().ipads.new_token();
        }
        let Some(offered) = offer(&pc.hello(from, slot.into(), TOKEN, 0)) else {
            break;
        };
        pc.pair(from, &Invitation::from_offer(&offered, &TOKEN), slot)
            .unwrap();
        made += 1;
    }
    assert_eq!(made, 64 - KEPT_FREE);
    assert!(pc
        .pair(wifi(80), &Invitation::from(&pc.qr()), 100)
        .is_some());
    let code = pc.pairing.lock().code();
    assert!(pc.type_code(wifi(81), code, 101).is_ok());
}

/// While an iPad is connected, another one that asks for the code hears the
/// same as ever. Only the window says so: whoever asks, and however often,
/// changes nothing about the session.
#[test]
fn asking_for_the_code_leaves_the_connected_ipad_alone() {
    let pc = Pc::new("beside");
    let key = pc.move_over(wifi(5), 77, 2);
    assert!(pc.connect(5, 50_000, 77, &key).is_some());
    let session = pc.shared.session.lock().session_id().unwrap();
    let is_said = |pc: &Pc| {
        let pairing = pc.pairing.lock();
        pairing
            .ipads
            .is_asked_beside(session, crate::ipads::now_s())
    };
    let asks = |from, times| {
        for at in 0..times {
            let ipad = CodeClient::new(1, "0.4.0", &mut SeededRandom::new(at));
            let config = &Config(&pc);
            let actions = on_datagram(&pc.shared, from, &ipad.ask(), config, pc.now).unwrap();
            assert!(actions.replies.iter().all(|(to, _)| *to == from));
            // Nothing ends or begins, no picture is made anew.
            let only_answers = Actions {
                replies: actions.replies.clone(),
                ..Actions::default()
            };
            assert_eq!(format!("{actions:?}"), format!("{only_answers:?}"));
        }
        let live = pc.shared.session.lock();
        assert_eq!(live.session_id(), Some(session));
        assert_eq!(live.asking_for_code(pc.now), None);
    };
    asks(wifi(5), 1);
    assert!(!is_said(&pc), "the connected one itself");
    asks(wifi(6), 200);
    assert!(is_said(&pc));
    pc.pairing.lock().ipads.not_beside(crate::ipads::now_s());
    for last in 7..60 {
        asks(wifi(last), 2);
    }
    assert!(!is_said(&pc), "not again today");

    pc.shared.session.lock().make_room(pc.now);
    pc.shared.session.lock().disconnect(pc.now);
    assert!(pc.shared.session.lock().asking_for_code(pc.now).is_some());
}

/// While its pairings can't be read, the PC says that nobody can pair, also
/// when it takes older iPads.
#[test]
fn a_pc_without_its_list_says_so() {
    let pc = Pc::new("no-list");
    pc.shared.v3.lock().as_mut().unwrap().host.pairings = Pairings::Unavailable("a test".into());
    for connections in [Connections::Both, Connections::V3] {
        pc.shared.session.lock().set_connections(connections);
        assert_eq!(pc.type_code(wifi(5), 5, 2), Err(Refusal::Closed));
        assert_eq!(paired(&pc.shared), Some(Err(NoList::Unreadable)));
    }
    pc.shared.session.lock().set_connections(Connections::Both);
    assert_eq!(
        status(&pc.hello(wifi(5), 77, TOKEN, 0)),
        Some(HelloStatus::Ok)
    );
}

/// Windows can refuse its key storage at the very first start. That start
/// lets no older app in, and the next one looks again.
#[test]
fn a_first_start_without_its_keys_settles_nothing() {
    let dir = std::env::temp_dir().join(format!("em-no-keys-{}", std::process::id()));
    let keys = dir.join("credentials");
    std::fs::create_dir_all(&keys).unwrap();
    let start = |fresh, keyring| {
        let shared = crate::control::SharedControl::new(0, 10_000_000);
        shared.pairing.lock().configure(true, TOKEN);
        let path = dir.join(crate::ipads::RECORD);
        shared.pairing.lock().ipads = Ipads::open(path, fresh, 0, crate::ipads::now_s());
        enable_in(&shared, &keys, keyring);
        let list = std::mem::take(&mut shared.pairing.lock().ipads);
        for saver in list.savers() {
            assert!(saver.flush(Duration::from_secs(20)));
        }
        list.takes_older()
    };
    let refused = || {
        let mut keyring = MemKeyring::flushing();
        keyring.crash_at(0);
        keyring
    };
    assert!(!start(true, refused()));
    assert!(!start(false, refused()));
    assert!(start(false, MemKeyring::flushing()), "nothing was paired");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// "Start over" in the same run: a PC where nothing was ever paired takes older
/// apps again. One that may have had a pairing stays closed.
#[test]
fn starting_over_opens_only_a_pc_that_never_had_a_pairing() {
    for (name, there, opens) in [
        ("nothing", None, true),
        ("database", Some("credentials-1.db"), false),
        ("note", Some("older-apps"), false),
        ("unknown", Some("something"), false),
        ("keys", Some("keys"), false),
    ] {
        let dir = std::env::temp_dir().join(format!("em-over-{name}-{}", std::process::id()));
        let keys = dir.join("credentials");
        std::fs::create_dir_all(&keys).unwrap();
        // They can't be written, or are there and can't be read.
        let mut refused = MemKeyring::flushing();
        refused.crash_at(0);
        match there {
            Some("keys") => refused.put(Some(b"damaged".to_vec())),
            Some(file) => std::fs::write(keys.join(file), "x").unwrap(),
            None => {}
        }
        let never = |keyring: &MemKeyring| never_paired(&keys, keyring);

        let shared = crate::control::SharedControl::new(0, 10_000_000);
        shared.pairing.lock().configure(true, TOKEN);
        let path = dir.join(crate::ipads::RECORD);
        let open = || Ipads::open(path.clone(), true, 0, crate::ipads::now_s());
        shared.pairing.lock().ipads = open();
        let looks = never(&refused);
        assert_eq!(looks, opens, "{name}");
        enable_in(&shared, &keys, refused.clone());
        assert!(!shared.pairing.lock().ipads.takes_older(), "{name}");
        assert_eq!(never(&refused), opens, "{name}: also after that start");

        shared.pairing.lock().ipads.starts_over(never(&refused));
        enable_in(&shared, &keys, MemKeyring::flushing());
        let list = std::mem::take(&mut shared.pairing.lock().ipads);
        assert_eq!(list.takes_older(), opens, "{name}");
        for saver in list.savers() {
            assert!(saver.flush(Duration::from_secs(20)));
        }
        let mut again = open();
        again.beside_the_keys(&keys);
        again.keys_opened(Some(false));
        assert_eq!(again.takes_older(), opens, "{name}: at the next start");
        for saver in again.savers() {
            assert!(saver.flush(Duration::from_secs(20)));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// What a start makes of the list of iPads and the note beside the keys.
#[test]
fn a_damaged_list_lets_nobody_in_who_was_turned_away() {
    const DAY: u64 = 86_400;
    let now = 20_000 * DAY;
    let dir = std::env::temp_dir().join(format!("em-list-{}", std::process::id()));
    let keys = dir.join("credentials");
    std::fs::create_dir_all(&keys).unwrap();
    let (path, note) = (dir.join(crate::ipads::RECORD), keys.join("older-apps"));
    let start = |paired| {
        let mut list = Ipads::open(path.clone(), false, 0, now);
        list.beside_the_keys(&keys);
        list.keys_opened(Some(paired));
        for saver in list.savers() {
            assert!(saver.flush(Duration::from_secs(20)));
        }
        list
    };
    let closed = r#"{"ipads":[],"since":100,"complete":true,"closed":true}"#;
    let open = closed.replace("\"closed\":true", "\"closed\":false");
    let clean = || {
        for file in [&path, &note, &path.with_extension("json.unreadable")] {
            let _ = std::fs::remove_file(file);
        }
    };

    // Either of the two is enough.
    clean();
    std::fs::write(&path, closed).unwrap();
    assert!(!start(true).takes_older());
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "turned away");
    std::fs::remove_file(&path).unwrap();
    assert!(!start(true).takes_older(), "the list was deleted");
    std::fs::write(&path, &open).unwrap();
    std::fs::write(&note, "turned away").unwrap();
    assert!(!start(true).takes_older(), "an older list came back");
    std::fs::write(&path, &open).unwrap();
    std::fs::write(&note, "").unwrap();
    assert!(!start(true).takes_older(), "a note that says nothing");
    // Only the switch opens it.
    let mut list = start(true);
    list.take_older(true, now);
    drop(start_again(list, &start));

    for damaged in [&closed.as_bytes()[..30], b"", &[0; 64]] {
        clean();
        std::fs::write(&path, damaged).unwrap();
        assert!(!start(true).takes_older(), "it has a private pairing");
        let kept = std::fs::read(path.with_extension("json.unreadable")).unwrap();
        assert_eq!(kept, damaged);
        assert!(!start(true).takes_older(), "and the next time");
        clean();
        std::fs::write(&path, damaged).unwrap();
        assert!(start(false).takes_older(), "nothing private to protect");
        // Nor is it known that every iPad has moved.
        clean();
        std::fs::write(&path, damaged).unwrap();
        let mut list = Ipads::open(path.clone(), true, 0, now);
        assert!(!list.close_in_time(true, now).is_some());
        for saver in list.savers() {
            assert!(saver.flush(Duration::from_secs(20)));
        }
    }

    // A clock that ran ahead.
    clean();
    let ahead = now + 4000 * DAY;
    let list = format!(r#"{{"ipads":[{{"id":3,"seen":{ahead}}}],"since":{ahead}}}"#);
    std::fs::write(&path, list).unwrap();
    let mut list = start(true);
    assert!(!list.close_in_time(true, now).is_some());
    assert!(!list.close_in_time(true, now + 89 * DAY).is_some());
    assert!(list.close_in_time(true, now + 91 * DAY).is_some());
    for saver in list.savers() {
        assert!(saver.flush(Duration::from_secs(20)));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

fn start_again(list: Ipads, start: &dyn Fn(bool) -> Ipads) -> Ipads {
    for saver in list.savers() {
        assert!(saver.flush(Duration::from_secs(20)));
    }
    let again = start(true);
    assert!(again.takes_older());
    again
}

/// A program that wants the camera all the time.
struct WantsCamera;

impl crate::camera::Programs for WantsCamera {
    fn wanted(&mut self) -> Option<crate::camera::Taken> {
        Some(crate::camera::Taken {
            size: 0,
            at: Instant::now(),
            programs: vec![crate::camera::Program {
                id: "call".into(),
                name: None,
                file: None,
            }],
        })
    }
    fn show(&mut self, _: usize, _: &mut dyn FnMut(&mut [u8])) {}
    fn say(&mut self, _: usize, _: &'static str) {}
    fn clear(&mut self) {}
}

impl Pc {
    /// What the PC says about the camera next, as this iPad reads it.
    fn camera_says(&self, pad: &mut Pad) -> Option<(u8, Vec<u8>)> {
        let wake = self.shared.v3.lock().as_ref().unwrap().notify().unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            // Only what wakes the transport gets out.
            let woken =
                async { tokio::time::timeout(Duration::from_millis(500), wake.notified()).await };
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build();
            if runtime.unwrap().block_on(woken).is_err() {
                return None;
            }
            let actions = on_jobs_done(&self.shared, &Config(self), self.now).unwrap();
            for (to, datagram) in actions.replies {
                assert_eq!(to.addr, Some(pad.addr));
                assert_eq!(datagram[3], eternal_wire::v3::SEALED_TYPE);
                for output in pad
                    .client
                    .handle_datagram(Duration::ZERO, &datagram, wall_us())
                {
                    if let ClientOutput::Deliver {
                        inner_type, body, ..
                    } = output
                    {
                        return Some((inner_type, body));
                    }
                }
            }
        }
        None
    }

    fn camera_way(&self, session_id: u32) -> Option<crate::camera::SendTo> {
        let v3 = self.shared.v3.lock();
        Some(v3.as_ref().unwrap().camera_way(session_id)?.1)
    }

    /// The question's number, once there is one.
    fn camera_wish(&self, pad: &mut Pad) -> u32 {
        use eternal_wire::camera::wire::{Wanted, WANTED};
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            // At first it hasn't looked yet whether a program wants one.
            let Some((kind, body)) = self.camera_says(pad) else {
                continue;
            };
            assert_eq!(kind, WANTED);
            let wish = Wanted::read(&body).unwrap().wish;
            if wish != 0 {
                return wish;
            }
        }
        panic!("no question");
    }
}

/// Both ways, sealed, once it wakes the transport by itself. A new session of
/// the same iPad goes on where the last one was.
#[test]
fn a_private_session_carries_the_camera() {
    use crate::camera::wishes::Status;
    use eternal_wire::camera::wire::{Doing, Side, State, STATE};
    let pc = Pc::new("camera");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    // Nobody is asked while the camera is switched off for everybody.
    crate::transport::follow_camera(&pc.shared);
    assert_eq!(pc.camera_says(&mut pad), None);

    let camera = crate::camera::Camera::start(true, |on| Ok(on.then_some(WantsCamera)));
    assert!(pc.shared.camera.set(camera.unwrap()).is_ok());
    let becomes = |status| {
        let end = Instant::now() + Duration::from_secs(20);
        while pc.shared.camera.get().unwrap().shown().status != status {
            assert!(Instant::now() < end, "never {status:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    crate::transport::follow_camera(&pc.shared);
    let wish = pc.camera_wish(&mut pad);
    let says = |pad: &mut Pad, doing| {
        let answer = State {
            wish,
            doing,
            side: Side::Front,
            epoch: 0,
            other: None,
        };
        let record = pad.client.seal(Duration::ZERO, STATE, &answer.write());
        pc.say(PeerId::udp(pad.addr), &record.unwrap());
    };
    says(&mut pad, Doing::NotNow);
    becomes(Status::Off);

    let mut again = pc.connect(5, 50_001, 77, &key).unwrap();
    assert_ne!(pad.live(), again.live());
    crate::transport::follow_camera(&pc.shared);
    assert_eq!(pc.camera_wish(&mut again), wish, "asked anew");
    becomes(Status::Off);
    says(&mut again, Doing::Asking);
    becomes(Status::Asking);

    pc.remove(Some(id(2)));
    crate::transport::follow_camera(&pc.shared);
    becomes(Status::NoDevice);
}

/// A program waits for the camera, and the iPad has a session that isn't
/// private, over Wi-Fi or the cable: neither side's words about the camera get
/// through.
#[test]
fn a_session_that_isnt_private_never_has_the_camera() {
    use crate::camera::wishes::Status;
    use eternal_wire::camera::wire::{Doing, Side, State, PIECE, SPARE, STATE};
    for (name, from) in [("open-wifi", wifi(5)), ("open-cable", cable())] {
        let pc = Pc::new(name);
        let camera = crate::camera::Camera::start(true, |on| Ok(on.then_some(WantsCamera)));
        assert!(pc.shared.camera.set(camera.unwrap()).is_ok());
        let answer = pc.hello_of(from, 2, 77, TOKEN, 0);
        assert_eq!(status(&answer), Some(HelloStatus::Ok));
        let session = pc.shared.session.lock().session_id().unwrap();
        let state = State {
            wish: 1,
            doing: Doing::On,
            side: Side::Front,
            epoch: 1,
            other: None,
        };
        let state = state.write();

        let status = || pc.shared.camera.get().unwrap().shown().status;
        let deadline = Instant::now() + Duration::from_secs(30);
        while status() != Status::NoDevice {
            assert!(Instant::now() < deadline, "no program waits");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Longer than the service waits before it says something again.
        let end = Instant::now() + Duration::from_secs(1);
        while Instant::now() < end {
            crate::transport::follow_camera(&pc.shared);
            assert!(pc.camera_way(session).is_none());
            for kind in PIECE..=SPARE {
                let body: &[u8] = if kind == STATE { &state } else { &[0; 40] };
                let mut datagram = vec![0x45, 0x4D, 2, kind, 0, 0, body.len() as u8, 0];
                datagram.extend(session.to_le_bytes());
                datagram.extend(9u32.to_le_bytes());
                datagram.extend(body);
                let said = on_datagram(&pc.shared, from, &datagram, &Config(&pc), pc.now);
                assert!(said.is_none_or(|actions| actions.replies.is_empty()));
            }
            let mut out = pc.tick();
            if let Some(actions) = on_jobs_done(&pc.shared, &Config(&pc), pc.now) {
                out.extend(actions.replies.into_iter().map(|(_, datagram)| datagram));
            }
            assert!(out.iter().all(|datagram| datagram[3] < PIECE), "{out:?}");
            assert_eq!(status(), Status::NoDevice);
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Nothing goes to a device once its session is over, and a new one has a way
/// of its own.
#[test]
fn the_cameras_way_ends_with_its_session() {
    let pc = Pc::new("camera-over");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    let first = pad.live().unwrap();
    let way = pc.camera_way(first).unwrap();
    way(0x61, b"one");
    assert_eq!(pc.camera_says(&mut pad), Some((0x61, b"one".to_vec())));

    let mut again = pc.connect(5, 50_001, 77, &key).unwrap();
    let second = again.live().unwrap();
    assert_ne!(first, second);
    assert!(pc.camera_way(first).is_none());
    way(0x61, b"two");
    assert_eq!(pc.camera_says(&mut again), None);
    pc.camera_way(second).unwrap()(0x61, b"three");
    assert_eq!(pc.camera_says(&mut again), Some((0x61, b"three".to_vec())));

    pc.remove(Some(id(2)));
    assert!(pc.camera_way(second).is_none());
}

/// An iPad's words about its microphone, sealed as it sends them.
#[cfg(any(windows, target_os = "linux"))]
fn from_mic(pad: &mut Pad, kind: u8, body: &[u8]) -> Vec<u8> {
    pad.client.seal(Duration::ZERO, kind, body).unwrap()
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn microphone_only_offered_on_negotiated_private_screen() {
    use crate::microphone::{follow, Status};
    use eternal_wire::microphone::{CAPABLE, OFFER};
    let pc = Pc::new("mic-private");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    pc.shared.microphone.pretend_ready();
    // An older app says nothing about a microphone.
    follow(&pc.shared);
    assert!(pc.shared.microphone.status().is_none());
    assert_eq!(pc.camera_says(&mut pad), None);
    // A prototype without the Stop count cannot follow a handover safely.
    let old = from_mic(&mut pad, CAPABLE, &[1]);
    pc.say(PeerId::udp(pad.addr), &old);
    follow(&pc.shared);
    assert_eq!(pc.camera_says(&mut pad), None);
    let can = from_mic(&mut pad, CAPABLE, &[2]);
    pc.say(PeerId::udp(pad.addr), &can);
    follow(&pc.shared);
    assert!(matches!(pc.shared.microphone.status(), Some(Status::Ready)));
    assert_eq!(
        pc.camera_says(&mut pad),
        Some((OFFER, vec![2, 1, 0, 0, 0, 0]))
    );
    pc.shared.microphone.set_paused(true);
    follow(&pc.shared);
    assert_eq!(
        pc.camera_says(&mut pad),
        Some((OFFER, vec![2, 0, 1, 0, 0, 0]))
    );
    // The next session says it for itself.
    let mut again = pc.connect(5, 50_001, 77, &key).unwrap();
    follow(&pc.shared);
    assert!(pc.shared.microphone.status().is_none());
    assert_eq!(pc.camera_says(&mut again), None);
    let can = from_mic(&mut again, CAPABLE, &[2]);
    pc.say(PeerId::udp(again.addr), &can);
    follow(&pc.shared);
    assert_eq!(
        pc.camera_says(&mut again),
        Some((OFFER, vec![2, 0, 1, 0, 0, 0]))
    );
    pc.remove(Some(id(2)));
    follow(&pc.shared);
    assert!(pc.shared.microphone.status().is_none());
}

#[cfg(target_os = "linux")]
mod microphone_linux;
