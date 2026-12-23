//! The PC as the app has it, with its settings, its pairings and a store on
//! disk: what pairs a device, for how long, and what ends it.

use super::*;
use crate::ipads::{now_s, Ipads};
use crate::pairing::{NewPairing, CODE_BUDGET, CODE_SHOWN};
use eternal_wire::v2::control::{Hello2, FEATURE_STANDBY_STATUS};
use eternal_wire::v3::wire::PAIR_REFUSED_SLOT_TAKEN;

const TOKEN: Id16 = [0x22; 16];
const NONE: Id16 = [0; 16];
const ADDRESS: &str = "10.0.0.1:9876";

struct Pc {
    shared: crate::control::SharedControl,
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
    fn locked(&self) -> bool {
        self.0.locked
    }
    fn identity_endpoints(&self) -> Option<(u16, Vec<[u8; 4]>)> {
        Some((9876, vec![[10, 0, 0, 1]]))
    }
}

impl Pc {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("em-pc-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shared = crate::control::SharedControl::new(0, 10_000_000);
        shared.pairing.lock().configure(true, TOKEN);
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

    fn hello_with(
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
    fn move_over(&self, from: PeerId, device_id: u64, slot: u8) -> ClientKey {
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
            }
        }
        for reply in self.tick() {
            pad.client.handle_datagram(Duration::ZERO, &reply, clock);
        }
        pad.live().map(|_| pad)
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

fn wifi(last: u8) -> PeerId {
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
    let pc = Pc::new("takeover");
    let key = pc.move_over(wifi(5), 77, 2);
    let bye = |session_id| {
        let bye = ControlMessage::Bye(ByeReason::Superseded);
        encode_control(session_id, 9, &bye)
    };
    let hear = |from, datagram: &[u8]| {
        on_datagram(&pc.shared, from, datagram, &Config(&pc), pc.now).unwrap_or_else(|| {
            let (header, message) = parse_control(datagram).unwrap();
            let len = datagram.len();
            handle_v2(
                &pc.shared,
                from,
                &header,
                message,
                len,
                &Config(&pc),
                pc.now,
            )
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
    let id = || pc.shared.session.lock().session_id().unwrap();

    let mut sealed = Vec::new();
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    let first = id();
    let kind = PacketType::Bye as u8;
    let body = &bye(first)[CONTROL_HEADER_SIZE..];
    let record = pad.client.seal(Duration::ZERO, kind, body).unwrap();
    sealed.push(told(&hear(PeerId::udp(pad.addr), &record)));
    let clock = wall_us();
    let mut out: VecDeque<_> = pad.client.connect(Duration::ZERO, key, clock).into();
    while let Some(output) = out.pop_front() {
        let ClientOutput::Send(datagram) = output else {
            continue;
        };
        let mut actions = hear(cable(), &datagram);
        pc.settle(&mut actions);
        for (_, reply) in &actions.replies {
            out.extend(pad.client.handle_datagram(Duration::ZERO, reply, clock));
        }
        if actions.new_target.is_some() {
            sealed.push(told(&actions));
        }
        assert!(!actions.client_lost);
    }
    assert_ne!(id(), first);
    pc.shared.session.lock().link_lost(cable().link);

    let hello = |nonce| {
        let ControlMessage::Hello2(base) = parsed(&hello(2, TOKEN)) else {
            unreachable!()
        };
        encode_control(
            0,
            1,
            &ControlMessage::Hello2(Hello2 {
                device_id: 78,
                client_nonce: nonce,
                ..base
            }),
        )
    };
    hear(wifi(6), &hello(1));
    let open = [bye(id()), hello(2)];
    let open = [(wifi(6), &open[0]), (cable(), &open[1])].map(|(from, d)| told(&hear(from, d)));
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

/// A PC that takes only sealed connections: a code that came unsealed is
/// used up, and pairs nobody after that.
#[test]
fn a_code_that_came_unsealed_is_used_up() {
    let pc = Pc::new("unsealed");
    take_older(&pc.shared, false);
    let code = pc.pairing.lock().code();
    let answer = pc.hello_of(wifi(5), 2, 77, NONE, code);
    assert_ne!(status(&answer), Some(HelloStatus::Ok));
    assert_ne!(pc.pairing.lock().code(), code);
    assert_eq!(pc.type_code(wifi(6), code, 6), Err(Refusal::Wrong));
    let next = pc.pairing.lock().code();
    assert!(
        pc.type_code(wifi(5), next, 2).is_ok(),
        "the one it shows now"
    );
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

/// Who isn't paired hears the same whether an iPad is connected or not, and
/// brings up the question on the PC only so many times a minute.
#[test]
fn a_stranger_asks_only_so_often_and_learns_nothing() {
    let mut pc = Pc::new("stranger");
    let key = pc.move_over(wifi(5), 77, 2);
    take_older(&pc.shared, false);
    let asks = |pc: &Pc| {
        let mut session = pc.shared.session.lock();
        let asks = session.asking_for_code(pc.now).is_some();
        session.dismiss_asking();
        asks
    };
    let without = pc.hello(wifi(6), 666, NONE, 0);
    assert!(asks(&pc));
    assert!(pc.connect(5, 50_000, 77, &key).is_some());
    let with = pc.hello(wifi(6), 666, NONE, 0);
    assert_eq!(status(&without), Some(HelloStatus::VersionUnsupported));
    assert_eq!(status(&with), status(&without));
    assert!(!asks(&pc), "no code does any good now");
    pc.shared.disconnect_ipad();
    pc.tick();

    let privately = |pc: &Pc, from, seed| {
        pc.say(
            from,
            &CodeClient::new(1, "0.4.0", &mut SeededRandom::new(seed)).ask(),
        );
    };
    let mut shown = 0;
    for seed in 0..20 {
        pc.hello(wifi(7), 666, NONE, 0);
        shown += u32::from(asks(&pc));
        privately(&pc, wifi(7), seed);
        shown += u32::from(asks(&pc));
    }
    assert_eq!(shown, 5);
    privately(&pc, wifi(8), 1);
    assert!(asks(&pc), "another address");
    pc.now += Duration::from_secs(61);
    privately(&pc, wifi(7), 100);
    assert!(asks(&pc));
    for last in 10..=250 {
        privately(&pc, wifi(last), 1);
    }
    asks(&pc);
    privately(&pc, wifi(251), 1);
    assert!(asks(&pc), "however many others asked");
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
        let mut list = Ipads::open(path.clone(), false, now);
        list.beside_the_keys(&keys);
        list.keys_opened(paired);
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
        let mut list = Ipads::open(path.clone(), true, now);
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
