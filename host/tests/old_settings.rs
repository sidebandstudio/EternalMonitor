//! Files as each released version wrote them, read by this one.
//!
//! `fixtures/old/<version>` holds what that version's own code saved:
//! `default` after its first start, `changed` with every choice moved away
//! from its default, and `other` with a third value where there is one. The
//! names, keys and addresses in them are made up. Everything they say has to
//! mean the same here, after this version saved it too.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eternal_credstore::keyring::{Durability, Keyring};
use eternal_host::agents::{Agent, Agents};
use eternal_host::arrangement::{Desk, Side};
use eternal_host::control::SharedControl;
#[cfg(target_os = "macos")]
use eternal_host::display_profile::ProfileStore;
use eternal_host::ipads::Ipads;
use eternal_host::pairing::{parse_token, Pairing};
use eternal_host::settings::SettingsFile;
use eternal_host::transport::link::PeerId;
use eternal_host::transport::v3;
use eternal_host::vdd_settings::{self, CursorMemory, PinOutcome, ResolutionMemory};
use eternal_wire::v2::control::Hello2;
use eternal_wire::v3::Zeroizing;
use serde_json::{json, Map, Value};

/// Every settings file there is, with its version and what it is a case of.
fn saved() -> Vec<(String, PathBuf)> {
    let mut all = Vec::new();
    for version in std::fs::read_dir(old()).unwrap() {
        for case in std::fs::read_dir(version.unwrap().path()).unwrap() {
            let file = case.unwrap().path().join("settings.json");
            let name = file.parent().unwrap().strip_prefix(old()).unwrap();
            all.push((name.to_string_lossy().replace('\\', "/"), file));
        }
    }
    all.sort();
    assert!(all.len() >= 30, "{all:?}");
    all
}

fn old() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/old")
}

/// The other files of a version, where it has them.
fn every(name: &str) -> Vec<(String, PathBuf)> {
    let beside = |(case, file): (String, PathBuf)| (case, file.with_file_name(name));
    let all: Vec<_> = saved().into_iter().map(beside).collect();
    let there: Vec<_> = all.into_iter().filter(|(_, f)| f.exists()).collect();
    assert!(!there.is_empty(), "no {name}");
    there
}

fn keys(file: &Path) -> Map<String, Value> {
    let text = std::fs::read_to_string(file).unwrap();
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", file.display()))
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("eternal-old-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// What someone who updates finds under a key their version didn't have.
/// None of it starts anything a new install would be led through.
fn when_new() -> Map<String, Value> {
    let new = json!({
        "ask_start_on_boot": false,
        "beta_updates": true,
        "camera_for_calls": true,
        "computer_name": null,
        "feedback_ask_done": false,
        "feedback_sessions": 0,
        "fix_resume": null,
        "gpu_switch": null,
        "ipad_fit": [],
        "keep_running_in_tray": true,
        "language": null,
        "last_ipad": null,
        "listen_on": "all",
        "mirror_display": null,
        "new_ipads_normal_text": false,
        "normal_title_bar": false,
        "pc_plays_too": true,
        "picture": null,
        "star_clicked": false,
        "tablet_display": null,
        "tablet_mode": false,
        "tablet_ring": true,
        "tour_due": false,
        "tray_icon_used": false,
        "try_beta": false,
        "vdd_orientation": "landscape",
        "welcome": "over",
        "whats_new_seen": null,
        "window_drawing": "automatic",
    });
    new.as_object().unwrap().clone()
}

/// Every key of `before` with its value in `after`, and only the keys that
/// are known to be new beside them.
#[track_caller]
fn nothing_is_lost(
    case: &str,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
    decided: &[(&str, Value)],
) {
    for (key, value) in before {
        let now = after.get(key);
        let decided = decided.iter().find(|(name, _)| name == key);
        assert_eq!(
            now,
            Some(decided.map_or(value, |(_, v)| v)),
            "{case}: {key}"
        );
    }
    let new = when_new();
    for (key, value) in after.iter().filter(|(key, _)| !before.contains_key(*key)) {
        let decided = decided.iter().find(|(name, _)| name == key);
        let expected = decided.map(|(_, value)| value).or(new.get(key));
        assert_eq!(Some(value), expected, "{case}: {key} is new");
    }
}

#[test]
fn every_setting_is_read_and_saved_as_it_was() {
    let dir = folder("settings");
    for (case, file) in saved() {
        let (once, twice) = (dir.join("once.json"), dir.join("twice.json"));
        SettingsFile::read(&file).unwrap().save_to(&once).unwrap();
        nothing_is_lost(&case, &keys(&file), &keys(&once), &[]);
        SettingsFile::read(&once).unwrap().save_to(&twice).unwrap();
        assert_eq!(keys(&once), keys(&twice), "{case}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Before 0.4 every device had the same key.
#[test]
fn both_devices_stay_paired() {
    let hello = |device_id, auth_token| Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: device_id as u32,
        listen_port: 50000,
        decoder_caps: 1,
        feature_caps: 0,
        screen_px_w: 2360,
        screen_px_h: 1640,
        screen_pt_w: 1180,
        screen_pt_h: 820,
        refresh_hz: 60,
        device_name: "Sample iPad".into(),
        device_id,
        preferred_fps: 0,
        auth_token,
        pairing_code: 0,
    };
    for (case, file) in saved() {
        let mut settings = SettingsFile::read(&file).unwrap();
        let written = keys(&file)["auth_token_hex"].as_str().unwrap().to_string();
        let token = settings.ensure_auth_token().unwrap();
        assert_eq!(parse_token(&written), Some(token), "{case}");
        assert_eq!(settings.auth_token_hex, written, "{case}");
        let mut pairing = Pairing::new(settings.require_pairing, token).unwrap();
        let mut ask = |last: u8, hello| {
            let from = PeerId::udp(([192, 0, 2, last], 50000).into());
            pairing.authorize(from, &hello, Instant::now())
        };
        for (last, device) in [(1, 1001), (2, 1002)] {
            let grant = ask(last, hello(device, token)).unwrap_or_else(|e| panic!("{case}: {e:?}"));
            assert!(grant.paired && !grant.new_pairing, "{case}");
        }
        let stranger = ask(3, hello(1003, [1; 16]));
        assert_eq!(stranger.is_err(), settings.require_pairing, "{case}");
        assert!(!stranger.is_ok_and(|grant| grant.paired), "{case}");
    }
}

#[test]
fn both_devices_keep_the_size_chosen_for_their_second_screen() {
    let dir = folder("sizes");
    for (case, file) in every("vdd-resolutions.json") {
        let mine = dir.join("vdd-resolutions.json");
        std::fs::copy(&file, &mine).unwrap();
        let memory = ResolutionMemory::open(mine.clone());
        let before = keys(&file);
        for (device, screen) in [(1001, (2360, 1640)), (1002, (2752, 2064))] {
            let saved = &before[&device.to_string()];
            let side = |name: &str| saved[name].as_u64().unwrap() as u32;
            let size = (side("width"), side("height"));
            assert_eq!(memory.choices.chosen(device), Some(size), "{case}");
            let modes = vdd_settings::modes_for_client(screen.0, screen.1, 120);
            assert_eq!(memory.size_for(device, &modes), Some(size), "{case}");
            let has = |mode: &vdd_settings::VddMode| (mode.width, mode.height) == size;
            assert!(modes.iter().any(has), "{case}: {size:?} is still there");
        }
        memory.save();
        assert!(memory.saver.flush(Duration::from_secs(9)));
        assert_eq!(keys(&mine), before, "{case}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The driver's file names a graphics card. Beside the settings it says that
/// the app wrote it, so that a card someone else named there is left alone.
#[test]
fn the_card_in_the_drivers_file_is_still_known_to_be_the_apps() {
    let dir = folder("driver");
    let (xml, record) = (dir.join("vdd_settings.xml"), dir.join("vdd-pin.txt"));
    for (case, file) in every("vdd-pin.txt") {
        let start = |with_record: bool| {
            std::fs::copy(file.with_file_name("vdd_settings.xml"), &xml).unwrap();
            let _ = std::fs::remove_file(&record);
            if with_record {
                std::fs::copy(&file, &record).unwrap();
            }
        };
        let name = |card| vdd_settings::apply_pin(&xml, &record, false, Some(card)).unwrap();
        start(true);
        assert_eq!(name("Sample Graphics 100"), PinOutcome::Unchanged, "{case}");
        assert_eq!(name("Sample Graphics 9"), PinOutcome::Named, "{case}");
        assert_eq!(
            std::fs::read_to_string(&record).unwrap(),
            "Sample Graphics 9"
        );
        start(false);
        assert!(
            matches!(name("Sample Graphics 9"), PinOutcome::Kept(_)),
            "{case}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The sizes the driver was given stay when the card is named there. Before
/// 0.3.3 the file named none.
#[test]
fn the_drivers_file_keeps_its_sizes() {
    let dir = folder("driver-sizes");
    let (xml, record) = (dir.join("vdd_settings.xml"), dir.join("vdd-pin.txt"));
    for (case, file) in every("vdd_settings.xml") {
        let before = std::fs::read_to_string(&file).unwrap();
        std::fs::copy(&file, &xml).unwrap();
        let outcome = vdd_settings::apply_pin(&xml, &record, true, Some("Sample Graphics 9"));
        assert_eq!(outcome.unwrap(), PinOutcome::Named, "{case}");
        let after = std::fs::read_to_string(&xml).unwrap();
        let sizes = |text: &str| {
            let from = text.find("<resolutions>").unwrap();
            text[from..].split_whitespace().collect::<String>()
        };
        assert_eq!(sizes(&after), sizes(&before), "{case}");
        let named = vdd_settings::named_gpu(&after).unwrap();
        assert_eq!(named.as_deref(), Some("Sample Graphics 9"), "{case}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn what_the_driver_does_with_the_pointer_is_still_known() {
    let dir = folder("pointer");
    for (case, file) in every("vdd-cursor.json") {
        let mine = dir.join("vdd-cursor.json");
        let record = CursorMemory::open(file.clone()).record();
        let mut memory = CursorMemory::open(mine.clone());
        memory.note(record.unwrap_or_else(|| panic!("{case}")));
        assert!(memory.saver.flush(Duration::from_secs(9)));
        assert_eq!(keys(&mine), keys(&file), "{case}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The keyring of Windows or macOS, in a file.
struct InAFile(PathBuf);

impl Keyring for InAFile {
    fn load(&self) -> std::io::Result<Option<Zeroizing<Vec<u8>>>> {
        std::fs::read(&self.0).map(|blob| Some(Zeroizing::new(blob)))
    }
    fn store(&mut self, blob: &[u8]) -> std::io::Result<()> {
        std::fs::write(&self.0, blob)
    }
    fn flush(&mut self) -> std::io::Result<Durability> {
        Ok(Durability::Durable)
    }
}

/// Since 0.4 every device has a key of its own.
#[test]
fn both_devices_keep_their_own_keys() {
    let dir = folder("keys");
    for (case, file) in every("keyring.sample") {
        let (keyring, keys) = (dir.join("keyring.sample"), dir.join("credentials"));
        std::fs::create_dir_all(&keys).unwrap();
        std::fs::copy(&file, &keyring).unwrap();
        for entry in std::fs::read_dir(file.with_file_name("credentials")).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), keys.join(entry.file_name())).unwrap();
        }
        let id = std::fs::read(keys.join("host-id")).unwrap();
        // Twice: what this version makes of them is good for the next start.
        for start in 1..=2 {
            let shared = SharedControl::new(9876, 15_000_000);
            v3::enable_in(&shared, &keys, InAFile(keyring.clone()));
            let paired = v3::paired(&shared).unwrap();
            let paired = paired.unwrap_or_else(|e| panic!("{case}, start {start}: {e:?}"));
            let mut devices: Vec<_> = paired.into_iter().map(|d| (d.slot, d.name)).collect();
            devices.sort();
            let expected = [
                ([0x41; 16], "Sample iPad".to_string()),
                ([0x42; 16], "Sample iPhone".to_string()),
            ];
            assert_eq!(devices, expected, "{case}, start {start}");
            // They know this computer by its id.
            let here = "192.0.2.1:9876".parse().unwrap();
            let code = v3::open_pairing(&shared, here, "Sample").unwrap();
            assert_eq!(
                code.ok().unwrap().host_id[..],
                id[..],
                "{case}, start {start}"
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_list_of_devices_goes_on() {
    let dir = folder("devices");
    let now = 1_800_000_000;
    for (case, file) in every("ipads.json") {
        let mine = dir.join("ipads.json");
        std::fs::copy(&file, &mine).unwrap();
        let ipads = Ipads::open(mine.clone(), false, 1_766_000_000, now);
        assert!(ipads.has_moved(1001) && !ipads.has_moved(1002), "{case}");
        assert!(ipads.takes_older(), "{case}");
        assert_eq!(ipads.not_moved(now), 1, "{case}");
        for saver in ipads.savers() {
            assert!(saver.flush(Duration::from_secs(9)));
        }
        let after = keys(&mine);
        for (key, value) in keys(&file) {
            assert_eq!(after.get(&key), Some(&value), "{case}: {key}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn both_devices_keep_their_side() {
    for (case, file) in every("ipad-sides.json") {
        let desk = Desk::default();
        desk.open(file.parent().unwrap());
        assert_eq!(desk.side(1001), Side::Left, "{case}");
        assert_eq!(desk.side(1002), Side::Above, "{case}");
    }
}

#[cfg(target_os = "macos")]
#[test]
fn both_devices_keep_their_own_screen() {
    for (case, file) in every("display-profiles.json") {
        let mut screens = ProfileStore::at(Some(file.clone()));
        for device in [1001, 1002] {
            let screen = screens.get(device).unwrap_or_else(|| panic!("{case}"));
            let saved = &keys(&file)[&format!("{device:016x}")];
            assert_eq!(&serde_json::to_value(screen).unwrap(), saved, "{case}");
        }
    }
}

#[test]
fn connected_agents_stay_connected_with_the_same_rights() {
    for (case, file) in every("agents.json") {
        let agents = Agents::default();
        agents.open(file.parent().unwrap(), "sample".into());
        let before = keys(&file);
        assert!(agents.on(), "{case}");
        for (agent, name) in [
            (Agent::ClaudeCode, "claude-code"),
            (Agent::Cursor, "cursor"),
        ] {
            let now = serde_json::to_value(agents.connection(agent)).unwrap();
            assert_eq!(now, before["agents"][name], "{case}");
        }
        let mut changes = serde_json::to_value(agents.changes()).unwrap();
        changes.as_array_mut().unwrap().reverse();
        assert_eq!(changes, before["changes"], "{case}");
    }
}
