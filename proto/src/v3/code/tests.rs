use super::super::pairing::{PairResult, PairingClient, StoreResult};
use super::super::wire::{PairHello, SlotStatus};
use super::super::SeededRandom;
use super::*;
use std::net::SocketAddr;

const HOST: Id16 = [0xB0; 16];
const SLOT: Id16 = [0x51; 16];
const ADDR: u32 = 7;
const CODE: u32 = 4_711;

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

struct NoCreds;

impl PairCredentials for NoCreds {
    fn active_in_slot(&self, _: &Id16) -> Option<(Id16, Zeroizing<Key32>)> {
        None
    }
    fn slot_status(&self, _: &Id16) -> SlotStatus {
        SlotStatus::default()
    }
}

fn host() -> CodeHost<u32> {
    let mut host = CodeHost::new(
        PairingConfig::default(),
        HOST,
        "0.4.0",
        Box::new(SeededRandom::new(1)),
    );
    host.pairing.set_host_name("Test PC");
    host
}

fn answer(host: &mut CodeHost<u32>, now: Duration, from: u32, ask: &[u8]) -> Option<Vec<u8>> {
    host.answer(now, &from, Ask::parse(ask).unwrap(), Ok(CODE))
}

/// Up to the pairing message 1 of an iPad that typed `code`.
fn agree(host: &mut CodeHost<u32>, now: Duration, from: u32, code: u32) -> PairingClient {
    let mut rng = SeededRandom::new(u64::from(from) << 32 | u64::from(code));
    let mut ipad = CodeClient::new(code, "0.4.0", &mut rng);
    let here = answer(host, now, from, &ipad.ask()).unwrap();
    let slot = |host_id: &Id16| {
        assert_eq!(*host_id, HOST);
        SLOT
    };
    let Some(CodeEvent::Send(ask)) = ipad.handle(&here, slot, &mut rng) else {
        panic!("the host is there");
    };
    let share = answer(host, now, from, &ask).unwrap();
    let Some(CodeEvent::Agreed(invitation)) = ipad.handle(&share, slot, &mut rng) else {
        panic!("a share came back");
    };
    let hello = PairHello {
        device_name: "Test iPad".into(),
        rights: 0xFF,
    };
    PairingClient::start_from(&invitation, &SLOT, "0.4.0", &hello, 50_000, &mut rng).unwrap()
}

fn hear(host: &mut CodeHost<u32>, now: Duration, from: u32, msg1: &[u8]) -> Heard<u32> {
    host.handle_msg1(now, &from, msg1, Ok(CODE), &NoCreds)
}

fn sent(out: &[PairOutput<u32>]) -> &[u8] {
    match out {
        [PairOutput::Send { to: _, datagram }, ..] => datagram,
        _ => panic!("nothing was sent"),
    }
}

fn refusal(out: &[PairOutput<u32>]) -> Refusal {
    match Answer::parse(sent(out)).unwrap() {
        Answer::Refused { why, .. } => why,
        _ => panic!("no refusal"),
    }
}

#[test]
fn the_right_code_pairs() {
    let mut host = host();
    let mut ipad = agree(&mut host, ms(0), ADDR, CODE);
    let heard = hear(&mut host, ms(5), ADDR, ipad.msg1());
    assert_eq!(heard.wrong, None);
    let again = hear(&mut host, ms(200), ADDR, ipad.msg1());
    assert_eq!(sent(&again.out), sent(&heard.out), "a retry gets the same");

    let accept = ipad.read_msg2(sent(&heard.out)).unwrap();
    assert_eq!(accept.host_name, "Test PC");
    let confirm = ipad.confirm(None).unwrap();
    let out = host
        .pairing
        .handle_datagram(ms(210), &ADDR, &confirm, &NoCreds);
    let [PairOutput::Store(pending)] = &out[..] else {
        panic!("nothing to store");
    };
    assert_eq!(pending.slot_id, SLOT);
    let out = host
        .pairing
        .stored(ms(220), &pending.dev_id, StoreResult::Stored, &NoCreds);
    let done = ipad.handle_record(sent(&out));
    assert!(matches!(done, Some(PairResult::Done(_))));
    let late = hear(&mut host, ms(230), ADDR, ipad.msg1());
    assert!(late.out.is_empty() && late.wrong.is_none());
}

#[test]
fn a_wrong_code_is_refused_and_counts_once() {
    let mut host = host();
    let ipad = agree(&mut host, ms(0), ADDR, CODE + 1);
    let heard = hear(&mut host, ms(5), ADDR, ipad.msg1());
    assert_eq!(refusal(&heard.out), Refusal::Wrong);
    assert!(heard.wrong.is_some());
    let again = hear(&mut host, ms(255), ADDR, ipad.msg1());
    assert_eq!(refusal(&again.out), Refusal::Wrong, "it may have been lost");
    assert_eq!(again.wrong, None);

    // Then the right one, from the same iPad.
    let ipad = agree(&mut host, ms(400), ADDR, CODE);
    let heard = hear(&mut host, ms(405), ADDR, ipad.msg1());
    assert!(heard.wrong.is_none() && host.pairing.in_flight(ms(405)));
}

/// The number is the host's own, so a device that says the same twice made
/// two tries.
#[test]
fn every_wrong_try_has_a_number_of_its_own() {
    let mut host = host();
    let mut tries = std::collections::HashSet::new();
    for n in 0..3 {
        let at = (EXCHANGE_LIFETIME + ms(1)) * n;
        let ipad = agree(&mut host, at, ADDR, CODE + 1);
        let heard = hear(&mut host, at, ADDR, ipad.msg1());
        assert!(tries.insert(heard.wrong.unwrap()), "try {n}");
    }
}

#[test]
fn a_code_the_host_no_longer_shows_or_takes_is_refused_uncounted() {
    for (now, why) in [
        (Ok(CODE + 1), Refusal::Wrong),
        (Err(Refusal::Paused), Refusal::Paused),
    ] {
        let mut host = host();
        let ipad = agree(&mut host, ms(0), ADDR, CODE);
        let heard = host.handle_msg1(ms(5), &ADDR, ipad.msg1(), now, &NoCreds);
        assert_eq!((refusal(&heard.out), heard.wrong), (why, None));
    }
    let mut host = host();
    let mut rng = SeededRandom::new(3);
    let mut ipad = CodeClient::new(CODE, "0.4.0", &mut rng);
    let here = answer(&mut host, ms(0), ADDR, &ipad.ask()).unwrap();
    assert!(ipad.handle(&here, |_| SLOT, &mut rng).is_some());
    let ask = Ask::parse(&ipad.ask()).unwrap();
    let refused = host
        .answer(ms(1), &ADDR, ask, Err(Refusal::Paused))
        .unwrap();
    let event = ipad.handle(&refused, |_| SLOT, &mut rng);
    assert!(matches!(event, Some(CodeEvent::Refused(Refusal::Paused))));
}

#[test]
fn a_share_needs_the_cookie_of_its_address_and_nonce() {
    let mut host = host();
    let mut rng = SeededRandom::new(3);
    let mut ipad = CodeClient::new(CODE, "0.4.0", &mut rng);
    let here = answer(&mut host, ms(0), ADDR, &ipad.ask()).unwrap();
    assert!(here.len() <= ipad.ask().len());
    assert!(ipad.handle(&here, |_| SLOT, &mut rng).is_some());
    let ask = ipad.ask();
    assert_eq!(answer(&mut host, ms(1), ADDR + 1, &ask), None);
    let mut other = ask.clone();
    other[17] ^= 1;
    assert_eq!(answer(&mut host, ms(1), ADDR, &other), None);

    let share = answer(&mut host, ms(1), ADDR, &ask).unwrap();
    assert!(share.len() <= ask.len());
    assert_eq!(answer(&mut host, ms(50), ADDR, &ask), Some(share));
}

/// Another iPad's exchange or pairing never ends one that began.
#[test]
fn two_ipads_pair_one_after_the_other() {
    let mut host = host();
    let first = agree(&mut host, ms(0), ADDR, CODE);
    let second = agree(&mut host, ms(1), ADDR + 1, CODE);
    let heard = hear(&mut host, ms(2), ADDR, first.msg1());
    assert_eq!(heard.out.len(), 1);
    let waits = hear(&mut host, ms(3), ADDR + 1, second.msg1());
    assert!(waits.out.is_empty() && waits.wrong.is_none());
    host.pairing.abandon();
    let heard = hear(&mut host, ms(250), ADDR + 1, second.msg1());
    assert!(!heard.out.is_empty() && host.pairing.in_flight(ms(250)));
}

/// A message 1 from elsewhere is no try with the iPad's exchange.
#[test]
fn only_the_ipad_s_own_message_1_uses_its_exchange_up() {
    let mut host = host();
    let ipad = agree(&mut host, ms(0), ADDR, CODE);
    let mut other_slot = ipad.msg1().to_vec();
    other_slot[wire::MSG1_EXTENSION_OFFSET + 4] ^= 1;
    let heard = hear(&mut host, ms(1), ADDR, &other_slot);
    assert!(heard.out.is_empty() && heard.wrong.is_none());
    let heard = hear(&mut host, ms(1), ADDR + 1, ipad.msg1());
    assert!(heard.out.is_empty() && heard.wrong.is_none());
    hear(&mut host, ms(2), ADDR, ipad.msg1());
    assert!(host.pairing.in_flight(ms(2)));
}

#[test]
fn an_exchange_ends_by_itself() {
    let mut host = host();
    let ipad = agree(&mut host, ms(0), ADDR, CODE);
    let heard = hear(&mut host, EXCHANGE_LIFETIME, ADDR, ipad.msg1());
    assert!(heard.out.is_empty());
}

/// With every place taken, one that has just begun still pairs: the one that
/// waited longest makes room.
#[test]
fn an_ipad_finds_a_place_when_all_are_taken() {
    let mut host = host();
    let first = agree(&mut host, ms(0), 100, CODE);
    let second = agree(&mut host, ms(1), 101, CODE);
    for from in 1..MAX_EXCHANGES as u32 {
        agree(&mut host, ms(2), from, CODE);
    }
    assert_eq!(host.exchanges.len(), MAX_EXCHANGES);
    assert!(hear(&mut host, ms(3), 100, first.msg1()).out.is_empty());
    assert!(!hear(&mut host, ms(3), 101, second.msg1()).out.is_empty());
    host.pairing.abandon();
    let last = agree(&mut host, ms(4), 99, CODE);
    assert_eq!(host.exchanges.len(), MAX_EXCHANGES);
    assert!(!hear(&mut host, ms(5), 99, last.msg1()).out.is_empty());
}

/// An address has one place, whatever ports it asks from, and so many tries a
/// second.
#[test]
fn an_address_has_one_place_and_so_many_tries() {
    let mut host = CodeHost::new(
        PairingConfig::default(),
        HOST,
        "0.4.0",
        Box::new(SeededRandom::new(1)),
    );
    let mut ask = |now, from: SocketAddr| {
        let mut rng = SeededRandom::new(u64::from(from.port()));
        let mut ipad = CodeClient::new(CODE, "0.4.0", &mut rng);
        let who = Ask::parse(&ipad.ask()).unwrap();
        let here = host.answer(now, &from, who, Ok(CODE)).unwrap();
        assert!(ipad.handle(&here, |_| SLOT, &mut rng).is_some());
        let share = Ask::parse(&ipad.ask()).unwrap();
        let answered = host.answer(now, &from, share, Ok(CODE)).is_some();
        (answered, host.exchanges.len())
    };
    let one = |port| SocketAddr::from(([10, 0, 0, 5], port));
    for port in 1..=EXCHANGES_PER_SECOND as u16 {
        assert_eq!(ask(ms(0), one(port)), (true, 1));
    }
    assert_eq!(ask(ms(0), one(90)), (false, 1));
    assert_eq!(ask(ms(0), ([10, 0, 0, 6], 1).into()), (true, 2));
    assert_eq!(ask(ms(1_000), one(91)), (true, 2));
}

#[test]
fn asks_and_answers_round_trip_exactly() {
    let asks = [
        Ask::Who { nonce: [1; 16] },
        Ask::Share {
            nonce: [1; 16],
            cookie: [2; 16],
            slot_id: SLOT,
            ipad_version: "0.4.0".into(),
            point: [3; 32],
        },
    ];
    for ask in asks {
        let bytes = ask.encode();
        assert_eq!(Ask::parse(&bytes), Ok(ask));
        for len in 0..bytes.len() {
            assert!(Ask::parse(&bytes[..len]).is_err());
        }
        assert!(Answer::parse(&bytes).is_err());
    }
    let answers = [
        Answer::Here {
            nonce: [1; 16],
            host_id: HOST,
            cookie: [2; 16],
            host_version: "0.4.0".into(),
        },
        Answer::Share {
            nonce: [1; 16],
            nonce_r: [4; 16],
            point: [3; 32],
        },
        Answer::Refused {
            nonce: [1; 16],
            why: Refusal::Closed,
        },
    ];
    for answer in answers {
        let bytes = answer.encode();
        assert_eq!(Answer::parse(&bytes), Ok(answer));
        for len in 0..bytes.len() {
            assert!(Answer::parse(&bytes[..len]).is_err());
        }
    }
}
