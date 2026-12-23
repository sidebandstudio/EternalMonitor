//! Golden vectors for the exchange before a pairing with a typed code:
//! `testdata/v3/code_golden.txt`. The Swift client checks every byte.
//!
//! Regenerate only on a deliberate wire change:
//! `UPDATE_GOLDEN=1 cargo test -p eternal-wire --lib v3::code::golden`.

use super::*;
use crate::v3::golden::{check, pattern};
use crate::v3::pairing::{pairing_ctx, qr_psk};
use crate::v3::SeededRandom;

const CODE: u32 = 4_711;
const IPAD_VERSION: &str = "0.4.1";
const HOST_VERSION: &str = "0.4.0";
const FROM: u32 = 7;
/// The iPad's nonce, then its share's secret, come from this seed.
const RANDOM_SEED: u64 = 5;

fn transcript() -> Vec<(&'static str, Vec<u8>)> {
    let host_id: Id16 = pattern(0xB0, 5);
    let slot_id: Id16 = pattern(0x71, 13);
    let mut host = CodeHost::new(
        PairingConfig::default(),
        host_id,
        HOST_VERSION,
        Box::new(SeededRandom::new(6)),
    );
    let mut rng = SeededRandom::new(RANDOM_SEED);
    let mut ipad = CodeClient::new(CODE, IPAD_VERSION, &mut rng);
    let mut answer = |ask: &[u8]| {
        let ask = Ask::parse(ask).unwrap();
        host.answer(Duration::ZERO, &FROM, ask, Ok(CODE)).unwrap()
    };
    let who = ipad.ask();
    let here = answer(&who);
    let Some(CodeEvent::Send(ask)) = ipad.handle(&here, |_| slot_id, &mut rng) else {
        panic!("the host is there");
    };
    let share = answer(&ask);
    let Some(CodeEvent::Agreed(invitation)) = ipad.handle(&share, |_| slot_id, &mut rng) else {
        panic!("a share came back");
    };
    let nonce = ipad.nonce;
    let dev_id: Id16 = pattern(0xD0, 3);
    let known = Ask::Known { nonce, dev_id }.encode();
    // The pairing after it has a nonce of its own.
    let nonce_i: Id16 = pattern(0x33, 7);
    let ctx = pairing_ctx(
        PairMethod::Code,
        IPAD_VERSION,
        HOST_VERSION,
        &slot_id,
        &host_id,
        &nonce_i,
        &invitation.nonce_r,
    );
    let psk = qr_psk(&invitation.secret, &ctx);
    let mut out = vec![
        ("input.code", CODE.to_le_bytes().to_vec()),
        ("input.host_id", host_id.to_vec()),
        ("input.slot_id", slot_id.to_vec()),
        ("input.ipad_version", IPAD_VERSION.into()),
        ("input.random_seed", RANDOM_SEED.to_le_bytes().to_vec()),
        ("input.nonce_i", nonce_i.to_vec()),
        ("input.dev_id", dev_id.to_vec()),
        ("ask.who", who),
        ("answer.here", here),
        ("ask.share", ask),
        ("answer.share", share),
        ("nonce_r", invitation.nonce_r.to_vec()),
        ("secret", invitation.secret.to_vec()),
        ("ctx", ctx),
        ("psk", psk.to_vec()),
        ("ask.known", known),
    ];
    for (name, why) in [
        ("answer.wrong", Refusal::Wrong),
        ("answer.paused", Refusal::Paused),
        ("answer.closed", Refusal::Closed),
    ] {
        out.push((name, Answer::Refused { nonce, why }.encode()));
    }
    out
}

#[test]
fn code_exchange_matches_golden_file() {
    check(
        "code_golden.txt",
        "# v3 typed-code exchange golden transcript. One `name<space>lowercase-hex`\n\
         # per line. input.* are fixed inputs; the rest are outputs both sides must\n\
         # reproduce byte for byte. Described in proto/src/v3/code/golden.rs.\n\
         # Regenerate only on a deliberate wire change:\n\
         # UPDATE_GOLDEN=1 cargo test -p eternal-wire --lib v3::code::golden\n",
        transcript(),
    );
}
