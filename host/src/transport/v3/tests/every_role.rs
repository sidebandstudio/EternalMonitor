//! The PC's side of `proto/testdata/every_role.json`: every role of a device
//! asks every mode of a computer, sealed and as an app from before does. What
//! the real app makes of these very answers is in EveryRoleTableTests.swift,
//! and the two meet in scripts/e2e_every_role.sh.

use super::whole_pc::{wifi, Pc, TOKEN};
use super::*;
use crate::control::Presence;
use eternal_wire::v2::control::*;
use serde_json::Value;

fn table() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../proto/testdata/every_role.json"
    ))
    .unwrap()
}

/// Each `pub const NAME: … = value;` of the protocol that starts with `prefix`.
fn constants(source: &'static str, prefix: &str) -> Vec<(&'static str, u16)> {
    let found: Vec<_> = source
        .lines()
        .filter_map(|line| line.strip_prefix("pub const ")?.split_once(':'))
        .filter(|(name, _)| name.starts_with(prefix))
        .map(|(name, rest)| {
            let value = rest.split_once('=').unwrap().1.trim_end_matches(';').trim();
            let value = match value.split_once("<<") {
                Some((one, by)) => {
                    one.trim().parse::<u16>().unwrap() << by.trim().parse::<u16>().unwrap()
                }
                None => value.parse().unwrap(),
            };
            (name, value)
        })
        .collect();
    assert!(!found.is_empty(), "{prefix}");
    found
}

const CONTROL: &str = include_str!("../../../../../proto/src/v2/control.rs");
const SEALED: &str = include_str!("../../../../../proto/src/v3/wire.rs");

fn names(list: &Value) -> Vec<&str> {
    let list = list.as_array().unwrap().iter();
    list.map(|name| name.as_str().unwrap()).collect()
}

/// The bits these names stand for.
fn bits(list: &Value, known: &[(&str, u16)]) -> u16 {
    names(list).iter().fold(0, |all, name| {
        all | known.iter().find(|(known, _)| known == name).expect(name).1
    })
}

/// A new mode, feature or role has no place in the table yet, and one place
/// is all it may have.
#[test]
fn the_table_has_every_role_and_every_mode() {
    let table = table();
    let modes = constants(CONTROL, "MODE_");
    let computers = table["computers"].as_object().unwrap();
    let mut on_the_wire: Vec<_> = computers
        .values()
        .map(|name| name.as_str().unwrap())
        .collect();
    on_the_wire.sort_unstable();
    let mut wanted: Vec<_> = modes.iter().map(|(name, _)| *name).collect();
    wanted.sort_unstable();
    assert_eq!(on_the_wire, wanted);

    let devices = table["devices"].as_array().unwrap();
    let not_a_role = names(&table["not_a_role"]);
    for (feature, _) in constants(CONTROL, "FEATURE_") {
        let a_role = devices.iter().any(|d| names(&d["asks"]).contains(&feature));
        assert_ne!(
            a_role,
            not_a_role.contains(&feature),
            "Is {feature} a role of its own? Give it a device with its rows, or put it in not_a_role"
        );
    }
    let sealed = table["sealed_roles"].as_object().unwrap();
    for (role, _) in constants(SEALED, "ROLE_") {
        assert!(sealed.contains_key(role), "{role}");
    }

    let rows = table["rows"].as_array().unwrap();
    for computer in computers.keys() {
        for device in devices {
            let of_both = rows
                .iter()
                .filter(|row| row["computer"] == **computer && row["device"] == device["name"]);
            assert_eq!(of_both.count(), 1, "{computer} {}", device["name"]);
        }
    }
    assert_eq!(rows.len(), computers.len() * devices.len());
    for row in rows {
        // Whoever is turned down reads why, and what to do about it.
        assert_ne!(row["connected"], row["says"].is_string(), "{row}");
        assert_eq!(row["says"].is_string(), row["helps"].is_object(), "{row}");
    }
}

/// The window knows the same modes.
#[cfg(all(debug_assertions, feature = "test-hooks"))]
#[test]
fn the_window_has_the_modes_of_the_table() {
    let table = table();
    let modes = crate::gui::test_window::modes();
    assert_eq!(modes.len(), table["computers"].as_object().unwrap().len());
    let wire = constants(CONTROL, "MODE_");
    for (name, number) in modes {
        let known_as = table["computers"][name].as_str().expect(name);
        assert!(wire.contains(&(known_as, u16::from(number))), "{name}");
    }
}

/// The caps the table speaks of. What else a PC can do is not a role's.
const TOLD: u16 = HOSTCAP_TABLET | HOSTCAP_DECK | HOSTCAP_CONTIGUOUS_FRAME_SEQ;

#[test]
fn every_role_hears_what_the_table_says() {
    let table = table();
    let features = constants(CONTROL, "FEATURE_");
    let host_caps = constants(CONTROL, "HOSTCAP_");
    for (n, row) in table["rows"].as_array().unwrap().iter().enumerate() {
        let tablet = row["computer"] == "tablet";
        let devices = table["devices"].as_array().unwrap();
        let device = devices.iter().find(|d| d["name"] == row["device"]).unwrap();
        let asks = bits(&device["asks"], &features) | FEATURE_DECK | FEATURE_LIVE_HOST_CAPS;
        let hears = bits(&row["hears"], &host_caps);
        let connected = row["connected"].as_bool().unwrap();
        let presence = match (connected, row["device"] == "deck") {
            (false, _) => Presence::Nobody,
            (true, true) => Presence::Buttons,
            (true, false) => Presence::Watching { heard: true },
        };
        let refused = HelloStatus::TabletNeedsInput;

        let mut pc = Pc::new(&format!("role-from-before-{n}"));
        pc.shared.tablet_mode = tablet;
        let answers = pc.hello_with(wifi(5), 2, 77, TOKEN, 0, asks);
        let answer = answers.iter().find_map(|answer| match answer {
            ControlMessage::HelloAck(ack) => Some(ack),
            _ => None,
        });
        let answer = answer.expect("answered");
        let status = if connected { HelloStatus::Ok } else { refused };
        assert_eq!(answer.status, status, "from before: {row}");
        assert_eq!(answer.host_caps & TOLD, hears, "from before: {row}");
        assert_eq!(pc.shared.presence(), presence, "from before: {row}");

        let mut pc = Pc::new(&format!("role-{n}"));
        let key = pc.move_over(wifi(5), 77, 2);
        pc.shared.tablet_mode = tablet;
        let pad = pc.ask_with(5, 50_000, 77, &key, asks);
        assert_eq!(pc.shared.presence(), presence, "sealed: {row}");
        let buttons = pc.shared.session.lock().deck_session().is_some();
        assert_eq!(buttons, row["buttons"], "{row}");
        if connected {
            for (name, cap) in host_caps.iter().filter(|(_, cap)| TOLD & cap != 0) {
                assert_eq!(says(&pad, *cap), hears & cap != 0, "sealed: {name} {row}");
            }
        } else {
            let why = pad.declined().expect("told why").status;
            assert_eq!(why, refused as u8, "{row}");
        }
    }
}
