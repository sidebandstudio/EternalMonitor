use super::*;
use crate::v3::wire::RecordState;
use crate::v3::SeededRandom;
use std::collections::HashMap;

const HOST: Id16 = [0xB0; 16];
const SLOT: Id16 = [0x5A; 16];
const T0: Duration = Duration::from_secs(100);
const ADDR: u32 = 1;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn unhex_vec(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// The slot's active record, if any, and statuses by `dev_id`.
#[derive(Default)]
struct Creds {
    active: Option<(Id16, Key32)>,
    statuses: HashMap<Id16, SlotStatus>,
}

impl PairCredentials for Creds {
    fn active_in_slot(&self, slot_id: &Id16) -> Option<(Id16, Zeroizing<Key32>)> {
        assert_eq!(*slot_id, SLOT);
        self.active.map(|(id, k)| (id, Zeroizing::new(k)))
    }
    fn slot_status(&self, dev_id: &Id16) -> SlotStatus {
        self.statuses.get(dev_id).cloned().unwrap_or_default()
    }
}

fn host() -> PairingHost<u32> {
    host_with(CookieMode::UnderLoad)
}

/// With cookies `Off`, for the budgets beneath the cookie.
fn host_with(cookies: CookieMode) -> PairingHost<u32> {
    PairingHost::new(
        PairingConfig {
            cookies,
            ..PairingConfig::default()
        },
        HOST,
        "0.4.0",
        "Test PC",
        Box::new(SeededRandom::new(1)),
    )
}

fn addr() -> SocketAddr {
    SocketAddr::from(([192, 168, 1, 5], 47_700))
}

fn client(qr: &QrPayload, seed: u64) -> PairingClient {
    PairingClient::start(
        qr,
        &SLOT,
        "0.4.0",
        &PairHello {
            device_name: "Test iPad".into(),
            rights: 0xFF,
        },
        50_000,
        &mut SeededRandom::new(seed),
    )
    .unwrap()
}

fn sends<A: Clone>(out: &[PairOutput<A>]) -> Vec<Vec<u8>> {
    out.iter()
        .filter_map(|o| match o {
            PairOutput::Send { datagram, .. } => Some(datagram.clone()),
            _ => None,
        })
        .collect()
}

fn store_of<A>(out: Vec<PairOutput<A>>) -> Option<PendingPairing> {
    out.into_iter().find_map(|o| match o {
        PairOutput::Store(p) => Some(p),
        _ => None,
    })
}

/// Pairing up to the host's message 2, read by the iPad.
fn to_msg2(host: &mut PairingHost<u32>, qr: &QrPayload, creds: &Creds) -> PairingClient {
    let mut ipad = client(qr, 7);
    let msg2 = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), creds));
    assert_eq!(msg2.len(), 1);
    ipad.read_msg2(&msg2[0]).unwrap();
    ipad
}

#[test]
fn a_qr_round_trips_and_ignores_later_fields() {
    let qr = QrPayload {
        addr: addr(),
        host_id: HOST,
        nonce_r: [0x0F; 16],
        secret: Zeroizing::new([0xA1; 32]),
        host_version: "0.4.0".into(),
        v2_token: None,
    };
    let text = qr.encode();
    assert_eq!(
        *text,
        format!(
            "eternaldisplay://192.168.1.5:47700?v=3&h={}&n={}&s={}&hv=0.4.0",
            "b0".repeat(16),
            "0f".repeat(16),
            "a1".repeat(32)
        )
    );
    assert_eq!(QrPayload::parse(&text).unwrap(), qr);
    let later = format!("{}&x=1", *text);
    assert_eq!(QrPayload::parse(&later).unwrap(), qr, "a later field");
    let v6 = QrPayload {
        addr: "[fd7a:115c:a1e0::1]:47700".parse().unwrap(),
        ..qr.clone()
    };
    assert_eq!(QrPayload::parse(&v6.encode()).unwrap(), v6);
    let both = QrPayload {
        v2_token: Some([0x5E; 16]),
        ..qr.clone()
    };
    let shown = both.encode();
    assert!(shown.starts_with(&format!(
        "eternaldisplay://192.168.1.5:47700?t={}&v=3&h=",
        "5e".repeat(16)
    )));
    assert_eq!(QrPayload::parse(&shown).unwrap(), both);
    assert!(QrPayload::parse(&shown.replace("t=5e", "t=5E")).is_err());

    for bad in [
        text.replace("eternaldisplay://", "eternaldisplay:/"),
        text.replace("v=3", "v=2"),
        text.replace("&hv=0.4.0", ""),
        text.replace("&hv=0.4.0", "&hv=0.4 0"),
        text.replace(&"a1".repeat(32), &"A1".repeat(32)),
        text.replace(&"a1".repeat(32), &"a1".repeat(31)),
        text.replace(":47700", ":0"),
        text.replace(":47700", ":047700"),
        text.replace("v=3&h=", "h=").replace("&n=", "&v=3&n="),
    ] {
        assert!(QrPayload::parse(&bad).is_err(), "{bad}");
    }
    assert!(
        !format!("{qr:?}").contains("a1a1"),
        "Debug leaves the secret out"
    );
}

#[test]
fn hkdf_and_hmac_match_their_rfc_vectors() {
    // RFC 5869, test case 1 (the first 32 bytes of its 42).
    let okm = hkdf32(
        &unhex_vec("000102030405060708090a0b0c"),
        &[0x0b; 22],
        &unhex_vec("f0f1f2f3f4f5f6f7f8f9"),
    );
    assert_eq!(
        okm.to_vec(),
        unhex_vec("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf")
    );
    // RFC 4231, test case 2.
    assert_eq!(
        hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"]).to_vec(),
        unhex_vec("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
    );
}

/// Our own vectors, for the Swift side to match: `ctx`, the PSK, the MACs,
/// the payloads and the confirm body, from fixed inputs. The PSK and MAC
/// values were computed independently with Python's `hashlib` and `hmac`.
#[test]
fn pairing_vectors() {
    let ctx = pairing_ctx(
        PairMethod::Qr,
        "0.4.0",
        "0.4.1",
        &SLOT,
        &HOST,
        &[0x11; 16],
        &[0x22; 16],
    );
    let mut expected = vec![25u8];
    expected.extend_from_slice(b"EternalMonitor pairing v1");
    expected.extend_from_slice(&[1, 3, 5]);
    expected.extend_from_slice(b"0.4.0");
    expected.push(5);
    expected.extend_from_slice(b"0.4.1");
    expected.push(2);
    expected.extend_from_slice(b"qr");
    expected.push(21);
    expected.extend_from_slice(b"ipad:");
    expected.extend_from_slice(&SLOT);
    expected.push(21);
    expected.extend_from_slice(b"host:");
    expected.extend_from_slice(&HOST);
    expected.push(16);
    expected.extend_from_slice(&[0x11; 16]);
    expected.push(16);
    expected.extend_from_slice(&[0x22; 16]);
    assert_eq!(ctx, expected);

    let psk = qr_psk(&[0xA1; 32], &ctx);
    let info = ring::digest::digest(&ring::digest::SHA256, &ctx);
    assert_eq!(*psk, *hkdf32(b"EM v3 qr psk", &[0xA1; 32], info.as_ref()));
    assert_eq!(
        hex(&*psk),
        "86219fb26a592317e9c6f2a901316643c76fd1034b6b751fdb4f840549ef0b2c"
    );
    let h = [0x33; 32];
    assert_eq!(
        hex(&confirm_mac(&[0x44; 32], &h)),
        hex(&hmac(&[0x44; 32], &[b"confirm", &h]))
    );
    assert_eq!(
        hex(&confirm_mac(&[0x44; 32], &h)),
        "e00ee1ec1c790c614e5d143c1b8737f4b3a3937bb66957950b34b3b3bd404a33"
    );
    assert_eq!(
        hex(&replace_mac(&[0x55; 32], &h)),
        "ed8cb01227eea51df0dcb41d311a2622039823978c25af3c4f4f6a432b3b4fbc"
    );

    let accept = PairAccept {
        session_id: 0x0102_0304,
        dev_id: [0x66; 16],
        k_new: Zeroizing::new([0x77; 32]),
        host_name: "PC".into(),
        rights: 0b101,
    };
    let mut expected = vec![0x04, 0x03, 0x02, 0x01];
    expected.extend_from_slice(&[0x66; 16]);
    expected.extend_from_slice(&[0x77; 32]);
    expected.extend_from_slice(&[2, b'P', b'C', 0b101]);
    assert_eq!(*accept.encode(), expected);
    assert_eq!(PairAccept::parse(&expected).unwrap(), accept);

    let confirm = PairMessage::Confirm {
        confirm_mac: [0x88; 32],
        replace: Some(([0x99; 16], [0xAA; 32])),
    };
    let body = confirm.encode_body();
    let mut expected = vec![0x88; 32];
    expected.push(1);
    expected.extend_from_slice(&[0x99; 16]);
    expected.extend_from_slice(&[0xAA; 32]);
    assert_eq!(body, expected);
    assert_eq!(
        PairMessage::parse(INNER_PAIR_CONFIRM_FOR_TESTS, &body).unwrap(),
        Some(confirm)
    );
}

const INNER_PAIR_CONFIRM_FOR_TESTS: u8 = wire::INNER_PAIR_CONFIRM;

#[test]
fn an_ipad_pairs_and_the_host_stores_second() {
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut creds = Creds::default();
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    let offered = ipad.read_msg2(&[]).err();
    assert!(offered.is_some(), "a second message 2 is refused");

    // The iPad stored K_new; it confirms.
    let confirm = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(T0 + ms(10), &ADDR, &confirm, &creds))
        .expect("the host writes the record now");
    assert_eq!(pending.slot_id, SLOT);
    assert_eq!(pending.replaces, None);
    assert_eq!(pending.device_name, "Test iPad");
    // It asked for every right, and got those this host gives.
    let rights = RIGHT_SCREEN | RIGHT_CONTROLS | RIGHT_CAMERA;
    assert_eq!(pending.rights, rights);
    assert_eq!(ipad.accept.as_ref().unwrap().rights, rights);
    assert!(host.is_open(), "S isn't used up until the write");

    // Only after the write: PairDone with the slot status.
    let status = SlotStatus {
        held: vec![(pending.dev_id, RecordState::Pending)],
        tombstones: vec![],
    };
    creds.statuses.insert(pending.dev_id, status.clone());
    let out = host.stored(T0 + ms(20), &pending.dev_id, StoreResult::Stored, &creds);
    assert!(out
        .iter()
        .any(|o| matches!(o, PairOutput::Paired { dev_id, .. } if *dev_id == pending.dev_id)));
    let done = sends(&out);
    assert_eq!(done.len(), 1);
    assert_eq!(
        ipad.handle_record(&done[0]),
        Some(PairResult::Done(status.clone()))
    );
    assert!(!host.is_open(), "S is used up");

    // A retried confirm gets the same answer, sealed again.
    let retry = ipad.confirm(None).unwrap();
    let again = sends(&host.handle_datagram(T0 + ms(100), &ADDR, &retry, &creds));
    assert_eq!(again.len(), 1);
    assert_ne!(again[0], done[0], "a fresh record");
    assert_eq!(
        ipad.handle_record(&again[0]),
        Some(PairResult::Done(status))
    );
    // ... at most every 50 ms.
    let retry = ipad.confirm(None).unwrap();
    assert!(sends(&host.handle_datagram(T0 + ms(120), &ADDR, &retry, &creds)).is_empty());

    // The key the iPad got is the one the host stores.
    let accept = ipad.accept.as_ref().unwrap();
    assert_eq!(accept.dev_id, pending.dev_id);
    assert_eq!(*accept.k_new, **pending.key);
}

/// The key in use in a slot gives way only to a pairing that proves that key.
/// Any other hears that the slot is taken, nothing is written, and the same
/// QR pairs it in a slot of its own.
#[test]
fn a_slot_in_use_needs_the_proof_of_its_key() {
    let old = ClientKey {
        dev_id: [0x11; 16],
        k_dev: [0x12; 32],
    };
    let forged = ClientKey {
        dev_id: old.dev_id,
        k_dev: [0x13; 32],
    };
    let active = Some((old.dev_id, old.k_dev));
    let another = Some(([0x21; 16], [0x22; 32]));
    /// The slot's active record, the proof sent, and the `replaces` expected.
    type Case = (
        Option<(Id16, Key32)>,
        Option<ClientKey>,
        Result<Option<Id16>, ()>,
    );
    let cases: [Case; 5] = [
        (active, Some(old.clone()), Ok(Some(old.dev_id))),
        (active, Some(forged), Err(())),
        (active, None, Err(())),
        (another, Some(old.clone()), Err(())),
        // Nothing to replace.
        (None, Some(old), Ok(None)),
    ];
    for (active, proof, expected) in cases {
        let mut host = host();
        let qr = host.open(T0, addr());
        let creds = Creds {
            active,
            ..Creds::default()
        };
        let mut ipad = to_msg2(&mut host, &qr, &creds);
        let confirm = ipad.confirm(proof.as_ref()).unwrap();
        let out = host.handle_datagram(T0, &ADDR, &confirm, &creds);
        let Ok(replaces) = expected else {
            assert!(out.iter().all(|out| !matches!(out, PairOutput::Store(_))));
            let taken = PairResult::Refused(PAIR_REFUSED_SLOT_TAKEN);
            assert_eq!(ipad.handle_record(&sends(&out)[0]), Some(taken));
            let free = Creds::default();
            let again = host.handle_datagram(T0, &ADDR, client(&qr, 9).msg1(), &free);
            assert!(!again.is_empty(), "the QR is still good");
            continue;
        };
        assert_eq!(store_of(out).unwrap().replaces, replaces);
    }
}

#[test]
fn only_the_qr_s_secret_pairs_and_only_while_it_lasts() {
    let creds = Creds::default();
    // Another QR's secret: no answer.
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut other = qr.clone();
    other.secret = Zeroizing::new([0x01; 32]);
    assert!(host
        .handle_datagram(T0, &ADDR, client(&other, 1).msg1(), &creds)
        .is_empty());
    // A changed host version (part of ctx): no answer.
    let mut other = qr.clone();
    other.host_version = "0.4.9".into();
    assert!(host
        .handle_datagram(T0, &ADDR, client(&other, 2).msg1(), &creds)
        .is_empty());
    // A changed iPad version on the wire: no answer.
    let ipad = client(&qr, 3);
    let mut msg1 = ipad.msg1().to_vec();
    let at = wire::MSG1_EXTENSION_OFFSET + 4 + 32 + 1;
    msg1[at] = b'9';
    assert!(host.handle_datagram(T0, &ADDR, &msg1, &creds).is_empty());

    // A newer QR: the old one stops working.
    let old = qr.clone();
    let _new = host.open(T0 + ms(10), addr());
    assert!(host
        .handle_datagram(T0 + ms(20), &ADDR, client(&old, 4).msg1(), &creds)
        .is_empty());

    // Past 10 minutes: refused even before the window is polled shut.
    let mut host = self::host();
    let qr = host.open(T0, addr());
    assert!(host
        .handle_datagram(T0 + QR_LIFETIME, &ADDR, client(&qr, 12).msg1(), &creds)
        .is_empty());
    let mut host = self::host();
    let qr = host.open(T0, addr());
    host.poll(T0 + QR_LIFETIME);
    assert!(!host.is_open());
    assert!(host
        .handle_datagram(T0 + QR_LIFETIME, &ADDR, client(&qr, 5).msg1(), &creds)
        .is_empty());
    // Closed by the host.
    let qr = host.open(T0 + QR_LIFETIME, addr());
    host.close();
    assert!(host
        .handle_datagram(T0 + QR_LIFETIME, &ADDR, client(&qr, 6).msg1(), &creds)
        .is_empty());
}

#[test]
fn message_1_retries_get_the_same_message_2_and_reads_are_budgeted() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let ipad = client(&qr, 7);
    let first = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
    assert_eq!(first.len(), 1);
    assert!(sends(&host.handle_datagram(T0 + ms(50), &ADDR, ipad.msg1(), &creds)).is_empty());
    let again = sends(&host.handle_datagram(T0 + ms(150), &ADDR, ipad.msg1(), &creds));
    assert_eq!(again, first, "the same message 2");

    // Forged message 1s: 20 reads a second from one source, then nothing
    // more from it is read without a cookie, only a cookie reply. With the
    // cookie (only the QR's holder can open it), the iPad is read.
    let mut host = self::host();
    let qr = host.open(T0, addr());
    let mut forged = qr.clone();
    forged.secret = Zeroizing::new([0x02; 32]);
    let forged = client(&forged, 8);
    for _ in 0..60 {
        host.handle_datagram(T0, &ADDR, forged.msg1(), &creds);
    }
    let mut ipad = client(&qr, 10);
    let out = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
    assert!(out.len() == 1 && cookie::is_reply(&out[0]));
    let msg1 = ipad.handle_cookie(&out[0]).unwrap();
    let out = sends(&host.handle_datagram(T0, &ADDR, &msg1, &creds));
    assert_eq!(wire::classify(&out[0]), V3Kind::Handshake2);
    host.close();
    let qr = host.open(T0, addr());
    assert_eq!(
        sends(&host.handle_datagram(
            T0 + Duration::from_secs(1),
            &ADDR,
            client(&qr, 9).msg1(),
            &creds
        ))
        .len(),
        1,
        "the next second reads again"
    );
}

#[test]
fn a_store_that_fails_waits_for_the_next_confirm_and_too_many_refuses() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    let confirm = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).unwrap();
    // Retries while the write runs write nothing more.
    let retry = ipad.confirm(None).unwrap();
    assert!(host
        .handle_datagram(T0 + ms(5), &ADDR, &retry, &creds)
        .is_empty());
    // It fails: nothing is sent, and the next confirm writes again.
    assert!(host
        .stored(T0 + ms(10), &pending.dev_id, StoreResult::Failed, &creds)
        .is_empty());
    let retry = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(T0 + ms(20), &ADDR, &retry, &creds)).unwrap();
    // Too many: a terminal refusal.
    let refused = sends(&host.stored(T0 + ms(30), &pending.dev_id, StoreResult::TooMany, &creds));
    assert_eq!(
        ipad.handle_record(&refused[0]),
        Some(PairResult::Refused(PAIR_REFUSED_TOO_MANY))
    );
    assert!(host.is_open(), "nothing stored: the QR still works");
}

#[test]
fn an_abort_ends_the_pairing_and_nothing_is_stored() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    let abort = ipad.abort().unwrap();
    assert!(host.handle_datagram(T0, &ADDR, &abort, &creds).is_empty());
    assert_eq!(host.session_id(), None);
    // A late confirm finds nothing.
    let confirm = ipad.confirm(None).unwrap();
    assert!(store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).is_none());
}

#[test]
fn records_must_authenticate_and_never_replay() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    let confirm = ipad.confirm(None).unwrap();
    let mut flipped = confirm.clone();
    let last = flipped.len() - 1;
    flipped[last] ^= 1;
    assert!(host.handle_datagram(T0, &ADDR, &flipped, &creds).is_empty());
    assert!(store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).is_some());
    assert!(
        host.handle_datagram(T0, &ADDR, &confirm, &creds).is_empty(),
        "a replay"
    );

    // A confirm whose MAC is for another key stores nothing.
    let mut host = self::host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    if let Some(accept) = ipad.accept.as_mut() {
        accept.k_new = Zeroizing::new([0x01; 32]);
    }
    let confirm = ipad.confirm(None).unwrap();
    assert!(store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).is_none());
}

#[test]
fn an_unconfirmed_pairing_ends_after_its_lifetime() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    host.poll(T0 + Duration::from_secs(5));
    assert_eq!(host.session_id(), None);
    let confirm = ipad.confirm(None).unwrap();
    assert!(host
        .handle_datagram(T0 + Duration::from_secs(5), &ADDR, &confirm, &creds)
        .is_empty());
}

#[test]
fn one_pairing_at_a_time_while_one_is_being_stored() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    let confirm = ipad.confirm(None).unwrap();
    assert!(store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).is_some());
    let session = host.session_id();
    assert!(host
        .handle_datagram(T0, &ADDR, client(&qr, 11).msg1(), &creds)
        .is_empty());
    assert_eq!(host.session_id(), session);
    // A newer QR doesn't end the pairing being stored either.
    host.open(T0 + ms(1), addr());
    assert_eq!(host.session_id(), session);
}

#[test]
fn a_replayed_message_1_never_displaces_a_pairing() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    // An earlier attempt under this QR, never confirmed; its message 1 is
    // captured.
    let earlier = client(&qr, 31);
    let captured = earlier.msg1().to_vec();
    assert_eq!(
        sends(&host.handle_datagram(T0, &ADDR, &captured, &creds)).len(),
        1
    );
    host.poll(T0 + Duration::from_secs(5));
    assert_eq!(host.session_id(), None);

    // The real iPad's pairing is waiting for its confirm.
    let mut ipad = client(&qr, 32);
    let at = T0 + Duration::from_secs(6);
    let msg2 = sends(&host.handle_datagram(at, &ADDR, ipad.msg1(), &creds));
    ipad.read_msg2(&msg2[0]).unwrap();
    let session = host.session_id();

    // The replay answers nothing and changes nothing; nor does a new
    // message 1, even a genuine one.
    assert!(host
        .handle_datagram(at + ms(10), &2, &captured, &creds)
        .is_empty());
    assert!(host
        .handle_datagram(at + ms(15), &2, client(&qr, 35).msg1(), &creds)
        .is_empty());
    assert_eq!(host.session_id(), session);
    let confirm = ipad.confirm(None).unwrap();
    assert!(store_of(host.handle_datagram(at + ms(20), &ADDR, &confirm, &creds)).is_some());

    // Nor once that pairing is over.
    let mut host = self::host();
    let qr = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &qr, &creds);
    let captured = ipad.msg1().to_vec();
    let abort = ipad.abort().unwrap();
    host.handle_datagram(T0, &ADDR, &abort, &creds);
    assert_eq!(host.session_id(), None);
    assert!(
        host.handle_datagram(T0 + ms(10), &2, &captured, &creds)
            .is_empty(),
        "the same message 1 starts nothing again"
    );
    assert_eq!(host.session_id(), None);
}

#[test]
fn a_confirm_after_the_qr_expired_is_refused_but_an_authorized_write_completes() {
    let creds = Creds::default();
    let late = T0 + QR_LIFETIME - Duration::from_secs(1);
    // Message 2 just before expiry, the confirm just after: no write.
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut ipad = client(&qr, 7);
    let msg2 = sends(&host.handle_datagram(late, &ADDR, ipad.msg1(), &creds));
    ipad.read_msg2(&msg2[0]).unwrap();
    let confirm = ipad.confirm(None).unwrap();
    let after = T0 + QR_LIFETIME + ms(100);
    assert!(store_of(host.handle_datagram(after, &ADDR, &confirm, &creds)).is_none());
    assert_eq!(host.session_id(), None);

    // Confirmed before expiry: the write completes after it, even a retry
    // of a write that failed.
    let mut host = self::host();
    let qr = host.open(T0, addr());
    let mut ipad = client(&qr, 8);
    let msg2 = sends(&host.handle_datagram(late, &ADDR, ipad.msg1(), &creds));
    ipad.read_msg2(&msg2[0]).unwrap();
    let confirm = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(late + ms(500), &ADDR, &confirm, &creds)).unwrap();
    host.stored(after, &pending.dev_id, StoreResult::Failed, &creds);
    let retry = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(after + ms(50), &ADDR, &retry, &creds))
        .expect("authorized before expiry");
    let done = sends(&host.stored(after + ms(60), &pending.dev_id, StoreResult::Stored, &creds));
    assert!(matches!(
        ipad.handle_record(&done[0]),
        Some(PairResult::Done(_))
    ));
}

#[test]
fn an_older_write_never_uses_up_a_newer_qr() {
    let creds = Creds::default();
    let mut host = host();
    let first = host.open(T0, addr());
    let mut ipad = to_msg2(&mut host, &first, &creds);
    let confirm = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).unwrap();
    // A new QR while the first write runs.
    let second = host.open(T0 + ms(10), addr());
    let done = sends(&host.stored(T0 + ms(20), &pending.dev_id, StoreResult::Stored, &creds));
    assert!(matches!(
        ipad.handle_record(&done[0]),
        Some(PairResult::Done(_))
    ));
    assert!(host.is_open(), "the newer QR stays");

    // And it pairs.
    let mut other = client(&second, 33);
    let msg2 = sends(&host.handle_datagram(T0 + ms(30), &ADDR, other.msg1(), &creds));
    other.read_msg2(&msg2[0]).unwrap();
    let confirm = other.confirm(None).unwrap();
    assert!(store_of(host.handle_datagram(T0 + ms(40), &ADDR, &confirm, &creds)).is_some());
    // The first QR stopped working when the second opened.
    assert!(host
        .handle_datagram(T0 + ms(50), &ADDR, client(&first, 34).msg1(), &creds)
        .is_empty());
}

/// `hex` for the vectors above.
fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    push_hex(&mut out, bytes);
    out
}

/// What answers the iPad's message 1 once any cookie round trip is done: a
/// message 2, or nothing.
fn pair_msg2(
    host: &mut PairingHost<u32>,
    at: Duration,
    ipad: &mut PairingClient,
    creds: &Creds,
) -> Option<Vec<u8>> {
    let mut out = sends(&host.handle_datagram(at, &ADDR, ipad.msg1(), creds));
    if let [reply] = &out[..] {
        if let Some(msg1) = ipad.handle_cookie(reply) {
            out = sends(&host.handle_datagram(at, &ADDR, &msg1, creds));
        }
    }
    out.into_iter()
        .find(|d| wire::classify(d) == V3Kind::Handshake2)
}

#[test]
fn one_sender_flooding_junk_never_blocks_a_pairing_from_another() {
    for cookies in [CookieMode::Off, CookieMode::UnderLoad] {
        one_sender_flooding(cookies);
    }
}

fn one_sender_flooding(cookies: CookieMode) {
    let creds = Creds::default();
    let mut host = host_with(cookies);
    let qr = host.open(T0, addr());
    let mut forged = qr.clone();
    forged.secret = Zeroizing::new([0x03; 32]);
    let junk = client(&forged, 40).msg1().to_vec();
    // A thousand a second from one LAN address, with no QR, for two seconds.
    let mut answered = 0;
    let mut ipad = client(&qr, 41);
    for step in 0..2_000u64 {
        let at = T0 + Duration::from_millis(step);
        host.handle_datagram(at, &2, &junk, &creds);
        // The real iPad retries every 250 ms, well into each second's
        // flood.
        if step % 250 == 125 {
            answered += usize::from(pair_msg2(&mut host, at, &mut ipad, &creds).is_some());
        }
    }
    assert!(
        answered >= 1,
        "the genuine iPad got its message 2: {cookies:?}"
    );
    if cookies != CookieMode::Off {
        assert!(host.cookie_replies() > 0);
    }
}

/// Many senders, each inside its own limit, burst junk right before each of
/// the genuine iPad's retries: it still gets its message 2. (No host-wide
/// limit before authentication can be used up.)
#[test]
fn a_genuine_pairing_gets_message_2_behind_many_senders() {
    for cookies in [CookieMode::Off, CookieMode::UnderLoad] {
        behind_many_senders(cookies);
    }
}

fn behind_many_senders(cookies: CookieMode) {
    let creds = Creds::default();
    let mut host = host_with(cookies);
    let qr = host.open(T0, addr());
    let mut forged = qr.clone();
    forged.secret = Zeroizing::new([0x04; 32]);
    let junk = client(&forged, 42).msg1().to_vec();
    let mut ipad = client(&qr, 43);
    let mut answered = 0;
    for retry in 0..8u64 {
        let at = T0 + Duration::from_millis(250 * retry);
        for source in 0..200u32 {
            for _ in 0..20 {
                host.handle_datagram(at, &(100 + source), &junk, &creds);
            }
        }
        answered += usize::from(pair_msg2(&mut host, at, &mut ipad, &creds).is_some());
    }
    // Every retry, the first included. (More senders than the source
    // table holds is left to the cookie: they're load.)
    assert_eq!(
        answered, 8,
        "message 2 on {answered} of 8 retries: {cookies:?}"
    );
    assert_eq!(host.cookie_replies() > 0, cookies != CookieMode::Off);
}

#[test]
fn under_load_a_pairing_message_1_gets_only_a_cookie_reply_and_pairs_through_it() {
    let creds = Creds::default();
    let mut host = host_with(CookieMode::Always);
    let qr = host.open(T0, addr());
    let mut ipad = client(&qr, 50);
    let out = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
    let [reply] = &out[..] else {
        panic!("one reply")
    };
    assert!(cookie::is_reply(reply));
    assert!(reply.len() < ipad.msg1().len());
    assert!(!host.in_flight(T0), "no pairing started");
    // It reads nothing and remembers nothing: the same message 1 gets the
    // same treatment, and with the cookie it pairs.
    let msg1 = ipad.handle_cookie(reply).expect("the iPad opens it");
    assert!(
        ipad.handle_cookie(reply).is_none(),
        "a copy sends nothing more"
    );
    assert_eq!(ipad.msg1(), &msg1[..], "retries carry the cookie");
    let msg2 = sends(&host.handle_datagram(T0 + ms(1), &ADDR, &msg1, &creds));
    assert_eq!(msg2.len(), 1);
    ipad.read_msg2(&msg2[0]).unwrap();
    let confirm = ipad.confirm(None).unwrap();
    let pending = store_of(host.handle_datagram(T0 + ms(2), &ADDR, &confirm, &creds));
    assert!(pending.is_some(), "stored after the confirm");
    // A retry of message 1 without the cookie, from anywhere: a cookie
    // reply, never message 2 again.
    let plain = client(&qr, 50);
    let out = sends(&host.handle_datagram(T0 + ms(300), &9, plain.msg1(), &creds));
    assert!(out.len() == 1 && cookie::is_reply(&out[0]));
    assert_eq!(host.cookie_replies(), 2);
}

#[test]
fn only_the_qr_holder_can_open_a_pairing_cookie_reply() {
    let creds = Creds::default();
    let mut host = host_with(CookieMode::Always);
    let qr = host.open(T0, addr());
    let mut forged = qr.clone();
    forged.secret = Zeroizing::new([0x05; 32]);
    let mut guess = client(&forged, 51);
    let out = sends(&host.handle_datagram(T0, &ADDR, guess.msg1(), &creds));
    assert_eq!(out.len(), 1, "a reply: the host can't tell before the PSK");
    assert!(guess.handle_cookie(&out[0]).is_none());
    // Nor can another iPad that scanned the same QR (its own nonce_i).
    let mut ipad = client(&qr, 52);
    let mine = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
    let mut other = client(&qr, 53);
    assert!(other.handle_cookie(&mine[0]).is_none());
    assert!(ipad.handle_cookie(&out[0]).is_none(), "not its message 1");
    assert!(ipad.handle_cookie(&mine[0]).is_some());
    // And nothing pairs without a window.
    host.close();
    assert!(host
        .handle_datagram(T0, &ADDR, ipad.msg1(), &creds)
        .is_empty());
}

#[test]
fn pairing_load_turns_on_with_arrivals_and_off_after_them() {
    let creds = Creds::default();
    let mut host = host();
    let qr = host.open(T0, addr());
    let mut forged = qr.clone();
    forged.secret = Zeroizing::new([0x06; 32]);
    let junk = client(&forged, 54).msg1().to_vec();
    assert!(!host.under_load(T0));
    for i in 0..400u32 {
        host.handle_datagram(T0, &(1000 + i), &junk, &creds);
    }
    assert!(host.under_load(T0));
    assert!(host.under_load(T0 + ms(1500)));
    assert!(!host.under_load(T0 + Duration::from_secs(2)));
    // A phase-1 style iPad that ignores cookies pairs once it's over.
    let ipad = client(&qr, 55);
    let out = sends(&host.handle_datagram(T0 + Duration::from_secs(2), &ADDR, ipad.msg1(), &creds));
    assert_eq!(wire::classify(&out[0]), V3Kind::Handshake2);
}

/// Spoofed replays of the iPad's pairing message 1, ten a second, far below
/// the load threshold: they get only cookie replies, and every retry of the
/// iPad gets message 2, whether its own copy or a spoofed one came first.
#[test]
fn low_rate_spoofed_replays_never_take_the_ipads_message_2_resends() {
    for spoofer_first in [false, true] {
        let creds = Creds::default();
        let mut host = host();
        let qr = host.open(T0, addr());
        let mut ipad = client(&qr, 77);
        let first = if spoofer_first { 999 } else { ADDR };
        // The first message 2 is lost.
        assert_eq!(
            sends(&host.handle_datagram(T0, &first, ipad.msg1(), &creds)).len(),
            1
        );
        let mut received = 0;
        for tick in 1..41u64 {
            let at = T0 + ms(tick * 50);
            if tick % 2 == 0 {
                let out = sends(&host.handle_datagram(at, &998, ipad.msg1(), &creds));
                assert!(
                    out.len() == 1 && cookie::is_reply(&out[0]),
                    "a cookie reply only"
                );
            }
            if tick % 5 == 0 {
                let msg1 = ipad.msg1().to_vec();
                for d in sends(&host.handle_datagram(at + ms(1), &ADDR, &msg1, &creds)) {
                    if let Some(again) = ipad.handle_cookie(&d) {
                        // At once, with the cookie.
                        let out = sends(&host.handle_datagram(at + ms(1), &ADDR, &again, &creds));
                        received += out.len();
                    } else {
                        assert_eq!(wire::classify(&d), V3Kind::Handshake2);
                        received += 1;
                    }
                }
            }
            assert!(!host.under_load(at));
        }
        assert_eq!(received, 8, "every retry; spoofer first: {spoofer_first}");
    }
}

/// Junk pairing message 1s from another port on the iPad's IP, past the
/// IP's read limit, never keep the iPad's own from being read: it gets a
/// cookie reply and is read on its address's own lane.
#[test]
fn another_port_on_the_ipads_ip_never_uses_up_its_pairing_reads() {
    let creds = Creds::default();
    let mut host: PairingHost<SocketAddr> = PairingHost::new(
        PairingConfig::default(),
        HOST,
        "0.4.0",
        "Test PC",
        Box::new(SeededRandom::new(1)),
    );
    let qr = host.open(T0, addr());
    let mut forged = qr.clone();
    forged.secret = Zeroizing::new([0x07; 32]);
    let junk = client(&forged, 60).msg1().to_vec();
    let old_port: SocketAddr = "192.0.2.1:40000".parse().unwrap();
    let ipad_addr: SocketAddr = "192.0.2.1:40001".parse().unwrap();
    for _ in 0..25 {
        host.handle_datagram(T0, &old_port, &junk, &creds);
    }
    let mut ipad = client(&qr, 61);
    let out = sends(&host.handle_datagram(T0, &ipad_addr, ipad.msg1(), &creds));
    assert!(
        out.len() == 1 && cookie::is_reply(&out[0]),
        "the IP's limit: a cookie"
    );
    let msg1 = ipad.handle_cookie(&out[0]).unwrap();
    let out = sends(&host.handle_datagram(T0, &ipad_addr, &msg1, &creds));
    assert_eq!(wire::classify(&out[0]), V3Kind::Handshake2);
    assert!(!host.under_load(T0));
}

/// A cookie from an earlier QR window is no use under a later one, even
/// with a correct MAC over the new message 1 from the same address.
#[test]
fn a_pairing_cookie_binds_its_qr_window() {
    let creds = Creds::default();
    let mut host = host_with(CookieMode::Always);
    let qr = host.open(T0, addr());
    let ipad = client(&qr, 70);
    let out = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
    let reply = cookie::CookieReply::parse(&out[0]).unwrap();
    let value = cookie::open(&ipad.cookie_key, &reply, &cookie::msg1_digest(ipad.msg1())).unwrap();
    // Under the same window it verifies...
    let again = cookie::attach(ipad.msg1(), &value);
    let msg2 = sends(&host.handle_datagram(T0, &ADDR, &again, &creds));
    assert_eq!(wire::classify(&msg2[0]), V3Kind::Handshake2);
    // ...under the next one it doesn't.
    host.close();
    let next = host.open(T0 + ms(10), addr());
    let fresh = client(&next, 71);
    let reused = cookie::attach(fresh.msg1(), &value);
    let out = sends(&host.handle_datagram(T0 + ms(10), &ADDR, &reused, &creds));
    assert!(
        out.len() == 1 && cookie::is_reply(&out[0]),
        "a new cookie, not a read"
    );
    assert!(!host.in_flight(T0 + ms(10)));
}

/// Two recorded replies to the iPad's pairing message 1 (from two addresses
/// that replayed it), given to it in turn: one immediate send in all, and
/// its retries carry the newest cookie.
#[test]
fn alternating_recorded_pairing_cookie_replies_never_make_the_ipad_send_more() {
    let creds = Creds::default();
    let mut host = host_with(CookieMode::Always);
    let qr = host.open(T0, addr());
    let mut ipad = client(&qr, 123);
    let msg1 = ipad.msg1().to_vec();
    let a = sends(&host.handle_datagram(T0, &10, &msg1, &creds)).remove(0);
    let b = sends(&host.handle_datagram(T0, &11, &msg1, &creds)).remove(0);
    let mut immediate = 0;
    for i in 0..100 {
        immediate += usize::from(
            ipad.handle_cookie(if i % 2 == 0 { &a } else { &b })
                .is_some(),
        );
    }
    assert_eq!(immediate, 1);
    let value = cookie::open(
        &ipad.cookie_key,
        &cookie::CookieReply::parse(&b).unwrap(),
        &cookie::msg1_digest(&msg1),
    )
    .unwrap();
    assert_eq!(
        ipad.msg1(),
        &cookie::attach(&msg1, &value)[..],
        "the newest cookie"
    );
}

/// With an offer: the same pairing under the other method. One for an iPad
/// that has the v2 token needs that token, and a QR's pairing takes none.
#[test]
fn an_offer_pairs_an_ipad_once_and_needs_the_token_it_is_for() {
    const TOKEN: Id16 = [0x5E; 16];
    let creds = Creds::default();
    let hello = PairHello {
        device_name: "Test iPad".into(),
        rights: 0xFF,
    };
    let start = |offer: &Offer, token: &Id16, seed| {
        let invitation = Invitation::from_offer(offer, token);
        let mut rng = SeededRandom::new(seed);
        PairingClient::start_from(&invitation, &SLOT, "0.4.0", &hello, 50_000, &mut rng).unwrap()
    };
    for (token, cookies) in [
        (None, CookieMode::UnderLoad),
        (Some(&TOKEN), CookieMode::Always),
    ] {
        let mut host = PairingHost::<u32>::new(
            PairingConfig {
                method: PairMethod::Offer,
                cookies,
                ..PairingConfig::default()
            },
            HOST,
            "0.4.0",
            "Test PC",
            Box::new(SeededRandom::new(1)),
        );
        let offer = host.offer(T0, token);
        assert_eq!(offer.with_token, token.is_some());

        if token.is_some() {
            let mut other = start(&offer, &[0x11; 16], 8);
            let out = sends(&host.handle_datagram(T0, &ADDR, other.msg1(), &creds));
            assert_eq!(other.handle_cookie(&out[0]), None, "another token");
        }
        let mut ipad = start(&offer, &TOKEN, 7);
        let mut out = sends(&host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds));
        if cookies == CookieMode::Always {
            let msg1 = ipad.handle_cookie(&out[0]).unwrap();
            out = sends(&host.handle_datagram(T0, &ADDR, &msg1, &creds));
        }
        ipad.read_msg2(&out[0]).unwrap();
        let confirm = ipad.confirm(None).unwrap();
        let pending = store_of(host.handle_datagram(T0, &ADDR, &confirm, &creds)).unwrap();
        assert_eq!(pending.device_name, "Test iPad");
        let out = host.stored(T0, &pending.dev_id, StoreResult::Stored, &creds);
        assert!(matches!(
            ipad.handle_record(&sends(&out)[0]),
            Some(PairResult::Done(_))
        ));
        assert!(!host.is_open(), "for one iPad");
    }

    // It ends on its own, and is no QR.
    let mut host = host();
    let offer = host.offer(T0, None);
    let ipad = start(&offer, &TOKEN, 9);
    let none = host.handle_datagram(T0, &ADDR, ipad.msg1(), &creds);
    assert!(none.is_empty(), "this host takes QR pairings");
    host.poll(T0 + OFFER_LIFETIME);
    assert!(!host.is_open());
}
