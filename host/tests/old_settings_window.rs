//! The settings of each released version (`old_settings.rs`), opened by this
//! version's window and saved by it. In a process of its own: it sets the
//! settings folder.
#![cfg(target_os = "macos")]

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use eframe::egui::{accesskit::Role, vec2};
use egui_kittest::kittest::{By, Queryable};
use egui_kittest::Harness;
use eternal_host::control::{CaptureTarget, GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::settings::SettingsFile;
use eternal_host::troubleshooting::Overrides;
use serde_json::{Map, Value};

fn old() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/old")
}

fn keys(file: &Path) -> Map<String, Value> {
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

/// What `main` gives the stream before the window opens.
fn started() -> SharedControl {
    let mut saved = SettingsFile::load();
    let shared = SharedControl::new(9876, (saved.bitrate_mbps * 1_000_000.0) as u32);
    let token = saved.ensure_auth_token().unwrap();
    let mut pairing = shared.pairing.lock();
    pairing.configure(saved.require_pairing, token);
    drop(pairing);
    shared.computer.restore(saved.computer_name.as_deref());
    shared
        .max_dgram
        .store(saved.max_dgram.into(), Ordering::SeqCst);
    *shared.gpu_switch.lock() = saved.gpu_switch;
    shared.vdd_resolutions.lock().normal_text = saved.new_ipads_normal_text;
    *shared.vdd_orientation.lock() = saved.vdd_orientation;
    *shared.listen_on.lock() = saved.listen_on;
    shared
}

/// Every row of both pages of settings is drawn, and none is touched.
fn look_at_the_settings(window: &mut Harness<'_, AnalyzerApp>) {
    // By its name in English, whatever the language.
    let mut open = |id: &'static str, role: Role| {
        let node = window.get(
            By::new()
                .role(role)
                .predicate(move |node| node.author_id() == Some(id)),
        );
        node.click();
        window.run_steps(12);
    };
    open("Settings", Role::Button);
    open("Advanced", Role::Button);
    open("iPad tab", Role::Tab);
    open("More", Role::Button);
    let limit = By::new().role(Role::ComboBox);
    window.get(limit.predicate(|node| node.author_id() == Some("Quality limit")));
}

/// Opens the window for a while, and has it save everything it knows.
fn open_and_save(platform: Platform) -> SharedControl {
    let shared = started();
    let (supervisor_tx, _commands) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(vec2(820.0, 3000.0))
        .with_step_dt(0.25)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, platform));
    window.run_steps(12);
    look_at_the_settings(&mut window);
    // It saves for a new token, and there the same one stands again.
    {
        let mut pairing = shared.pairing.lock();
        let (required, token) = (pairing.required, pairing.token());
        pairing.renew_token().unwrap();
        pairing.configure(required, token);
    }
    window.run_steps(2);
    assert!(!shared.pairing.lock().take_unsaved(), "it was saved");
    shared
}

/// The stream does what the file says, not only the window.
fn the_stream_has(case: &str, shared: &SharedControl, saved: &SettingsFile, platform: Platform) {
    let bitrate = shared.bitrate_bps.load(Ordering::SeqCst);
    assert_eq!(bitrate, (saved.bitrate_mbps * 1e6) as u32, "{case}");
    let fps = shared.target_fps.load(Ordering::SeqCst);
    assert_eq!(fps, saved.target_fps, "{case}");
    // Run on a Mac, the app never asks for one of a PC's encoders.
    let on_a_pc = Overrides::resolve(saved, |_| None).unwrap();
    assert_eq!(on_a_pc.encoder.value, saved.encoder_override, "{case}");
    assert_eq!(on_a_pc.encoder_input.value, saved.encoder_input, "{case}");
    assert_eq!(on_a_pc.max_dgram.value, saved.max_dgram, "{case}");
    assert_eq!(on_a_pc.window.value, saved.window_drawing, "{case}");
    let hevc = shared.hevc_enabled.load(Ordering::SeqCst);
    assert_eq!(hevc, saved.hevc_enabled, "{case}");
    let sound = shared.audio_enabled.load(Ordering::SeqCst);
    assert_eq!(
        sound,
        saved.sound_on_device(platform == Platform::Mac),
        "{case}"
    );
    let captured = CaptureTarget::from_setting(saved.capture_display.as_deref());
    assert_eq!(*shared.capture_target.lock(), captured, "{case}");
    let tablet = shared.tablet_requested.load(Ordering::SeqCst);
    assert_eq!(
        tablet,
        saved.tablet_mode && platform == Platform::Windows,
        "{case}"
    );
    assert_eq!(
        shared.pairing.lock().required,
        saved.require_pairing,
        "{case}"
    );
}

/// What this version decides differently, for a file of an older one.
fn decided(before: &Map<String, Value>, platform: Platform) -> Map<String, Value> {
    let mut decided = Map::new();
    // Read from Windows itself, where this test has nothing.
    decided.insert("start_on_boot".into(), false.into());
    // Mirror has a monitor of its own since 0.4: the one mirrored so far.
    let captured = &before["capture_display"];
    if !before.contains_key("mirror_display") && captured != "virtual" {
        decided.insert("mirror_display".into(), captured.clone());
    }
    if platform == Platform::Mac {
        // A Mac is no graphics tablet yet.
        decided.insert("tablet_mode".into(), false.into());
    }
    decided
}

#[test]
fn the_window_keeps_every_setting() {
    let dir = std::env::temp_dir().join(format!("eternal-old-window-{}", std::process::id()));
    let mine = dir.join("EternalMonitor/settings.json");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::env::set_var("APPDATA", &dir);
    // Nothing answers there: this test asks nobody about updates.
    std::env::set_var("ETERNAL_UPDATE_BASE", "http://127.0.0.1:9");
    let mut lost = Vec::new();
    let mut cases = 0;
    for version in std::fs::read_dir(old()).unwrap() {
        for case in std::fs::read_dir(version.unwrap().path()).unwrap() {
            let file = case.unwrap().path().join("settings.json");
            let name = file.parent().unwrap().strip_prefix(old()).unwrap();
            let name = name.to_string_lossy().into_owned();
            let platform = match name.contains("mac-") {
                true => Platform::Mac,
                false => Platform::Windows,
            };
            std::fs::copy(&file, &mine).unwrap();
            let before = keys(&file);
            let saved = SettingsFile::read(&file).unwrap();
            let shared = open_and_save(platform);
            the_stream_has(&name, &shared, &saved, platform);
            let after = keys(&mine);
            let decided = decided(&before, platform);
            for key in before.keys().chain(decided.keys()) {
                let expected = decided.get(key).or(before.get(key));
                if after.get(key) != expected {
                    lost.push(format!(
                        "{name}: {key} {expected:?} -> {:?}",
                        after.get(key)
                    ));
                }
            }
            cases += 1;
        }
    }
    assert!(cases >= 30, "{cases}");
    assert!(lost.is_empty(), "{}", lost.join("\n"));
    std::fs::remove_dir_all(dir).unwrap();
}
