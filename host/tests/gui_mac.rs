//! The Mac host's window ([`Platform::Mac`]), driven as `gui_snapshots.rs`
//! drives the Windows one. In its own process: both set the settings folder
//! and the shared statistics.
#![cfg(target_os = "macos")]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use eframe::egui::accesskit::Role;
use egui_kittest::{
    kittest::{By, NodeT, Queryable},
    Harness, SnapshotResults,
};
use eternal_host::capture::recovery::CaptureBlock;
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::input::InputBlocked;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_host::virtual_display::SecondScreenStatus;
use eternal_wire::v2::control::{
    ByeReason, ControlMessage, Hello2, ReceiverReport, StreamConfig, FEATURE_CHECKS_UPDATES,
};

struct Fixture;
impl ConfigSource for Fixture {
    fn host_name(&self) -> String {
        "Reference PC".into()
    }
    fn stream_config(&self) -> StreamConfig {
        StreamConfig {
            stream_epoch: 1,
            width: 1920,
            height: 1080,
            fps: 60,
            codec: 1,
            flags: 0,
            bitrate_bps: 15_000_000,
        }
    }
}

fn snapshot(harness: &mut Harness<'_, AnalyzerApp>, shared: &SharedControl, name: &str) {
    harness.run_steps(4);
    mask_pairing_code(harness, shared);
    harness.snapshot(name);
}

/// The production pairing code remains random. Only its six digits are
/// masked; finding the node proves AccessKit exposes the host's actual code.
fn mask_pairing_code(harness: &mut Harness<'_, AnalyzerApp>, shared: &SharedControl) {
    let code = format!("{:06}", shared.pairing.lock().code());
    let shown = format!("{} {}", &code[..3], &code[3..]);
    if let Some(node) = harness.query_by_label(&shown) {
        harness.mask(node.rect());
    }
}

fn nav(harness: &mut Harness<'_, AnalyzerApp>, page: &str) {
    harness.get_by_role_and_label(Role::Button, page).click();
    harness.run_steps(4);
}

/// An iPhone connects over the cable and reports how it receives.
fn connect(shared: &SharedControl) {
    let now = Instant::now();
    let peer = PeerId::usb(7);
    let mut session = shared.session.lock();
    let actions = session.handle_control(
        peer,
        0,
        ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 12,
            listen_port: 9877,
            decoder_caps: 3,
            feature_caps: 3 | FEATURE_CHECKS_UPDATES,
            screen_px_w: 2420,
            screen_px_h: 1668,
            screen_pt_w: 1210,
            screen_pt_h: 834,
            refresh_hz: 120,
            device_name: "iPhone".into(),
            device_id: 7,
            preferred_fps: 60,
            auth_token: [0x11; 16],
            pairing_code: 0,
        }),
        &Fixture,
        now,
    );
    assert_eq!(actions.new_target, Some(peer));
    let session_id = session.session_id().unwrap();
    session.handle_control(
        peer,
        session_id,
        ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: 1,
            highest_seq: 1200,
            frames_complete: 1200,
            frames_dropped: 1,
            frags_received: 970,
            frags_lost: 10,
            frags_repaired: 20,
            jitter_us: 450,
            decode_fps_x10: 599,
            assembler_depth: 0,
            decode_depth: 0,
            e2e_latency_ms_x10: 184,
            rtt_ms_x10: 32,
            nacks_sent: 10,
            audio_packets_lost: 0,
            audio_buffer_ms: 60,
            pointer_shape_id: 0,
        }),
        &Fixture,
        now,
    );
}

/// It says goodbye, as when its user taps Disconnect.
fn disconnect(shared: &SharedControl) {
    let mut session = shared.session.lock();
    let session_id = session.session_id().unwrap();
    session.handle_control(
        PeerId::usb(7),
        session_id,
        ControlMessage::Bye(ByeReason::UserDisconnect),
        &Fixture,
        Instant::now(),
    );
    assert!(session.session_id().is_none());
}

fn pipeline_stats() -> PipelineStats {
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.target_addr = "USB device 7".into();
    stats.pipeline_running = true;
    stats.capture_fps = 60.0;
    stats.encode_fps = 60.0;
    stats.transport_fps = 60.0;
    stats.capture_resolution = (2670, 1878);
    stats.capture_display = "Extended display".into();
    stats.gpu_name = "Apple M1 Max".into();
    stats.codec_name = "h264_videotoolbox".into();
    stats.bitrate_bps = 15_000_000;
    stats.encode_time_us = 1250;
    stats.latency_ms = 18.4;
    stats.bandwidth_mbps = 14.8;
    stats.usb_service_reachable = true;
    stats.usb_devices = 1;
    stats.usb_link_state = "Connected".into();
    // A fixed, plausible encode-time trace so the chart is deterministic.
    stats.encode_time_history = (0..300)
        .map(|i| 1.1 + 0.35 * ((i as f64) * 0.21).sin() + if i % 47 == 0 { 1.6 } else { 0.0 })
        .collect();
    stats
}

fn window(shared: &SharedControl, size: egui::Vec2) -> Harness<'static, AnalyzerApp> {
    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Mac));
    window.run_steps(4);
    window
}

#[test]
fn the_mac_window_offers_what_the_mac_host_does_and_nothing_else() {
    let dir = std::env::temp_dir().join(format!("eternal-gui-mac-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This integration test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, [0x11; 16]);
    *PIPELINE_STATS.lock() = pipeline_stats();
    let mut results = SnapshotResults::new();
    second_screen_switch(&shared, &mut results);
    updates_are_off(&shared, &dir, &mut results);
    windows_only_parts_are_left_out(&shared, &mut results);
    std::fs::remove_dir_all(dir).unwrap();
    results.unwrap();
}

/// What only works on Windows, on a first launch and with every option open:
/// no setup steps, tablet mode, connection check, display driver, graphics
/// card or window drawing rows. A saved tablet mode stays off.
fn windows_only_parts_are_left_out(shared: &SharedControl, results: &mut SnapshotResults) {
    SettingsFile {
        tablet_mode: true,
        feedback_ask_done: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    let mut window = window(shared, egui::vec2(1040.0, 1400.0));
    assert!(!shared.tablet_requested.load(Ordering::SeqCst));
    let absent = |window: &Harness<'_, AnalyzerApp>, labels: &[&str]| {
        for label in labels {
            assert!(window.query_by_label(label).is_none(), "{label}");
        }
    };
    absent(
        &window,
        &["Graphics tablet", "Check connection", "Skip setup"],
    );
    nav(&mut window, "Settings");
    window.get_by_label("Show options").scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Show options").click();
    window.run_steps(4);
    for label in ["Smaller network packets", "Listen on"] {
        window.get_by_label(label);
    }
    absent(
        &window,
        &[
            "Match the iPad's resolution",
            "Orientation",
            "Resolution",
            "Run setup again",
            "Graphics card for EternalMonitor",
            "Window drawing",
            "Video encoder",
            "Encoder input",
            "Keep running in the system tray",
        ],
    );
    no_windows_wording(&mut window, "Settings, options open");
    results.extend_harness(&mut window);
}

/// A Second screen switch, on by default, replaces
/// the mirror / second screen choice, and the line under it says what the
/// device shows. The switch saves `mac_second_screen`; nothing here creates
/// a display or opens System Settings.
fn second_screen_switch(shared: &SharedControl, results: &mut SnapshotResults) {
    SettingsFile {
        check_for_updates: false,
        feedback_ask_done: true,
        star_clicked: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    *shared.capture_block.lock() = None;
    *shared.mac_second_screen.lock() = SecondScreenStatus::Off;
    // As main.rs leaves it on macOS.
    shared.audio_enabled.store(false, Ordering::SeqCst);
    connect(shared);
    let mut window = window(shared, egui::vec2(1040.0, 820.0));
    let second_screen_on = || SettingsFile::load().mac_second_screen;

    assert!(second_screen_on(), "a new install starts with it on");
    window.get_by_label("Starting the second screen");
    assert!(window.query_by_label("Use the iPad as").is_none());
    assert!(window.query_by_label("Stream PC audio").is_none());
    window.get_by_label("Sound isn't available on Mac yet. Your device gets the picture only.");

    *shared.mac_second_screen.lock() = SecondScreenStatus::Mirroring;
    window.run_steps(4);
    window.get_by_label("Mirroring your main display (no device connected)");
    *shared.mac_second_screen.lock() = SecondScreenStatus::NotCapturable(7);
    window.run_steps(4);
    window.get_by_label("Mirroring: macOS didn't list the new display yet");
    *shared.mac_second_screen.lock() = SecondScreenStatus::Active(7);
    window.run_steps(4);
    window.get_by_label("Second screen: on the iPhone (2670×1878)");
    window.get_by_label_contains("Second screen  ·  2670 × 1878");
    snapshot(&mut window, shared, "mac-second-screen");

    // Each permission macOS still wants is one sentence with one button,
    // gone by itself once it is given. Not clicked here: it would open
    // System Settings.
    let settings_buttons = |window: &Harness<'_, AnalyzerApp>| {
        window
            .query_all_by_role_and_label(Role::Button, "Open System Settings")
            .count()
    };
    const CONTROL: &str =
        "Turn on Accessibility for EternalMonitor so your device can control this Mac.";
    const PICTURE: &str =
        "Turn on Screen Recording for EternalMonitor so your device can show this Mac's screen.";
    assert_eq!(settings_buttons(&window), 0);
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    window.run_steps(4);
    window.get_by_label(CONTROL);
    window.get_by_label("Second screen: on the iPhone (2670×1878)");
    assert_eq!(settings_buttons(&window), 1);
    snapshot(&mut window, shared, "mac-accessibility-off");

    // Without the picture too, only the picture is asked for.
    *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
    window.run_steps(4);
    window.get_by_label(PICTURE);
    assert!(window.query_by_label(CONTROL).is_none());
    assert_eq!(settings_buttons(&window), 1);
    window.get_by_label("Streaming to iPhone is paused");
    window.get_by_label("Your Mac can't share its screen yet");
    assert!(window.query_by_label_contains("message above").is_none());
    snapshot(&mut window, shared, "mac-screen-recording-off");
    *shared.capture_block.lock() = None;
    *shared.input_blocked.lock() = Some(InputBlocked::ScreenLocked);
    window.run_steps(4);
    assert_eq!(settings_buttons(&window), 0, "a locked Mac needs nothing");
    *shared.input_blocked.lock() = None;

    window
        .get_by_role_and_label(Role::CheckBox, "Second screen")
        .click();
    window.run_steps(4);
    assert!(!second_screen_on(), "the switch saved the setting");
    window.get_by_label("Off. Your device shows this Mac's main display.");

    // Settings can't turn the test tone on: the switch is disabled, and
    // clicking it changes nothing.
    nav(&mut window, "Settings");
    window.get_by_label("Sound isn't available on Mac yet. Your device gets the picture only.");
    let audio = window.get_by_role_and_label(Role::CheckBox, "Stream Mac audio");
    assert!(audio.accesskit_node().is_disabled());
    audio.click();
    window.run_steps(4);
    assert!(!shared.audio_enabled.load(Ordering::SeqCst));
    no_windows_wording(&mut window, "Settings");
    window.get_by_role_and_label(Role::Button, "Forget all devices");
    assert!(window
        .query_by_label("How the iPad shows your PC")
        .is_none());
    snapshot(&mut window, shared, "mac-settings");
    window.get_by_label("Source code").scroll_to_me();
    window.run_steps(4);
    no_windows_wording(&mut window, "Settings, scrolled down");

    nav(&mut window, "Performance");
    no_windows_wording(&mut window, "Performance");

    // Stream, with the device gone: the empty states and the QR dialog.
    nav(&mut window, "Stream");
    disconnect(shared);
    PIPELINE_STATS.lock().usb_link_state = "Waiting for an iPad".into();
    window.run_steps(4);
    window.get_by_label("Plug in your iPhone or iPad to connect over USB.");
    window.get_by_label("Connect an iPhone or iPad");
    window.get_by_label("Connected device");
    window.get_by_label("Waiting for your iPhone or iPad");
    no_windows_wording(&mut window, "Stream, waiting");
    snapshot(&mut window, shared, "mac-stream-waiting");
    window
        .get_by_role_and_label(Role::Button, "QR code")
        .click();
    window.run_steps(4);
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
    window.run_steps(4);
    no_windows_wording(&mut window, "QR code");
    window.get_by_label("Done").click();
    window.run_steps(4);

    window
        .get_by_role_and_label(Role::Button, "Send feedback")
        .click();
    window.run_steps(4);
    window.get_by_role_and_label(Role::CheckBox, "Include app and Mac details");
    no_windows_wording(&mut window, "Send feedback");
    results.extend_harness(&mut window);
}

/// The Mac host has no updates yet: its window never checks, offers or
/// installs one, even with automatic checks on and a newer version cached,
/// and a version mismatch only says which side is older.
fn updates_are_off(shared: &SharedControl, dir: &std::path::Path, results: &mut SnapshotResults) {
    SettingsFile {
        check_for_updates: true,
        feedback_ask_done: true,
        star_clicked: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    let checked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let state = dir.join("EternalMonitor/update-state.json");
    std::fs::write(
        &state,
        serde_json::json!({
            "checked_at": checked_at,
            "latest": {
                "version": "99.0.0",
                "installer": "https://github.com/sidebandstudio/EternalMonitor/releases/download/v99.0.0/EternalMonitor-Setup.exe",
                "sha256": "0".repeat(64),
            },
            "notified": "99.0.0",
        })
        .to_string(),
    )
    .unwrap();
    let before = (
        std::fs::read(&state).unwrap(),
        std::fs::metadata(&state).unwrap().modified().unwrap(),
    );
    assert!(shared.session.lock().session_id().is_none());

    let mut window = window(shared, egui::vec2(1040.0, 720.0));
    // Well past the time after launch when the Windows window opens its popup.
    eternal_host::gui::set_popup_clock(Some(Instant::now() + Duration::from_secs(60)));
    window.run_steps(4);
    assert!(window
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    assert!(window
        .query_by_label("EternalMonitor 99.0.0 for Windows is available")
        .is_none());
    // The updater never started: it would have rewritten its state file.
    assert_eq!(
        (
            std::fs::read(&state).unwrap(),
            std::fs::metadata(&state).unwrap().modified().unwrap(),
        ),
        before,
        "the update state was read or written"
    );

    nav(&mut window, "Settings");
    window
        .get_by_label("This Mac doesn't update itself yet. Ask for a new build to update it.")
        .scroll_to_me();
    window.run_steps(4);
    for control in [
        "Check for updates automatically",
        "Automatic update checks",
        "Check now",
        "Update now",
    ] {
        assert!(window.query_by_label(control).is_none(), "{control}");
    }

    // This Mac is older than the app: it says so, with nothing to download.
    nav(&mut window, "Stream");
    eternal_host::updates::note_ipad_protocol(3, 3);
    assert_eq!(
        eternal_host::updates::recent_mismatch(),
        Some(eternal_host::updates::OlderSide::Pc)
    );
    window.run_steps(4);
    window.get_by_label("EternalMonitor on this Mac is out of date");
    window.get_by_label(
        "The app on your iPhone or iPad is newer, so they can't connect. Ask for a new EternalMonitor build for this Mac.",
    );
    for offer in [
        "Download from the website",
        "Update now",
        "Check for updates",
    ] {
        assert!(window.query_by_label(offer).is_none(), "{offer}");
    }
    snapshot(&mut window, shared, "mac-version-mismatch");
    window.get_by_role_and_label(Role::Button, "OK").click();
    window.run_steps(4);
    assert!(window
        .query_by_label("EternalMonitor on this Mac is out of date")
        .is_none());

    // The app is older than this Mac.
    eternal_host::updates::note_ipad_protocol(1, 1);
    window.run_steps(4);
    window.get_by_label("Update the app on your iPhone or iPad to connect");
    window.get_by_role_and_label(Role::Button, "OK").click();
    window.run_steps(4);
    assert_eq!(eternal_host::updates::recent_mismatch(), None);
    no_windows_wording(&mut window, "Stream, after a mismatch");
    results.extend_harness(&mut window);
}

/// Fails if the Mac window says "PC" or "Windows", or "iPad" without the
/// iPhone: this computer is a Mac, and its client may be either.
fn no_windows_wording(window: &mut Harness<'_, AnalyzerApp>, page: &str) {
    fn windows_wording(text: &str) -> bool {
        let words = text.split(|c: char| !c.is_alphanumeric());
        let either = text
            .replace("iPhone or iPad", "")
            .replace("iPhone and iPad", "");
        words
            .into_iter()
            .any(|word| word == "PC" || word == "Windows")
            || either.contains("iPad")
    }
    let found: Vec<String> = window
        .query_all(By::new().predicate(|node| node.label().is_some_and(|l| windows_wording(&l))))
        .filter_map(|node| node.accesskit_node().label())
        .collect();
    assert!(found.is_empty(), "{page} says: {found:#?}");
}
