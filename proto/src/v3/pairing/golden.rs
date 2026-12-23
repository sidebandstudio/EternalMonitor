//! Golden vectors for pairing: `testdata/v3/pairing_golden.txt`.
//!
//! One pairing with fixed keys and ephemerals: the QR code, the context and
//! keys made from it, both handshake messages, and every record either side
//! sends. The Swift client checks every byte.
//!
//! Regenerate only on a deliberate wire change:
//! `UPDATE_GOLDEN=1 cargo test -p eternal-wire --lib v3::pairing::golden`.

use super::*;
use crate::v3::golden::{check, pattern};
use crate::v3::wire::RecordState;
use crate::v3::SeededRandom;

const IPAD_VERSION: &str = "0.4.1";
const LISTEN_PORT: u16 = 50_123;
/// `nonce_i`, then `client_nonce`, come from this seed.
const RANDOM_SEED: u64 = 5;

fn transcript() -> Vec<(&'static str, Vec<u8>)> {
    let qr = QrPayload {
        addr: "192.168.1.5:47700".parse().unwrap(),
        host_id: pattern(0xB0, 5),
        nonce_r: pattern(0x30, 9),
        secret: Zeroizing::new(pattern(0x51, 3)),
        host_version: "0.4.0".into(),
        v2_token: Some(pattern(0x5E, 1)),
    };
    let slot_id: Id16 = pattern(0x71, 13);
    let init_ephemeral: Key32 = pattern(0x21, 11);
    let resp_ephemeral: Key32 = pattern(0x43, 13);
    let hello = PairHello {
        device_name: "Test iPad".into(),
        rights: RIGHT_SCREEN | RIGHT_CONTROLS,
    };
    let old = ClientKey {
        dev_id: pattern(0xE0, 1),
        k_dev: pattern(0x07, 31),
    };
    let accept = PairAccept {
        session_id: 0x9357_9BDF,
        dev_id: pattern(0xD0, 3),
        k_new: Zeroizing::new(pattern(0x10, 7)),
        host_name: "Test PC".into(),
        rights: RIGHT_SCREEN | RIGHT_CONTROLS,
    };
    let status = SlotStatus {
        held: vec![
            (accept.dev_id, RecordState::Pending),
            (old.dev_id, RecordState::Active),
        ],
        tombstones: vec![pattern(0x01, 1)],
    };

    let text = qr.encode();
    assert_eq!(QrPayload::parse(&text).unwrap(), qr);
    let mut out: Vec<(&'static str, Vec<u8>)> = vec![
        ("input.host_id", qr.host_id.to_vec()),
        ("input.nonce_r", qr.nonce_r.to_vec()),
        ("input.secret", qr.secret.to_vec()),
        ("input.slot_id", slot_id.to_vec()),
        ("input.init_ephemeral", init_ephemeral.to_vec()),
        ("input.old_dev_id", old.dev_id.to_vec()),
        ("input.old_k_dev", old.k_dev.to_vec()),
        ("input.random_seed", RANDOM_SEED.to_le_bytes().to_vec()),
        ("input.listen_port", LISTEN_PORT.to_le_bytes().to_vec()),
        ("input.ipad_version", IPAD_VERSION.into()),
        ("input.hello_payload", hello.encode()),
        ("input.accept_payload", accept.encode().to_vec()),
        ("qr.with_token", text.as_bytes().to_vec()),
    ];
    let alone = QrPayload {
        v2_token: None,
        ..qr.clone()
    };
    out.push(("qr.without_token", alone.encode().as_bytes().to_vec()));
    out.push(("qr.later_fields", format!("{}&x=1&y", *text).into_bytes()));
    assert_eq!(QrPayload::parse(&format!("{}&x=1&y", *text)).unwrap(), qr);
    for (name, from, to) in [
        ("reject_qr.version", "v=3", "v=4"),
        ("reject_qr.no_host_version", "&hv=0.4.0", ""),
        ("reject_qr.host_version", "hv=0.4.0", "hv=0.4_0"),
        ("reject_qr.short_secret", "&s=51", "&s="),
        ("reject_qr.upper_case_host_id", "&h=b0", "&h=B0"),
        ("reject_qr.no_nonce", "&n=", "&m="),
    ] {
        let bad = text.replace(from, to);
        assert_ne!(bad, *text, "{name}");
        assert!(QrPayload::parse(&bad).is_err(), "{name}");
        out.push((name, bad.into_bytes()));
    }

    let mut rng = SeededRandom::new(RANDOM_SEED);
    let start = |rng: &mut SeededRandom| {
        PairingClient::start_inner(
            &(&qr).into(),
            &slot_id,
            IPAD_VERSION,
            &hello,
            LISTEN_PORT,
            rng,
            Some(&init_ephemeral),
        )
        .unwrap()
    };
    let mut ipad = start(&mut rng);
    let msg1 = ipad.msg1().to_vec();
    let pair1 = wire::parse_pair1(PairMethod::Qr, &msg1).unwrap();
    let ctx = pairing_ctx(
        PairMethod::Qr,
        IPAD_VERSION,
        &qr.host_version,
        &slot_id,
        &qr.host_id,
        &pair1.nonce_i,
        &qr.nonce_r,
    );
    let psk = qr_psk(&qr.secret, &ctx);
    out.push(("ctx", ctx.clone()));
    out.push(("psk", psk.to_vec()));
    out.push(("cookie_key", cookie::pairing_key(&psk).to_vec()));
    // The same from an offer, for an iPad with the v2 token.
    let token: Id16 = pattern(0x5E, 1);
    let offered = pairing_ctx(
        PairMethod::Offer,
        IPAD_VERSION,
        &qr.host_version,
        &slot_id,
        &qr.host_id,
        &pair1.nonce_i,
        &qr.nonce_r,
    );
    out.push(("offer.token", token.to_vec()));
    out.push((
        "offer.secret",
        offer_secret(&qr.secret, Some(&token)).to_vec(),
    ));
    out.push(("offer.ctx", offered));

    // The host's side, with a fixed ephemeral.
    let mut state = builder(&psk, &ctx)
        .fixed_ephemeral_key_for_testing_only(&resp_ephemeral)
        .build_responder()
        .unwrap();
    let mut payload = [0u8; MAX_NOISE_MESSAGE];
    let len = state.read_message(pair1.noise, &mut payload).unwrap();
    assert_eq!(PairHello::parse(&payload[..len]).unwrap(), hello);
    let mut noise = [0u8; MAX_NOISE_MESSAGE];
    let len = state.write_message(&accept.encode(), &mut noise).unwrap();
    let msg2 = wire::encode_pair2(PairMethod::Qr, &noise[..len]);
    let keys = split(&mut state);
    let h = *keys.handshake_hash();
    let (mut host_send, host_recv) = keys.responder(accept.session_id);

    // A reply to message 1, and message 1 with the cookie it carries.
    let cookie: [u8; 16] = pattern(0xC0, 1);
    let reply = cookie::seal(
        &cookie::pairing_key(&psk),
        PairMethod::Qr.tag(),
        pattern(0x0A, 1),
        &cookie,
        &cookie::msg1_digest(&msg1),
    )
    .encode();
    let with_cookie = start(&mut SeededRandom::new(RANDOM_SEED))
        .handle_cookie(&reply)
        .unwrap();
    out.push(("msg1", msg1));
    out.push(("cookie_reply", reply));
    out.push(("msg1_with_cookie", with_cookie));

    assert_eq!(*ipad.read_msg2(&msg2).unwrap(), accept);
    out.push(("msg2", msg2));
    out.push(("handshake_hash", h.to_vec()));

    let confirm = ipad.confirm(None).unwrap();
    let confirm_replace = ipad.confirm(Some(&old)).unwrap();
    let abort = ipad.abort().unwrap();
    for (record, expected) in [
        (
            &confirm,
            PairMessage::Confirm {
                confirm_mac: confirm_mac(&accept.k_new, &h),
                replace: None,
            },
        ),
        (
            &confirm_replace,
            PairMessage::Confirm {
                confirm_mac: confirm_mac(&accept.k_new, &h),
                replace: Some((old.dev_id, replace_mac(&old.k_dev, &h))),
            },
        ),
        (&abort, PairMessage::Abort),
    ] {
        let opened = host_recv.open(record).unwrap();
        assert_eq!(
            PairMessage::parse(opened.inner_type, &opened.body).unwrap(),
            Some(expected)
        );
    }
    out.push(("record.confirm", confirm));
    out.push(("record.confirm_replace", confirm_replace));
    out.push(("record.abort", abort));

    for (name, message, expected) in [
        (
            "record.done",
            PairMessage::Done(status.clone()),
            PairResult::Done(status),
        ),
        (
            "record.refused",
            PairMessage::Refused(PAIR_REFUSED_TOO_MANY),
            PairResult::Refused(PAIR_REFUSED_TOO_MANY),
        ),
    ] {
        let record = host_send
            .seal(message.inner_type(), &message.encode_body())
            .unwrap();
        assert_eq!(ipad.handle_record(&record), Some(expected));
        out.push((name, record));
    }
    let asked = crate::v2::control::identity_message(&pattern(0xA0, 1), 9876, &[[192, 0, 2, 10]]);
    let proof = identity_mac(&old.k_dev, &asked);
    out.push(("identity.message", asked));
    out.push(("identity.proof", proof.to_vec()));
    out
}

#[test]
fn pairing_transcript_matches_golden_file() {
    check(
        "pairing_golden.txt",
        "# v3 QR pairing golden transcript. One `name<space>lowercase-hex` per line.\n\
         # input.* are fixed inputs; the rest are outputs both sides must reproduce\n\
         # byte for byte. qr.* and reject_qr.* are the code's text, input.ipad_version\n\
         # a text too. reject_qr.* must not parse. Described in\n\
         # proto/src/v3/pairing/golden.rs.\n\
         # Regenerate only on a deliberate wire change:\n\
         # UPDATE_GOLDEN=1 cargo test -p eternal-wire --lib v3::pairing::golden\n",
        transcript(),
    );
}
