#![cfg(target_os = "macos")]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use eframe::egui::accesskit::Role;
use egui_kittest::{kittest, kittest::Queryable, Harness, SnapshotResults};
use eternal_host::capture::recovery::CaptureBlock;
use eternal_host::control::{GuiControl, SharedControl, SupervisorCommand, TabletLeft, VddStatus};
use eternal_host::gui::AnalyzerApp;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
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

const POPUP_QUIET_MS: u64 = 3000;
/// How far the popup's clock moves between frames.
const FRAME_MS: u64 = 100;

/// The popup's quiet period runs on a clock only these tests move, so how
/// long a frame takes never decides whether the popup waited.
static POPUP_CLOCK: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

fn start_popup_clock() {
    let now = Instant::now();
    *POPUP_CLOCK.lock().unwrap() = Some(now);
    eternal_host::gui::set_popup_clock(Some(now));
}

fn popup_clock() -> Instant {
    POPUP_CLOCK
        .lock()
        .unwrap()
        .expect("the fixture starts the popup clock")
}

fn advance_popup_clock(millis: u64) {
    let mut clock = POPUP_CLOCK.lock().unwrap();
    let now = clock.expect("the fixture starts the popup clock") + Duration::from_millis(millis);
    *clock = Some(now);
    eternal_host::gui::set_popup_clock(Some(now));
}

fn popup_shown(harness: &Harness<'_, AnalyzerApp>) -> bool {
    harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_some()
}

/// The popup opens once no iPad has been connected for the quiet period.
fn wait_for_popup(harness: &mut Harness<'_, AnalyzerApp>) {
    let deadline = popup_clock() + Duration::from_millis(POPUP_QUIET_MS + 7000);
    while !popup_shown(harness) {
        assert!(popup_clock() < deadline, "the popup never opened");
        advance_popup_clock(FRAME_MS);
        harness.run_steps(1);
    }
    harness.run_steps(4);
}

/// Draws a frame every [`FRAME_MS`] of the popup's clock for `millis` and
/// checks the popup stays closed in each one within the quiet period after
/// `seen`, when the app last saw an iPad (or launched). With `ipad`
/// connected, every frame is checked, and each one moves `seen` on.
/// Returns it.
fn no_popup_for(
    harness: &mut Harness<'_, AnalyzerApp>,
    mut seen: Instant,
    ipad: bool,
    millis: u64,
    why: &str,
) -> Instant {
    let quiet = Duration::from_millis(POPUP_QUIET_MS);
    let end = popup_clock() + Duration::from_millis(millis);
    let mut checked = 0;
    loop {
        if ipad {
            seen = popup_clock();
        }
        harness.run_steps(1);
        if ipad || popup_clock() < seen + quiet {
            assert!(!popup_shown(harness), "{why}");
            checked += 1;
        }
        if popup_clock() >= end {
            break;
        }
        advance_popup_clock(FRAME_MS);
    }
    assert!(checked > 0, "no frame fell within the quiet period: {why}");
    seen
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

/// Isolated settings, a cached update notice and one connected USB iPad.
fn fixture() -> (std::path::PathBuf, SharedControl) {
    let dir = std::env::temp_dir().join(format!("eternal-gui-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This integration test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    // The popup's quiet period after an iPad leaves, shortened from 20 s.
    std::env::set_var("ETERNAL_UPDATE_POPUP_QUIET_MS", POPUP_QUIET_MS.to_string());
    start_popup_clock();
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
    .save()
    .unwrap();
    let checked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let latest = serde_json::json!({
        "checked_at": checked_at,
        "latest": {
            "version": "99.0.0",
            "installer": "https://github.com/sidebandstudio/EternalMonitor/releases/download/v99.0.0/EternalMonitor-Setup.exe",
            "sha256": "0".repeat(64),
        },
        // Already announced, so the test never shows a Windows notification.
        "notified": "99.0.0",
    });
    std::fs::write(
        dir.join("EternalMonitor/update-state.json"),
        latest.to_string(),
    )
    .unwrap();

    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, [0x11; 16]);
    *PIPELINE_STATS.lock() = pipeline_stats();
    (dir, shared)
}

fn connect_ipad(shared: &SharedControl) {
    connect_named(shared, "Test iPad Pro", 10, 20);
}

fn connect_named(shared: &SharedControl, device_name: &str, frags_lost: u32, frags_repaired: u32) {
    // A 0.3.2 or later iPad app.
    connect_app(
        shared,
        device_name,
        frags_lost,
        frags_repaired,
        3 | FEATURE_CHECKS_UPDATES,
    );
}

fn connect_app(
    shared: &SharedControl,
    device_name: &str,
    frags_lost: u32,
    frags_repaired: u32,
    feature_caps: u16,
) {
    connect_app_at(
        shared,
        device_name,
        frags_lost,
        frags_repaired,
        feature_caps,
        Instant::now(),
    );
}

/// As [`connect_app`], connected at `now`.
fn connect_app_at(
    shared: &SharedControl,
    device_name: &str,
    frags_lost: u32,
    frags_repaired: u32,
    feature_caps: u16,
    now: Instant,
) {
    let peer = PeerId::usb(7);
    let mut session = shared.session.lock();
    let actions = session.handle_control(
        peer,
        0,
        ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            // Each app connects afresh rather than retransmitting.
            client_nonce: 12 + u32::from(feature_caps),
            listen_port: 9877,
            decoder_caps: 3,
            feature_caps,
            screen_px_w: 2420,
            screen_px_h: 1668,
            screen_pt_w: 1210,
            screen_pt_h: 834,
            refresh_hz: 120,
            device_name: device_name.into(),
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
            frags_lost,
            frags_repaired,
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

/// The connected iPad says goodbye, as when its user taps Disconnect.
fn disconnect_ipad(shared: &SharedControl) {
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

/// Another receiver report from the connected iPad, with cumulative counters.
fn report(shared: &SharedControl, frags_received: u32, frags_lost: u32) {
    let mut session = shared.session.lock();
    let session_id = session.session_id().unwrap();
    session.handle_control(
        PeerId::usb(7),
        session_id,
        ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: 1,
            frags_received,
            frags_lost,
            decode_fps_x10: 599,
            e2e_latency_ms_x10: 184,
            rtt_ms_x10: 32,
            audio_buffer_ms: 60,
            ..Default::default()
        }),
        &Fixture,
        Instant::now(),
    );
}

fn pipeline_stats() -> PipelineStats {
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.target_addr = "USB device 7".into();
    stats.pipeline_running = true;
    stats.capture_fps = 60.0;
    stats.encode_fps = 60.0;
    stats.transport_fps = 60.0;
    stats.capture_resolution = (1920, 1080);
    stats.capture_display = "Extended display".into();
    stats.gpu_name = "Reference NVIDIA GPU".into();
    stats.codec_name = "h264_nvenc".into();
    stats.bitrate_bps = 15_000_000;
    stats.encode_time_us = 1250;
    stats.latency_ms = 18.4;
    stats.bandwidth_mbps = 14.8;
    stats.usb_service_reachable = true;
    stats.usb_devices = 1;
    stats.usb_link_state = "Connected".into();
    stats.audio = eternal_host::audio::AudioStats::started("PC headphones");
    stats.audio.kbps = 128.0;
    stats.audio.packets_per_sec = 50.0;
    // A fixed, plausible encode-time trace so the chart is deterministic.
    stats.encode_time_history = (0..300)
        .map(|i| 1.1 + 0.35 * ((i as f64) * 0.21).sin() + if i % 47 == 0 { 1.6 } else { 0.0 })
        .collect();
    stats
}

fn harness(
    shared: &SharedControl,
    size: egui::Vec2,
    pixels_per_point: f32,
) -> Harness<'static, AnalyzerApp> {
    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    harness_with(shared, size, pixels_per_point, supervisor_tx)
}

/// As [`harness`], sending the window's Start and Stop to `supervisor_tx`.
fn harness_with(
    shared: &SharedControl,
    size: egui::Vec2,
    pixels_per_point: f32,
    supervisor_tx: std::sync::mpsc::Sender<SupervisorCommand>,
) -> Harness<'static, AnalyzerApp> {
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(pixels_per_point)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::new(cc, control));
    harness.run_steps(4);
    harness
}

#[test]
fn stream_settings_pairing_and_recovery_are_visible_and_operable() {
    let (dir, shared) = fixture();
    a_sign_in_start_goes_to_the_taskbar(&shared, &dir);
    minimised_work_goes_on(&shared, &dir);
    connect_ipad(&shared);
    let mut harness = harness(&shared, egui::vec2(1040.0, 1180.0), 1.0);

    // The names below are also what scripts/win/Inspect-Host.ps1 reads
    // through UI Automation on the reference PC.
    for label in [
        "Streaming to Test iPad Pro",
        "Connected iPad",
        "Test iPad Pro",
        "3.2 ms",
        "18.4 ms",
        "59.9 fps",
        "1.00%",
        "2.00%",
        "60 ms",
        "Decode rate",
        "Repaired fragments",
        "Pairing",
        "USB connection",
        "PC audio",
        "Require pairing",
        "Stream PC audio",
        "192.0.2.10:9876",
    ] {
        harness.get_by_label(label);
    }
    assert!(harness.query_by_label("Waiting for an iPad").is_none());
    // Mirror or second screen is chosen at the top of Stream, by the same
    // names the iPad uses.
    harness.get_by_label("Use the iPad as");
    harness.get_by_label("Mirror my screen");
    harness.get_by_label("Connection");
    // 1% of fragments lost in the fixture.
    harness.get_by_label("Good");
    harness.get_by_label_contains("Streaming PC headphones");
    snapshot(&mut harness, &shared, "stream-connected");

    harness.get_by_label("Check connection").click();
    harness.run_steps(5);
    for label in [
        "Connection check",
        "Windows Firewall",
        "App compatibility",
        "Check again",
        "Get help",
    ] {
        harness.get_by_label(label);
    }
    snapshot(&mut harness, &shared, "connection-check");
    harness.get_by_label("Get help").click();
    harness.run_steps(5);
    harness.get_by_label("Open in my email app");
    harness.get_by_label("Close").click();
    harness.run_steps(4);
    assert!(harness.query_by_label("Connection check").is_none());

    let old_code = shared.pairing.lock().code();
    harness.get_by_label("New code").click();
    harness.run_steps(4);
    assert_ne!(shared.pairing.lock().code(), old_code);

    harness.get_by_label("Graphics tablet").click();
    harness.run_steps(4);
    assert!(shared.tablet_requested.load(Ordering::SeqCst));
    assert!(SettingsFile::load().tablet_mode);
    harness.get_by_label("Map to");
    harness.get(kittest::by().role(Role::ComboBox).value("Main display"));
    harness.get_by_label("Round-trip time");
    assert!(harness.query_by_label("Frame rate").is_none());
    assert!(harness.query_by_label("Decode rate").is_none());
    assert!(harness.query_by_label("Stream PC audio").is_none());
    snapshot(&mut harness, &shared, "graphics-tablet");
    harness.get_by_label("Mirror my screen").click();
    harness.run_steps(4);
    assert!(!shared.tablet_requested.load(Ordering::SeqCst));
    assert!(!SettingsFile::load().tablet_mode);
    harness.get_by_label("Decode rate");

    harness
        .get_by_role_and_label(Role::Button, "QR code")
        .click();
    harness.run_steps(4);
    // Opening the dialog refreshes the LAN address. Restore the fixed
    // fixture after exercising that action, before the deterministic image.
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
    harness.run_steps(4);
    harness.get_by_label("Scan to connect");
    harness.get_by_label("QR CODE");
    snapshot(&mut harness, &shared, "pairing-qr");
    harness.get_by_label("Done").click();
    harness.run_steps(4);
    assert!(harness.query_by_label("Scan to connect").is_none());

    nav(&mut harness, "Performance");
    harness.get_by_label("Uptime");
    harness.get_by_label("Encode time");
    snapshot(&mut harness, &shared, "performance");

    nav(&mut harness, "Settings");
    harness.get_by_label("TROUBLESHOOTING");
    harness.get_by_label("120").click();
    harness.run_steps(4);
    assert_eq!(shared.target_fps.load(Ordering::SeqCst), 120);
    // Encoder input sits under Troubleshooting, closed until clicked.
    assert!(harness.query_by_label("Encoder input").is_none());
    harness.get_by_label("Show options").scroll_to_me();
    harness.run_steps(4);
    harness.get_by_label("Show options").click();
    harness.run_steps(4);
    harness.get_by_label("Encoder input");
    harness.get_by_label("BGRA").scroll_to_me();
    harness.run_steps(4);
    harness.get_by_label("BGRA").click();
    harness.run_steps(4);
    assert_eq!(
        *shared.encoder_input.lock(),
        eternal_host::encoder::input::EncoderInput::Bgra
    );
    // Encoder input applies on restart, so the page asks for one.
    harness
        .get_by_label("Restart the stream to apply your changes")
        .scroll_to_me();
    harness.run_steps(4);
    snapshot(&mut harness, &shared, "settings");

    // The second screen's size, remembered for this iPad, then its own again.
    let resolution = |value: &'static str| kittest::by().role(Role::ComboBox).value(value);
    let record = dir.join("EternalMonitor").join("vdd-resolutions.json");
    shared.vdd_resolutions.lock().path = Some(record.clone());
    for (open, pick, chosen) in [
        ("2420 × 1668 (native)", "1814 × 1250", Some((1814, 1250))),
        ("1814 × 1250", "2420 × 1668 (native)", None),
    ] {
        harness.get(resolution(open)).click();
        harness.run_steps(4);
        harness.get_by_label("1920 × 1200 (16:10)");
        harness.get_by_label(pick).click();
        harness.run_steps(4);
        harness.get(resolution(pick));
        assert_eq!(shared.vdd_resolutions.lock().choices.chosen(7), chosen);
        // Written on the saver's thread.
        let saver = shared.vdd_resolutions.lock().saver.clone();
        assert!(saver.flush(std::time::Duration::from_secs(10)));
        let saved = eternal_host::vdd_settings::ResolutionChoices::load(&record);
        assert_eq!(saved.chosen(7), chosen);
    }
    // The open list: the iPad's nine sizes, 1814 × 1250 chosen.
    harness.get(resolution("2420 × 1668 (native)")).click();
    harness.run_steps(4);
    harness.get_by_label("1814 × 1250").click();
    harness.run_steps(4);
    harness.get(resolution("1814 × 1250")).click();
    harness.run_steps(4);
    for size in [
        "2420 × 1668 (native)",
        "1614 × 1112",
        "1210 × 834",
        "970 × 668",
        "870 × 600",
        "1920 × 1080 (16:9)",
        "1920 × 1200 (16:10)",
        "2048 × 1536 (4:3)",
    ] {
        harness.get_by_label(size);
    }
    snapshot(&mut harness, &shared, "settings-resolution-open");
    harness.get_by_label("2420 × 1668 (native)").click();
    harness.run_steps(4);
    harness.get(resolution("2420 × 1668 (native)"));
    assert_eq!(shared.vdd_resolutions.lock().choices.chosen(7), None);

    // General sits below the fold of the Settings page.
    harness
        .get_by_label("Automatic update checks")
        .scroll_to_me();
    harness.run_steps(4);
    assert!(harness.query_by_label("Update now").is_none());
    harness.get_by_label("Automatic update checks").click();
    harness.run_steps(4);
    // The banner sits above every page, Settings included.
    harness.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    harness.get_by_label("Windows 99.0.0 is available.");
    // The popup waits for the Stream page, and while the iPad streams, since
    // this window may be on the screen the iPad shows.
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    nav(&mut harness, "Stream");
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    // Nor over another dialog: the stream ends while Send feedback is open.
    harness
        .get_all_by_role_and_label(Role::Button, "Send feedback")
        .next()
        .expect("the sidebar button")
        .click();
    harness.run_steps(4);
    harness.get_by_label("Tell us how it's going");
    disconnect_ipad(&shared);
    harness.run_steps(4);
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    harness.get_by_label("Close").click();
    wait_for_popup(&mut harness);
    {
        let popup = harness.get_by_role_and_label(Role::Dialog, "Update ready");
        popup.get_by_label("EternalMonitor 99.0.0 is ready");
        popup.get_by_label("Updating is highly recommended.");
        popup.get_by_label("Update now opens the download page.");
        popup.get_by_role_and_label(Role::Button, "Update now");
    }
    snapshot(&mut harness, &shared, "update-popup");
    // A stream that starts puts it away for now; it isn't a Later.
    connect_ipad(&shared);
    harness.run_steps(4);
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    harness.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    disconnect_ipad(&shared);
    wait_for_popup(&mut harness);
    harness
        .get_by_role_and_label(Role::Dialog, "Update ready")
        .get_by_label("Later")
        .click();
    harness.run_steps(4);
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    connect_ipad(&shared);
    harness.run_steps(4);
    // Later hides the popup for three days, not the banner.
    nav(&mut harness, "Settings");
    nav(&mut harness, "Stream");
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    harness.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    // Setup did not install this test binary, so Update now only opens the
    // download page.
    harness.get_by_label_contains("Update now opens the download page.");
    assert!(harness
        .query_by_label_contains("EternalMonitor restarts")
        .is_none());
    harness.get_by_role_and_label(Role::Button, "Update now");
    snapshot(&mut harness, &shared, "update-banner");
    harness.get_by_label("Later").click();
    harness.run_steps(4);
    assert!(harness.query_by_label("Later").is_none());

    harness.get_by_label("Restart now").click();
    harness.run_steps(4);
    assert!(harness
        .query_by_label("Restart the stream to apply your changes")
        .is_none());

    PIPELINE_STATS.lock().using_software_fallback = true;
    *shared.vdd_status.lock() = VddStatus::TaskFailed;
    harness.run_steps(4);
    harness.get_by_label("Video is using the processor instead of the graphics card");
    harness.get_by_label("The second screen couldn't start, so your main screen is mirrored");
    harness.get_by_label("Download installer");
    // Encoder input is still BGRA from above, so the notice offers to undo it.
    harness.get_by_label("Use recommended settings");
    snapshot(&mut harness, &shared, "software-and-display-task-failure");
    harness.get_by_label("Use recommended settings").click();
    harness.run_steps(4);
    assert_eq!(
        *shared.encoder_input.lock(),
        eternal_host::encoder::input::EncoderInput::Automatic
    );

    // Windows keeping the screen from the app is explained until frames
    // flow again.
    *shared.capture_block.lock() = Some(CaptureBlock::SecureDesktop);
    harness.run_steps(4);
    harness.get_by_label("Your PC is showing the lock screen or a permission prompt");
    *shared.capture_block.lock() = None;
    harness.run_steps(4);
    assert!(harness
        .query_by_label("Your PC is showing the lock screen or a permission prompt")
        .is_none());

    // Choosing Second screen applies at once: no separate restart prompt.
    *shared.vdd_status.lock() = VddStatus::WaitingForClient;
    PIPELINE_STATS.lock().using_software_fallback = false;
    // Let the notices disappear first, so the click lands where the choice is.
    harness.run_steps(4);
    harness.get_by_label("Second screen").click();
    harness.run_steps(4);
    assert_eq!(
        *shared.capture_target.lock(),
        eternal_host::control::CaptureTarget::VirtualExtended
    );
    assert!(harness
        .query_by_label("Restart the stream to apply your changes")
        .is_none());
    harness.get_by_label_contains("as soon as it connects");

    // The Connection rating follows the latest interval. After a million
    // clean fragments, 8,000 received and 2,000 lost is a bad interval even
    // though the session total is 0.2% loss.
    report(&shared, 1_000_000, 10);
    harness.run_steps(4);
    harness.get_by_label("Excellent");
    report(&shared, 1_008_000, 2_010);
    harness.run_steps(4);
    harness.get_by_label("Poor");

    // One set of snapshot results for every window this test opened.
    let mut results = SnapshotResults::new();
    results.extend_harness(&mut harness);
    feedback_and_star(&shared, &dir, &mut results);
    long_feedback_keeps_its_buttons_on_screen(&shared, &mut results);

    // This iPad app works but can't tell its user about updates. A 0.3.2 or
    // later app, as above, gets no such notice.
    assert!(harness
        .query_by_label("Your iPad app is out of date")
        .is_none());
    connect_app(&shared, "Test iPad Pro", 10, 20, 3);
    harness.run_steps(4);
    harness.get_by_label("Your iPad app is out of date");
    harness.get_by_label("Update it in TestFlight. It's highly recommended.");
    harness.get_by_label("OK").click();
    harness.run_steps(4);
    assert!(harness
        .query_by_label("Your iPad app is out of date")
        .is_none());
    popup_waits_while_the_ipad_has_a_session(&shared, &dir, &mut results);
    disconnect_ipad(&shared);
    popup_waits_after_launch(&shared, &dir, &mut results);
    update_arrives_while_feedback_is_open(&shared, &dir, &mut results);
    troubleshooting_and_hybrid_notice(&shared, &dir, &mut results);
    reset_keeps_environment_overrides(&shared, &dir, &mut results);
    waiting_for_the_port_can_be_stopped(&shared, &mut results);
    mapping_the_tablet_leaves_the_mirrored_screen_alone(&shared);
    an_ipad_that_cannot_be_a_tablet_ends_that_mode(&shared);
    code_pairing_pause_says_why_and_resumes(&shared, &mut results);
    setup_shows_the_code_pairing_pause(&shared, &mut results);
    listen_on_is_chosen_and_reset(&shared, &dir, &mut results);
    pairing_off_is_warned(&shared, &dir, &mut results);
    a_vpn_address_gets_a_home_network_hint(&shared);
    std::fs::remove_dir_all(dir).unwrap();
    results.unwrap();
}

/// The window as eframe runs it: `logic` at every pass, `ui` only while it
/// is not minimised, and minimise and restore followed as a real window
/// follows them.
struct Window {
    app: AnalyzerApp,
    minimised: bool,
    minimise_asks: usize,
    restore_asks: usize,
}

impl eframe::App for Window {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        if !self.minimised {
            self.app.ui(ui, frame);
        }
        for command in ui.ctx().viewport(|viewport| viewport.commands.clone()) {
            match command {
                egui::ViewportCommand::Minimized(true) => {
                    self.minimise_asks += 1;
                    self.minimised = true;
                }
                egui::ViewportCommand::Minimized(false) => {
                    self.restore_asks += 1;
                    self.minimised = false;
                }
                _ => {}
            }
        }
    }
}

/// A [`Window`], minimised from its first frame when `minimised`.
fn window(
    shared: &SharedControl,
    sign_in: Option<eternal_host::gui::ShowRequests>,
    minimised: bool,
) -> Harness<'static, Window> {
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx: std::sync::mpsc::channel().0,
    };
    let mut window = Harness::builder()
        .with_size(egui::vec2(1040.0, 900.0))
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(move |cc| {
            let app = AnalyzerApp::new(cc, control);
            Window {
                app: match sign_in {
                    Some(show_requests) => app.started_at_sign_in(show_requests),
                    None => app,
                },
                minimised,
                minimise_asks: 0,
                restore_asks: 0,
            }
        });
    set_focus(&mut window, true);
    follow(&mut window);
    window
}

/// The next pass sees the window as minimised or not, as eframe reports it.
fn follow(window: &mut Harness<'_, Window>) {
    let minimised = window.state().minimised;
    window
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .minimized = Some(minimised);
}

fn set_focus(window: &mut Harness<'_, Window>, focused: bool) {
    window
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .focused = Some(focused);
}

/// The user minimises or restores the window from the taskbar.
fn user_minimises(window: &mut Harness<'_, Window>, minimised: bool) {
    window.state_mut().minimised = minimised;
    follow(window);
}

/// Steps `windows` together for `millis` of real time; `at` runs first in
/// each round, with the time since the start.
fn run_together(
    windows: &mut [&mut Harness<'_, Window>],
    millis: u64,
    mut at: impl FnMut(Duration, &mut [&mut Harness<'_, Window>]),
) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(millis) {
        at(start.elapsed(), windows);
        for window in windows.iter_mut() {
            window.step();
            follow(window);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A window Windows started at sign-in goes to the taskbar, once, after it
/// is confirmed drawing (about 3 s of frames and an answered screenshot),
/// unless the user took it first: a later launch, focus the user gave, a
/// restore. Runs first: before it, no window in this process was confirmed
/// drawing.
fn a_sign_in_start_goes_to_the_taskbar(shared: &SharedControl, dir: &std::path::Path) {
    // No update is known, so no update notice shows.
    let update_state = dir.join("EternalMonitor/update-state.json");
    let known = std::fs::read(&update_state).unwrap();
    std::fs::remove_file(&update_state).unwrap();

    // Drawing is confirmed at the earliest 3 s after the first window's first
    // frame, however slowly the windows below are built. Each user action
    // is done as soon as its window allows, so all come before that.

    // The user clicks another window, then this one's taskbar button. Built
    // first: focus counts from 1 s after the window's first frame, and
    // its first frame starts the 3 s.
    let mut focused_again = window(shared, Some(Box::new(|| false)), false);
    let built = Instant::now();
    set_focus(&mut focused_again, false);
    while built.elapsed() < Duration::from_millis(1100) {
        focused_again.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    set_focus(&mut focused_again, true);
    focused_again.step();
    assert_eq!(
        focused_again.state().minimise_asks,
        0,
        "drawing was confirmed before the user's focus: this setup took over 3 s"
    );
    // The user starts EternalMonitor from its shortcut as this one opens.
    let mut started_again = window(shared, Some(Box::new(|| true)), false);
    // The user minimises this one as it opens, then restores it.
    let mut restored = window(shared, Some(Box::new(|| false)), true);
    restored.step();
    user_minimises(&mut restored, false);
    restored.step();
    let mut quiet = window(shared, Some(Box::new(|| false)), false);
    let mut by_hand = window(shared, None, false);
    quiet.get_by_label("Pairing");
    let mut windows = [
        &mut quiet,
        &mut started_again,
        &mut focused_again,
        &mut restored,
        &mut by_hand,
    ];
    // Until drawing is confirmed and well after.
    run_together(&mut windows, 8000, |_, _| {});
    assert_eq!(quiet.state().minimise_asks, 1, "nothing to show");
    assert!(quiet.state().minimised);
    assert_eq!(started_again.state().minimise_asks, 0, "started again");
    assert_eq!(
        focused_again.state().minimise_asks,
        0,
        "focused by the user"
    );
    assert_eq!(restored.state().minimise_asks, 0, "restored by the user");
    assert_eq!(by_hand.state().minimise_asks, 0, "started by hand");

    // A warning is on screen (another program holds the stream port): it
    // stays.
    {
        use eternal_host::startup::port;
        let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        let held = holder.local_addr().unwrap().port();
        assert!(!port::check(held));
        let mut with_warning = window(shared, Some(Box::new(|| false)), false);
        run_together(&mut [&mut with_warning], 1000, |_, _| {});
        assert_eq!(with_warning.state().minimise_asks, 0);
        with_warning.get_by_label("Another program is using EternalMonitor's network port");
        drop(holder);
        assert!(port::check(held));
    }

    // The feedback ask is on screen: it is no reason to stay.
    feedback_ask_due(true);
    let mut with_ask = window(shared, Some(Box::new(|| false)), false);
    assert_eq!(with_ask.state().minimise_asks, 1);
    user_minimises(&mut with_ask, false);
    run_together(&mut [&mut with_ask], 300, |_, _| {});
    with_ask.get_by_label("How's EternalMonitor working for you? :)");
    feedback_ask_due(false);

    a_warning_in_the_grace_brings_the_window_back(shared);
    std::fs::write(&update_state, known).unwrap();
}

/// Settings with three long sessions and the ask never answered, so the
/// feedback ask shows while no iPad is connected; or the fixture's.
fn feedback_ask_due(due: bool) {
    SettingsFile {
        check_for_updates: false,
        feedback_sessions: if due { 3 } else { 0 },
        ..Default::default()
    }
    .save()
    .unwrap();
}

/// For 30 s after going to the taskbar, a warning that appears brings the
/// window back once, though nothing draws it; not once the user restored
/// it, and the feedback ask never does.
fn a_warning_in_the_grace_brings_the_window_back(shared: &SharedControl) {
    use eternal_host::startup::port;
    // An iPad is connected at sign-in, so the ask is hidden; it leaves in
    // the grace and the ask shows.
    feedback_ask_due(true);
    connect_ipad(shared);
    let mut asked = window(shared, Some(Box::new(|| false)), false);
    assert_eq!(asked.state().minimise_asks, 1);
    follow(&mut asked);
    run_together(&mut [&mut asked], 300, |_, _| {});
    disconnect_ipad(shared);
    run_together(&mut [&mut asked], 1000, |_, _| {});
    assert_eq!(asked.state().restore_asks, 0, "the feedback ask");
    assert!(asked.state().minimised);
    feedback_ask_due(false);

    // Drawing is confirmed by now: both go to the taskbar at once.
    let mut minimised = window(shared, Some(Box::new(|| false)), false);
    let mut taken = window(shared, Some(Box::new(|| false)), false);
    assert_eq!(minimised.state().minimise_asks, 1);
    assert_eq!(taken.state().minimise_asks, 1);
    follow(&mut minimised);
    follow(&mut taken);
    run_together(&mut [&mut minimised, &mut taken], 500, |_, _| {});
    // The user restores one and minimises it again.
    user_minimises(&mut taken, false);
    run_together(&mut [&mut taken], 300, |_, _| {});
    user_minimises(&mut taken, true);
    run_together(&mut [&mut minimised, &mut taken], 300, |_, _| {});
    assert_eq!(minimised.state().restore_asks, 0);

    // Another program takes the stream port, as the supervisor finds.
    let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let held = holder.local_addr().unwrap().port();
    assert!(!port::check(held));
    run_together(&mut [&mut minimised, &mut taken], 1000, |_, _| {});
    assert_eq!(minimised.state().restore_asks, 1);
    assert!(!minimised.state().minimised);
    minimised.get_by_label("Another program is using EternalMonitor's network port");
    assert_eq!(taken.state().restore_asks, 0);
    assert!(taken.state().minimised);
    drop(holder);
    assert!(port::check(held));
}

/// Minimised, the window runs no UI pass, but what must go on does.
fn minimised_work_goes_on(shared: &SharedControl, dir: &std::path::Path) {
    use eternal_host::gpu_preference::{Diagnosis, Preference, SwitchRecord};
    let mut minimised = window(shared, None, true);
    let run = |window: &mut Harness<'_, Window>| run_together(&mut [window], 500, |_, _| {});

    // Capture records how a graphics card switch went: it is saved.
    let mut record = SwitchRecord::new(
        None,
        None,
        Preference::PowerSaving,
        "AMD Radeon(TM) 780M Graphics",
    );
    record.checking = false;
    record.failed = true;
    *shared.gpu_switch.lock() = Some(record.clone());
    run(&mut minimised);
    assert_eq!(settings_file(dir).gpu_switch, Some(record));

    // A streaming session reaches 5 minutes: it counts toward the
    // feedback ask.
    assert_eq!(settings_file(dir).feedback_sessions, 0);
    let six_minutes_ago = Instant::now() - Duration::from_secs(6 * 60);
    connect_app_at(
        shared,
        "Test iPad Pro",
        10,
        20,
        3 | FEATURE_CHECKS_UPDATES,
        six_minutes_ago,
    );
    run(&mut minimised);
    assert_eq!(settings_file(dir).feedback_sessions, 1);
    disconnect_ipad(shared);
    assert!(minimised.state().minimised);

    // A restart asked for just before minimising finishes: here it could
    // not start a copy, so its hold on updates ends.
    *shared.capture_block.lock() = Some(CaptureBlock::UnsupportedOnThisGpu);
    *shared.gpu_diagnosis.lock() = Some(Diagnosis {
        screen_gpu: "AMD Radeon(TM) 780M Graphics".into(),
        app_gpu: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        preference: Some(Preference::PowerSaving),
    });
    let mut restarting = window(shared, None, false);
    restarting
        .get_by_role_and_label(Role::Button, "Restart EternalMonitor")
        .click();
    restarting.step();
    user_minimises(&mut restarting, true);
    run(&mut restarting);
    assert_eq!(shared.handoff.holder(), None);

    *shared.gpu_switch.lock() = None;
    *shared.gpu_diagnosis.lock() = None;
    *shared.capture_block.lock() = None;
    run(&mut minimised);
    // The fixture's settings, for the tests after this one.
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
    .save()
    .unwrap();
}

/// Too many wrong codes pause code pairing. The Stream page says why and
/// what still works, and Resume code pairing gives a new code at once.
fn code_pairing_pause_says_why_and_resumes(shared: &SharedControl, results: &mut SnapshotResults) {
    pause_code_pairing(shared);
    let paused_code = shared.pairing.lock().code();
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    window.get_by_label(CODE_PAIRING_PAUSED);
    assert!(window.query_by_label("New code").is_none());
    window.snapshot("stream-code-pairing-paused");
    results.extend_harness(&mut window);

    window.get_by_label("Resume code pairing").click();
    window.run_steps(4);
    assert!(shared
        .pairing
        .lock()
        .code_pairing_paused(Instant::now())
        .is_none());
    assert_ne!(shared.pairing.lock().code(), paused_code);
    assert!(window.query_by_label("Resume code pairing").is_none());
    window.get_by_label("New code");
}

/// Setup's Pair step says the same in place of the code, beside the QR
/// code, and Resume code pairing shows a new code there.
fn setup_shows_the_code_pairing_pause(shared: &SharedControl, results: &mut SnapshotResults) {
    pause_code_pairing(shared);
    let paused_code = shared.pairing.lock().code();
    let mut window = harness(shared, egui::vec2(820.0, 560.0), 1.0);
    nav(&mut window, "Settings");
    window.get_by_label("Run setup again").scroll_to_me();
    window.run_steps(4);
    nav(&mut window, "Run setup again");
    for _ in 0..4 {
        nav(&mut window, "Next");
    }
    // The Pair step looks up the LAN address, like the QR dialog. Put the
    // fixed fixture back for a deterministic image.
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
    window.run_steps(4);
    window.get_by_label("Connect your iPad");
    window.get_by_label(CODE_PAIRING_PAUSED);
    let shown = |code: u32| {
        let code = format!("{code:06}");
        format!("{} {}", &code[..3], &code[3..])
    };
    assert!(window.query_by_label(&shown(paused_code)).is_none());
    window.snapshot("setup-pair-code-pairing-paused");
    results.extend_harness(&mut window);

    window.get_by_label("Resume code pairing").click();
    window.run_steps(4);
    assert!(shared
        .pairing
        .lock()
        .code_pairing_paused(Instant::now())
        .is_none());
    let code = shared.pairing.lock().code();
    assert_ne!(code, paused_code);
    assert!(window.query_by_label("Resume code pairing").is_none());
    window.get_by_label(&shown(code));
    nav(&mut window, "Done");
}

const CODE_PAIRING_PAUSED: &str = "Too many wrong codes were typed, so code pairing is paused for 10 more minutes. The QR code and USB still work. Resuming gives a new code.";

/// Too many wrong codes, as from iPads on the network, pause code pairing.
fn pause_code_pairing(shared: &SharedControl) {
    let now = Instant::now();
    let mut pairing = shared.pairing.lock();
    let wrong = pairing.code() % 999_999 + 1;
    for n in 0..eternal_host::pairing::CODE_BUDGET as u32 {
        let peer = PeerId::udp(std::net::SocketAddr::from((
            [192, 0, 2, 100 + n as u8],
            50000,
        )));
        let hello = Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 900 + n,
            listen_port: 50000,
            decoder_caps: 3,
            feature_caps: 0,
            screen_px_w: 2420,
            screen_px_h: 1668,
            screen_pt_w: 1210,
            screen_pt_h: 834,
            refresh_hz: 120,
            device_name: "Unknown iPad".into(),
            device_id: 99,
            preferred_fps: 60,
            auth_token: [0; 16],
            pairing_code: wrong,
        };
        assert!(pairing.authorize(peer, &hello, now).is_err());
    }
    assert!(pairing.code_pairing_paused(now).is_some());
}

/// Turning pairing off in Settings says what that allows, until it is on
/// again.
fn pairing_off_is_warned(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    let warning = "Pairing is off, so any iPad on your network can connect, and use this PC's mouse and keyboard, without a code. Turn it on unless every device on this network is yours.";
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    nav(&mut window, "Settings");
    let switch = || kittest::by().role(Role::CheckBox).label("Require pairing");
    window.get(switch()).scroll_to_me();
    window.run_steps(4);
    assert!(window.query_by_label(warning).is_none());
    window.get(switch()).click();
    window.run_steps(4);
    assert!(!shared.pairing.lock().required);
    assert!(!settings_file(dir).require_pairing);
    window.get_by_label(warning).scroll_to_me();
    window.run_steps(4);
    snapshot(&mut window, shared, "settings-pairing-off");
    results.extend_harness(&mut window);
    window.get(switch()).click();
    window.run_steps(4);
    assert!(shared.pairing.lock().required);
    assert!(window.query_by_label(warning).is_none());
}

/// Listen on offers each network with its address, and Tailscale. A choice
/// moves the Address row to that network and asks for a restart, a network
/// that isn't connected says so, and Reset puts All networks back.
fn listen_on_is_chosen_and_reset(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    use eternal_host::network::{set_test_adapters, Adapter, Kind, ListenOn};
    let adapter = |name: &str, kind, ip: [u8; 4]| Adapter {
        name: name.into(),
        kind,
        up: true,
        gateway: kind != Kind::Vpn,
        ipv4: vec![ip.into()],
    };
    let wifi = adapter("Wi-Fi", Kind::Wifi, [192, 168, 1, 20]);
    set_test_adapters(Some(vec![
        wifi.clone(),
        adapter("Tailscale", Kind::Vpn, [100, 80, 1, 2]),
    ]));
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    nav(&mut window, "Settings");
    let toggle = |window: &mut Harness<'_, AnalyzerApp>, label: &str| {
        window.get_by_label(label).scroll_to_me();
        window.run_steps(4);
        window.get_by_label(label).click();
        window.run_steps(4);
    };
    toggle(&mut window, "Show options");
    let listen = |value: &'static str| kittest::by().role(Role::ComboBox).value(value);
    window
        .get(listen("All networks (Automatic)"))
        .scroll_to_me();
    window.run_steps(4);
    window.get(listen("All networks (Automatic)")).click();
    window.run_steps(4);
    window.get_by_label("Wi-Fi (192.168.1.20)");
    window.get_by_label("Tailscale only (100.80.1.2)").click();
    window.run_steps(4);
    assert_eq!(*shared.listen_on.lock(), ListenOn::Tailscale);
    assert_eq!(settings_file(dir).listen_on, ListenOn::Tailscale);
    assert_eq!(PIPELINE_STATS.lock().listen_addr, "100.80.1.2:9876");
    window.get_by_label("Restart the stream to apply your changes");
    assert!(window
        .query_by_label_contains("isn't connected now")
        .is_none());

    // Tailscale goes away: the row says what still works.
    set_test_adapters(Some(vec![wifi]));
    toggle(&mut window, "Hide options");
    toggle(&mut window, "Show options");
    window.get(listen("Tailscale only (not connected)"));
    window.get_by_label(
        "That network isn't connected now. Until it is, iPads can connect over USB only.",
    );
    window
        .get_by_label("Reset troubleshooting settings")
        .scroll_to_me();
    window.run_steps(4);
    snapshot(&mut window, shared, "settings-listen-on");
    results.extend_harness(&mut window);

    window.get_by_label("Reset").scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Reset").click();
    window.run_steps(4);
    assert_eq!(*shared.listen_on.lock(), ListenOn::All);
    assert_eq!(settings_file(dir).listen_on, ListenOn::All);
    set_test_adapters(None);
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
}

/// Tailscale owns the default route. The Address row, its Copy and the QR
/// code keep the address they always had; one line adds the Wi-Fi's IP,
/// without the port, for the iPad's PC address field.
fn a_vpn_address_gets_a_home_network_hint(shared: &SharedControl) {
    use eternal_host::network::{set_test_adapters, Adapter, Kind};
    let vpn = "100.80.1.2:9876";
    let hint = "If that doesn't connect and your iPad is on the same network as this PC, use 192.168.1.20 as the PC address.";
    PIPELINE_STATS.lock().listen_addr = vpn.into();
    let adapter = |kind, ip: [u8; 4]| Adapter {
        name: format!("{kind:?}"),
        kind,
        up: true,
        gateway: true,
        ipv4: vec![ip.into()],
    };
    set_test_adapters(Some(vec![
        adapter(Kind::Vpn, [100, 80, 1, 2]),
        adapter(Kind::Wifi, [192, 168, 1, 20]),
    ]));
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    // The adapters are listed off the window's thread.
    let deadline = Instant::now() + Duration::from_secs(10);
    while window.query_by_label(hint).is_none() {
        assert!(Instant::now() < deadline, "the hint never showed");
        std::thread::sleep(Duration::from_millis(10));
        window.run_steps(1);
    }
    // The iPad has a Port field of its own: the hint gives the IP alone.
    assert!(window.query_by_label_contains("192.168.1.20:").is_none());
    window.get_by_label(vpn);
    window.get_by_label("Copy address").click();
    window.step();
    assert_eq!(copied_text(&window).as_deref(), Some(vpn));

    // Opening the QR code resolves the address as it always has.
    window
        .get_by_role_and_label(Role::Button, "QR code")
        .click();
    window.run_steps(4);
    assert_eq!(
        PIPELINE_STATS.lock().listen_addr,
        eternal_host::gui::detect_local_ip(9876)
    );
    // The code encodes the address under it, the shown one.
    PIPELINE_STATS.lock().listen_addr = vpn.into();
    window.run_steps(4);
    window.get_by_label("Scan to connect");
    assert_eq!(window.get_all_by_label(vpn).count(), 2);
    window.get_by_label("Done").click();
    window.run_steps(4);

    // Shown on the Wi-Fi itself: nothing more.
    PIPELINE_STATS.lock().listen_addr = "192.168.1.20:9876".into();
    let deadline = Instant::now() + Duration::from_secs(10);
    while window
        .query_by_label_contains("as the PC address")
        .is_some()
    {
        assert!(Instant::now() < deadline, "the hint stayed");
        std::thread::sleep(Duration::from_millis(10));
        window.run_steps(1);
    }
    set_test_adapters(None);
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
}

/// Another program holds the stream port: the Stream page says so and
/// offers Stop, which cancels the start that would follow. Start streaming
/// comes back once the port is free.
fn waiting_for_the_port_can_be_stopped(shared: &SharedControl, results: &mut SnapshotResults) {
    use eternal_host::startup::port;
    let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let held = holder.local_addr().unwrap().port();
    PIPELINE_STATS.lock().pipeline_running = false;
    // As the supervisor checks before a start.
    assert!(!port::check(held));
    let (supervisor_tx, supervisor_rx) = std::sync::mpsc::channel();
    let mut window = harness_with(shared, egui::vec2(1040.0, 900.0), 1.0, supervisor_tx);
    window.get_by_label("Another program is using EternalMonitor's network port");
    window.get_by_label("Waiting for the stream port…");
    assert!(window
        .query_by_role_and_label(Role::Button, "Start streaming")
        .is_none());
    assert!(window
        .query_by_role_and_label(Role::Button, "Restart")
        .is_none());
    // The port is random; its text is masked after it is checked, out to
    // the banner's edge whatever its width.
    window.run_steps(4);
    mask_pairing_code(&mut window, shared);
    let body = format!("uses port {held}.");
    let body = window.get_by_label_contains(&body).rect();
    window.mask(body.with_max_x(990.0));
    window.snapshot("stream-waiting-for-port");
    results.extend_harness(&mut window);

    // pipeline_running is false here, just as when the previous workers
    // are stopping. A mode change still needs to reach the supervisor.
    for label in ["Graphics tablet", "Mirror my screen"] {
        window.get_by_label(label).click();
        window.run_steps(4);
        assert_eq!(supervisor_rx.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    }

    window.get_by_role_and_label(Role::Button, "Stop").click();
    window.run_steps(4);
    assert_eq!(supervisor_rx.try_recv(), Ok(SupervisorCommand::Stop));

    drop(holder);
    assert!(port::check(held));
    window.run_steps(4);
    assert!(window
        .query_by_label("Another program is using EternalMonitor's network port")
        .is_none());
    assert!(window
        .query_by_role_and_label(Role::Button, "Stop")
        .is_none());
    window.get_by_role_and_label(Role::Button, "Start streaming");
    PIPELINE_STATS.lock().pipeline_running = true;
}

/// Where the tablet draws and which screen Mirror shares are two choices.
fn mapping_the_tablet_leaves_the_mirrored_screen_alone(shared: &SharedControl) {
    use eternal_host::control::CaptureTarget;
    let before = SettingsFile::load();
    let mut saved = before.clone();
    saved.capture_display = Some(r"\\.\DISPLAY2".into());
    saved.tablet_display = Some(r"\\.\DISPLAY3".into());
    saved.save().unwrap();
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    let shares = || shared.capture_target.lock().clone();
    let maps_to = || shared.tablet_target.lock().clone();
    let mirrored = CaptureTarget::Output(r"\\.\DISPLAY2".into());
    assert_eq!(shares(), mirrored);
    window.get_by_label("Graphics tablet").click();
    window.run_steps(4);
    assert_eq!(shares(), mirrored);
    assert_eq!(maps_to(), CaptureTarget::Output(r"\\.\DISPLAY3".into()));
    let picker = kittest::by().role(Role::ComboBox);
    window.get(picker.value("DISPLAY3 (not connected)")).click();
    window.run_steps(4);
    window.get_by_label("Main display").click();
    window.run_steps(4);
    assert_eq!(shares(), mirrored);
    assert_eq!(maps_to(), CaptureTarget::PrimaryAuto);
    assert_eq!(SettingsFile::load().tablet_display, None);
    window.get_by_label("Mirror my screen").click();
    window.run_steps(4);
    assert_eq!(shares(), mirrored);
    assert_eq!(SettingsFile::load().capture_display, saved.capture_display);
    before.save().unwrap();
    *shared.capture_target.lock() = CaptureTarget::from_setting(before.capture_display.as_deref());
}

/// The transport leaves the tablet mode for it, whether or not the window is
/// there yet. The Stream page says why, for that connection, and the PC stays
/// out of that mode.
fn an_ipad_that_cannot_be_a_tablet_ends_that_mode(shared: &SharedControl) {
    let before = SettingsFile::load();
    let why = "The app on this iPad can't be a graphics tablet yet.";
    for before_the_window in [true, false] {
        let mut saved = before.clone();
        saved.tablet_mode = true;
        saved.save().unwrap();
        shared.tablet_requested.store(true, Ordering::SeqCst);
        let left = TabletLeft { ipad: Some(7) };
        if before_the_window {
            shared.leave_tablet(left);
        }
        let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
        if !before_the_window {
            window.run_steps(2);
            assert!(SettingsFile::load().tablet_mode);
            shared.leave_tablet(left);
        }
        connect_app(shared, "Test iPad Pro", 10, 20, 3);
        window.run_steps(4);
        assert!(!SettingsFile::load().tablet_mode, "it stays that way");
        assert!(!shared.tablet_requested.load(Ordering::SeqCst));
        window.get_by_label(why);

        // The next connection has nothing to explain.
        connect_ipad(shared);
        window.run_steps(4);
        assert!(window.query_by_label(why).is_none());
        assert!(!SettingsFile::load().tablet_mode);
    }
    disconnect_ipad(shared);
    before.save().unwrap();
}

/// A hybrid laptop: the panel on the Radeon iGPU, EternalMonitor on the
/// NVIDIA card (the 0.3.3 field case).
fn hybrid_laptop() -> eternal_host::gpu_preference::GpuFacts {
    use eternal_host::gpu_preference::{Adapter, GpuFacts};
    GpuFacts {
        adapters: vec![
            Adapter {
                id: (0, 0x2222),
                name: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
            },
            Adapter {
                id: (0, 0x1111),
                name: "AMD Radeon(TM) 780M Graphics".into(),
            },
        ],
        power_saving: Some((0, 0x1111)),
        high_performance: Some((0, 0x2222)),
        screens: vec![
            (r"\\.\DISPLAY1".into(), (0, 0x1111)),
            (r"\\.\DISPLAY2".into(), (0, 0x2222)),
        ],
    }
}

/// Settings > Troubleshooting on a hybrid laptop, and the Stream page
/// notice that moves EternalMonitor onto the card its screen is wired to.
/// Nothing here writes Windows settings: off Windows the graphics card
/// setting can't be saved and a restart can't start, which the test checks.
fn troubleshooting_and_hybrid_notice(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    use eternal_host::gpu_preference::{Diagnosis, Preference, SwitchRecord};
    *shared.gpu_facts.lock() = Some(hybrid_laptop());
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    nav(&mut window, "Settings");
    window.get_by_label("Show options").scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Show options").click();
    window.run_steps(4);
    for label in [
        "Graphics card for EternalMonitor",
        "Window drawing",
        "Video encoder",
        "Sharper video format (HEVC)",
        "Smaller network packets",
        "Reset troubleshooting settings",
        "EternalMonitor runs on the NVIDIA GeForce RTX 5060 Laptop GPU now.",
        "DISPLAY1 is connected to the AMD Radeon(TM) 780M Graphics.",
    ] {
        window.get_by_label(label);
    }
    // Every choice starts at Automatic.
    let graphics_card = || {
        kittest::by()
            .role(Role::ComboBox)
            .value("Automatic (Windows decides)")
    };
    window.get(graphics_card());
    window
        .get_by_label("Graphics card for EternalMonitor")
        .scroll_to_me();
    window.run_steps(4);
    snapshot(&mut window, shared, "settings-troubleshooting");

    // Picking a card waits for a restart, which Windows needs.
    window.get(graphics_card()).click();
    window.run_steps(4);
    window
        .get_by_label("Power saving (AMD Radeon 780M)")
        .click();
    window.run_steps(4);
    window.get_by_label("Windows applies this when EternalMonitor starts again.");
    window.get_by_label("Restart EternalMonitor").click();
    window.run_steps(4);
    // Saved before any restart; refused here, so nothing restarts.
    window.get_by_label_contains("Couldn't save the graphics card setting");
    assert!(window
        .query_by_label("EternalMonitor couldn't restart by itself")
        .is_none());
    // Smaller packets is the VPN size; Reset puts it back.
    window
        .get_by_label("Use smaller network packets")
        .scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Use smaller network packets").click();
    window.run_steps(4);
    assert_eq!(shared.max_dgram.load(Ordering::SeqCst), 1200);
    assert_eq!(settings_file(dir).max_dgram, 1200);
    window.get_by_label("Reset").click();
    window.run_steps(4);
    assert_eq!(shared.max_dgram.load(Ordering::SeqCst), 1400);
    assert_eq!(settings_file(dir).max_dgram, 1400);
    assert_eq!(
        settings_file(dir).window_drawing,
        eternal_host::troubleshooting::WindowDrawing::Automatic
    );
    results.extend_harness(&mut window);

    // Windows won't share the panel from the NVIDIA card.
    *shared.capture_block.lock() = Some(CaptureBlock::UnsupportedOnThisGpu);
    *shared.gpu_diagnosis.lock() = Some(Diagnosis {
        screen_gpu: "AMD Radeon(TM) 780M Graphics".into(),
        app_gpu: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        preference: Some(Preference::PowerSaving),
    });
    let mut window = harness(shared, egui::vec2(1040.0, 720.0), 1.0);
    window
        .get_by_label("Windows won't share this screen from the graphics card EternalMonitor uses");
    window.get_by_label_contains("Your screen is connected to the AMD Radeon(TM) 780M Graphics");
    snapshot(&mut window, shared, "stream-hybrid-switch");
    window
        .get_by_role_and_label(Role::Button, "Use the AMD Radeon 780M")
        .click();
    window.run_steps(4);
    // Off Windows the setting can't be saved: nothing restarts, and no
    // switch is recorded.
    window.get_by_label_contains("Couldn't save the graphics card setting");
    assert!(window
        .query_by_label("EternalMonitor couldn't restart by itself")
        .is_none());
    assert!(shared.gpu_switch.lock().is_none());
    assert!(settings_file(dir).gpu_switch.is_none());
    results.extend_harness(&mut window);

    // After the restart Windows still refused: another app picks the card.
    let mut record = SwitchRecord::new(
        None,
        None,
        Preference::PowerSaving,
        "AMD Radeon(TM) 780M Graphics",
    );
    record.checking = false;
    record.failed = true;
    let mut window = harness(shared, egui::vec2(1040.0, 720.0), 1.0);
    // Capture records the outcome while the window is open.
    *shared.gpu_switch.lock() = Some(record);
    window.run_steps(4);
    window.get_by_label("Another app is choosing EternalMonitor's graphics card");
    window.get_by_role_and_label(Role::Button, "Undo the change");
    window.get_by_role_and_label(Role::Button, "Restart EternalMonitor");
    assert!(window
        .query_by_role_and_label(Role::Button, "Use the AMD Radeon 780M")
        .is_none());
    snapshot(&mut window, shared, "stream-hybrid-overridden");
    // The window saved the record capture changed.
    assert!(settings_file(dir)
        .gpu_switch
        .is_some_and(|record| record.failed));
    // While an update hands over, Restart and Undo wait for it, say so and
    // change nothing.
    shared
        .handoff
        .claim(eternal_host::handoff::Handoff::Update)
        .unwrap();
    let before = shared.gpu_switch.lock().clone();
    for button in ["Restart EternalMonitor", "Undo the change"] {
        window.get_by_role_and_label(Role::Button, button).click();
        window.run_steps(4);
        window.get_by_label("An update is installing; try again in a minute.");
        assert!(window.query_by_label("Restarting EternalMonitor").is_none());
        assert!(window
            .query_by_label_contains("Couldn't save the graphics card setting")
            .is_none());
        assert_eq!(*shared.gpu_switch.lock(), before);
    }
    // The update went back to waiting: the line goes.
    shared
        .handoff
        .release(eternal_host::handoff::Handoff::Update);
    window.run_steps(4);
    assert!(window
        .query_by_label("An update is installing; try again in a minute.")
        .is_none());
    // The user changed the card in the NVIDIA app and restarts. Off Windows
    // no copy starts: the window stays and says how to restart by hand.
    window
        .get_by_role_and_label(Role::Button, "Restart EternalMonitor")
        .click();
    for _ in 0..200 {
        window.run_steps(1);
        if window
            .query_by_label("EternalMonitor couldn't restart by itself")
            .is_some()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    window.get_by_label("EternalMonitor couldn't restart by itself");
    window.get_by_label("Quit EternalMonitor and open it again.");
    window.get_by_role_and_label(Role::Button, "Quit EternalMonitor");
    snapshot(&mut window, shared, "stream-restart-failed");
    results.extend_harness(&mut window);

    *shared.gpu_switch.lock() = None;
    *shared.gpu_diagnosis.lock() = None;
    *shared.capture_block.lock() = None;
    *shared.gpu_facts.lock() = None;
}

/// Reset clears the saved Troubleshooting choices only: a value an
/// environment variable sets stays in effect, and its row still says so.
fn reset_keeps_environment_overrides(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    use eternal_host::encoder::input::EncoderInput;
    use eternal_host::troubleshooting::WindowDrawing;
    let before = settings_file(dir);
    SettingsFile {
        encoder_override: Some("h264_qsv".into()),
        encoder_input: EncoderInput::Bgra,
        hevc_enabled: true,
        max_dgram: 1200,
        window_drawing: WindowDrawing::Vulkan,
        ..before.clone()
    }
    .save()
    .unwrap();
    let vars = [
        ("ETERNAL_ENCODER", "h264_amf"),
        ("ETERNAL_INPUT", "bgra"),
        ("ETERNAL_HEVC", "1"),
        ("ETERNAL_MAX_DGRAM", "1000"),
    ];
    for (name, value) in vars {
        std::env::set_var(name, value);
    }
    // As main applies them before the window opens.
    shared.max_dgram.store(1000, Ordering::SeqCst);
    let mut window = harness(shared, egui::vec2(1040.0, 900.0), 1.0);
    nav(&mut window, "Settings");
    window.get_by_label("Show options").scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Show options").click();
    window.run_steps(4);
    window.get_by_label("Reset").scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Reset").click();
    window.run_steps(4);
    // The saved choices are back to Automatic.
    let saved = settings_file(dir);
    assert_eq!(saved.encoder_override, None);
    assert_eq!(saved.encoder_input, EncoderInput::default());
    assert!(!saved.hevc_enabled);
    assert_eq!(saved.max_dgram, 1400);
    assert_eq!(saved.window_drawing, WindowDrawing::Automatic);
    // What runs is still what the variables say.
    assert_eq!(shared.max_dgram.load(Ordering::SeqCst), 1000);
    assert_eq!(shared.encoder_override.lock().as_deref(), Some("h264_amf"));
    assert_eq!(*shared.encoder_input.lock(), EncoderInput::Bgra);
    assert!(shared.hevc_enabled.load(Ordering::SeqCst));
    window.get_by_label_contains("Set by ETERNAL_MAX_DGRAM on this PC");
    // Nothing the variables fix asks for a stream restart.
    nav(&mut window, "Stream");
    assert!(window
        .query_by_label("Restart the stream to apply your changes")
        .is_none());
    results.extend_harness(&mut window);

    for (name, _) in vars {
        std::env::remove_var(name);
    }
    before.save().unwrap();
    shared.max_dgram.store(1400, Ordering::SeqCst);
    *shared.encoder_override.lock() = None;
    *shared.encoder_input.lock() = EncoderInput::default();
    shared.hevc_enabled.store(false, Ordering::SeqCst);
}

/// The session, not the pipeline, says whether an iPad is there: a capture
/// or encoder restart, a display change or the second screen attaching stops
/// the pipeline briefly while the iPad stays connected. A USB link that drops
/// and comes back, again and again, never flashes the popup either.
fn popup_waits_while_the_ipad_has_a_session(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    let checked_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::fs::write(
        dir.join("EternalMonitor/update-state.json"),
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
    SettingsFile {
        check_for_updates: true,
        feedback_ask_done: true,
        star_clicked: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    connect_ipad(shared);
    let launched = popup_clock();
    let mut window = harness(shared, egui::vec2(1040.0, 720.0), 1.0);
    window.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    #[cfg(debug_assertions)]
    {
        window.state_mut().preview_setup_copy();
        window.run_steps(4);
        window.get_by_label("Update after streaming").click();
        window.run_steps(4);
        window.get_by_label("EternalMonitor update queued on this PC");
        window.get_by_label("When the stream ends, Windows will ask for permission to install. Stop and update ends the stream now.");
        window.get_by_label("Stop and update");
        window.get_by_label("Cancel").click();
        window.run_steps(4);
        window.get_by_label("Update after streaming");
    }
    let mut seen = no_popup_for(&mut window, launched, true, 200, "the iPad is streaming");

    // The pipeline restarts; the session stays. Longer than the quiet period.
    PIPELINE_STATS.lock().pipeline_running = false;
    seen = no_popup_for(
        &mut window,
        seen,
        true,
        POPUP_QUIET_MS + 1000,
        "the iPad is still connected while the stream restarts",
    );
    #[cfg(debug_assertions)]
    window.get_by_label("Update after streaming");
    PIPELINE_STATS.lock().pipeline_running = true;
    seen = no_popup_for(&mut window, seen, true, 200, "the stream is back");

    // Three USB drops, each followed by the iPad reconnecting.
    for _ in 0..3 {
        shared.session.lock().link_lost(PeerId::usb(7).link);
        no_popup_for(&mut window, seen, false, 300, "the iPad is reconnecting");
        connect_ipad(shared);
        seen = no_popup_for(&mut window, seen, true, 100, "the iPad reconnected");
    }
    // It stays away this time: the popup opens after the quiet period.
    shared.session.lock().link_lost(PeerId::usb(7).link);
    no_popup_for(
        &mut window,
        seen,
        false,
        500,
        "too soon after the iPad left",
    );
    wait_for_popup(&mut window);
    window
        .get_by_role_and_label(Role::Dialog, "Update ready")
        .get_by_label("Later")
        .click();
    window.run_steps(4);
    connect_ipad(shared);
    results.extend_harness(&mut window);
}

/// An update known at launch waits the quiet period too: after a login
/// start, a USB iPad connects within seconds and may mirror this window.
fn popup_waits_after_launch(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    let state = dir.join("EternalMonitor/update-state.json");
    let mut cached: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    cached["popup"] = serde_json::Value::Null;
    cached["later"] = serde_json::Value::Null;
    std::fs::write(&state, cached.to_string()).unwrap();
    let launched = popup_clock();
    let mut window = harness(shared, egui::vec2(1040.0, 720.0), 1.0);
    window.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    no_popup_for(
        &mut window,
        launched,
        false,
        POPUP_QUIET_MS - 1000,
        "too soon after launch",
    );
    wait_for_popup(&mut window);
    window
        .get_by_role_and_label(Role::Dialog, "Update ready")
        .get_by_label("Later")
        .click();
    window.run_steps(4);
    results.extend_harness(&mut window);
}

/// A check that finds an update while Send feedback is open on Stream, with
/// no iPad connected: the popup waits for the panel to close, so there is
/// never more than one dialog.
fn update_arrives_while_feedback_is_open(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    use std::io::{BufRead, BufReader, Write};
    // A site that answers the check at once.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let manifest = serde_json::json!({
        "schema": 1,
        "windows": {
            "version": "99.1.0",
            "installer": format!("{base}/releases/download/v99.1.0/EternalMonitor-Setup.exe"),
            "sha256": "0".repeat(64),
        },
    })
    .to_string();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        while reader.read_line(&mut line).unwrap_or(0) > 2 {
            line.clear();
        }
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{manifest}",
            manifest.len()
        );
    });
    // Never checked, so the window checks as it opens; already announced,
    // so no notification. The check waits until Send feedback is open:
    // its request times out after 10 s, which drawing the panel on a
    // loaded machine can take.
    eternal_host::updates::hold_checks(true);
    std::fs::write(
        dir.join("EternalMonitor/update-state.json"),
        serde_json::json!({ "notified": "99.1.0" }).to_string(),
    )
    .unwrap();
    SettingsFile {
        check_for_updates: true,
        feedback_ask_done: true,
        star_clicked: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    std::env::set_var("ETERNAL_UPDATE_BASE", &base);
    let mut window = harness(shared, egui::vec2(1040.0, 720.0), 1.0);
    std::env::remove_var("ETERNAL_UPDATE_BASE");
    window
        .get_all_by_role_and_label(Role::Button, "Send feedback")
        .next()
        .expect("the sidebar button")
        .click();
    window.run_steps(4);
    window.get_by_label("Tell us how it's going");
    eternal_host::updates::hold_checks(false);
    // Only a backstop for a check that never finishes.
    let deadline = Instant::now() + Duration::from_secs(120);
    while window
        .query_by_label("EternalMonitor 99.1.0 for Windows is available")
        .is_none()
    {
        assert!(Instant::now() < deadline, "the check never finished");
        std::thread::sleep(Duration::from_millis(50));
        window.run_steps(1);
    }
    window.run_steps(4);
    // Past the quiet period, so only the open panel keeps the popup away.
    for frame in 0..(POPUP_QUIET_MS / FRAME_MS + 5) {
        advance_popup_clock(FRAME_MS);
        window.run_steps(1);
        assert!(
            window.query_by_label("Tell us how it's going").is_some(),
            "Send feedback closed by itself after {frame} frames"
        );
        assert!(
            window
                .query_by_role_and_label(Role::Dialog, "Update ready")
                .is_none(),
            "the popup must not open over Send feedback (frame {frame})"
        );
    }
    window.get_by_label("Close").click();
    wait_for_popup(&mut window);
    window
        .get_by_role_and_label(Role::Dialog, "Update ready")
        .get_by_label("EternalMonitor 99.1.0 is ready");
    results.extend_harness(&mut window);
}

/// The text the last frame copied, if any.
fn copied_text(harness: &Harness<'_, AnalyzerApp>) -> Option<String> {
    harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
}

/// The link the last frame opened, if any.
fn opened_url(harness: &Harness<'_, AnalyzerApp>) -> Option<String> {
    harness
        .output()
        .platform_output
        .commands
        .iter()
        .find_map(|command| match command {
            egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
            _ => None,
        })
}

fn settings_file(dir: &std::path::Path) -> SettingsFile {
    let text = std::fs::read_to_string(dir.join("EternalMonitor/settings.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

/// A long message never pushes the dialog's buttons out of the window, at
/// the smallest window size or the default one.
fn long_feedback_keeps_its_buttons_on_screen(
    shared: &SharedControl,
    results: &mut SnapshotResults,
) {
    let message = (1..=35)
        .map(|n| format!("Line {n}: the picture stutters when I drag a window."))
        .collect::<Vec<_>>()
        .join("\n");
    for (name, size) in [
        ("feedback-panel-long-minimum", egui::vec2(820.0, 560.0)),
        ("feedback-panel-long", egui::vec2(1040.0, 720.0)),
    ] {
        let mut window = harness(shared, size, 1.0);
        nav(&mut window, "Settings");
        window
            .get_all_by_role_and_label(Role::Button, "Send feedback")
            .next()
            .expect("the sidebar button")
            .click();
        window.run_steps(4);
        window.get_by_role(Role::MultilineTextInput).click();
        window.run_steps(2);
        window
            .get_by_role(Role::MultilineTextInput)
            .type_text(&message);
        window.run_steps(6);
        // The box keeps the caret in view as typing goes on.
        window.get_by_role(Role::MultilineTextInput).type_text("!");
        window.run_steps(6);
        let typed = window
            .get_by_role(Role::MultilineTextInput)
            .value()
            .unwrap_or_default();
        assert_eq!(typed.lines().count(), 35, "{typed}");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        for label in [
            "Open in my email app",
            "Copy message",
            "Copy with logs",
            "Close",
        ] {
            let rect = window.get_by_role_and_label(Role::Button, label).rect();
            assert!(
                screen.contains_rect(rect),
                "{name}: {label} at {rect:?} is outside {screen:?}"
            );
        }
        window.get_by_label("Tell us how it's going");
        window.get_by_label("No email app? Write to").hover();
        window.run_steps(4);
        snapshot(&mut window, shared, name);
        results.extend_harness(&mut window);
    }
}

/// Send feedback, the one-time ask after three long sessions, and the GitHub
/// star card in the sidebar.
fn feedback_and_star(shared: &SharedControl, dir: &std::path::Path, results: &mut SnapshotResults) {
    let size = egui::vec2(1040.0, 720.0);
    let mut window = harness(shared, size, 1.0);
    let star = window.get_by_role_and_label(Role::Button, "Enjoying EternalMonitor?");
    // In the sidebar footer, above Send feedback.
    let feedback = window.get_by_role_and_label(Role::Button, "Send feedback");
    assert!(star.rect().right() <= 224.0 && star.rect().bottom() <= feedback.rect().top());
    snapshot(&mut window, shared, "sidebar-star");
    window
        .get_by_role_and_label(Role::Button, "Enjoying EternalMonitor?")
        .hover();
    window.run_steps(20);
    snapshot(&mut window, shared, "sidebar-star-hover");

    // Settings has Send feedback next to Source code. The panel opens over
    // Settings, where no random pairing code shows through.
    nav(&mut window, "Settings");
    let links: Vec<_> = window
        .get_all_by_role_and_label(Role::Button, "Send feedback")
        .collect();
    assert_eq!(links.len(), 2);
    window.get_by_label("Source code").scroll_to_me();
    window.run_steps(4);
    snapshot(&mut window, shared, "settings-about");

    // The diagnostics line is in words, without field names or ids. Uploads
    // are not configured in tests.
    window
        .get_by_role_and_label(Role::CheckBox, "Automatically share diagnostics")
        .scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Sharing diagnostics isn't available in this build.");
    assert!(window.query_by_label_contains("queue_dropped").is_none());
    snapshot(&mut window, shared, "settings-diagnostics");
    window.get_by_label("Source code").scroll_to_me();
    window.run_steps(4);

    // The panel: kind, message, details and the ways to send.
    window
        .get_all_by_role_and_label(Role::Button, "Send feedback")
        .find(|node| node.rect().left() > 224.0)
        .expect("the Settings link")
        .click();
    window.run_steps(4);
    window.get_by_label("Tell us how it's going");
    window.get_by_label("SEND FEEDBACK");
    window.get_by_label("Problem");
    window.get_by_label("Idea");
    window.get_by_label("No email app? Write to");
    window.get_by_label_contains("To include logs, click Copy with logs");
    window.get_by_label_contains("We're a small studio");
    // The details say what is sent: the setup, never the iPad's name.
    window.get_by_label_contains("Second screen, USB, iPad 2420 × 1668 at 120 Hz");
    window.get_by_label("Something I like").click();
    window.run_steps(4);
    window.get_by_label("Thank you! Hearing what works keeps a small studio going.");
    let text = window.get_by_role(Role::MultilineTextInput);
    text.click();
    window.run_steps(2);
    window
        .get_by_role(Role::MultilineTextInput)
        .type_text("Drawing on the iPad in Krita feels great.");
    window.get_by_label("No email app? Write to").hover();
    window.run_steps(4);
    snapshot(&mut window, shared, "feedback-panel");

    window.get_by_label("Copy message").click();
    window.step();
    let copied = copied_text(&window).expect("Copy message copies");
    let version = env!("CARGO_PKG_VERSION");
    let subject = format!("Subject: EternalMonitor {version} for Windows: Something I like");
    assert!(
        copied.starts_with(&format!("To: hello@sideband.studio\n{subject}")),
        "{copied}"
    );
    assert!(copied.contains("Drawing on the iPad in Krita feels great."));
    assert!(copied.contains("Setup: Second screen, USB, iPad 2420 × 1668 at 120 Hz"));
    assert!(!copied.contains("Test iPad Pro") && !copied.contains("192.0.2.10"));
    window.run_steps(4);
    window.get_by_label("Copied. Paste it into an email to hello@sideband.studio");
    // Sending feedback any way means the one-time ask never shows.
    assert!(settings_file(dir).feedback_ask_done);

    window.get_by_label("Open in my email app").click();
    window.step();
    let url = opened_url(&window).expect("Open in my email app opens a mailto link");
    assert!(
        url.starts_with(&format!(
            "mailto:hello@sideband.studio?subject=EternalMonitor%20{version}%20for%20Windows"
        )),
        "{url}"
    );
    assert!(url.contains("Krita") && url.len() <= eternal_host::feedback::MAILTO_LIMIT);

    // Without details, nothing about the PC or iPad goes in.
    window
        .get_by_role_and_label(Role::CheckBox, "Include app and PC details")
        .click();
    window.run_steps(4);
    assert!(window.query_by_label_contains("iPad 2420").is_none());
    window.get_by_label("Copy message").click();
    window.step();
    let copied = copied_text(&window).unwrap();
    // The subject keeps the kind and version, for sorting mail.
    assert!(copied.contains(&subject), "{copied}");
    assert!(
        !copied.contains("iPad 2420") && !copied.contains("Setup:") && !copied.contains("App:"),
        "{copied}"
    );
    // Copy with logs adds the session log after the message.
    window.get_by_label("Copy with logs").click();
    window.step();
    let copied = copied_text(&window).unwrap();
    assert!(copied.contains("Drawing on the iPad in Krita feels great."));
    window.run_steps(4);
    window.get_by_label_contains("Paste it into an email to hello@sideband.studio");
    window.run_steps(4);
    window.get_by_label("Close").click();
    window.run_steps(4);
    assert!(window.query_by_label("Tell us how it's going").is_none());

    nav(&mut window, "Stream");

    // One click opens the repository and thanks you, for good.
    window
        .get_by_role_and_label(Role::Button, "Enjoying EternalMonitor?")
        .click();
    window.step();
    assert_eq!(
        opened_url(&window).as_deref(),
        Some("https://github.com/sidebandstudio/EternalMonitor")
    );
    window.run_steps(4);
    window.get_by_role_and_label(Role::Button, "Thank you!");
    assert!(settings_file(dir).star_clicked);
    // Move the pointer away so the image shows the card at rest.
    window.get_by_label("Connected iPad").hover();
    window.run_steps(20);
    snapshot(&mut window, shared, "sidebar-star-thanks");
    results.extend_harness(&mut window);
    let reopened = harness(shared, size, 1.0);
    reopened.get_by_role_and_label(Role::Button, "Thank you!");
    assert!(reopened
        .query_by_role_and_label(Role::Button, "Enjoying EternalMonitor?")
        .is_none());

    // The one-time ask: after three sessions of five minutes, on Stream, only
    // while no iPad is connected.
    SettingsFile {
        check_for_updates: false,
        feedback_sessions: 3,
        ..Default::default()
    }
    .save()
    .unwrap();
    let streaming = harness(shared, size, 1.0);
    assert!(streaming
        .query_by_label("How's EternalMonitor working for you? :)")
        .is_none());
    let idle = SharedControl::new(9876, 15_000_000);
    idle.pairing.lock().configure(true, [0x11; 16]);
    let mut ask = harness(&idle, size, 1.0);
    ask.get_by_label("How's EternalMonitor working for you? :)");
    snapshot(&mut ask, &idle, "feedback-ask");
    results.extend_harness(&mut ask);
    ask.get_by_label("Not now").click();
    ask.run_steps(4);
    assert!(ask
        .query_by_label("How's EternalMonitor working for you? :)")
        .is_none());
    assert!(settings_file(dir).feedback_ask_done);
    let again = harness(&idle, size, 1.0);
    assert!(again
        .query_by_label("How's EternalMonitor working for you? :)")
        .is_none());
}

/// Renders every screen at the real window size for design review.
/// `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test gui_snapshots -- --ignored`
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_screens() {
    let out = std::path::PathBuf::from(
        std::env::var("EM_UI_REVIEW_DIR").unwrap_or_else(|_| "/tmp/eternal-ui-review".into()),
    );
    std::fs::create_dir_all(&out).unwrap();
    let (dir, shared) = fixture();
    let save = |harness: &mut Harness<'_, AnalyzerApp>, name: &str| {
        harness.run_steps(6);
        let image = harness.render().expect("render");
        image.save(out.join(format!("{name}.png"))).unwrap();
    };

    // Waiting for an iPad, at the default window size and on a tall page.
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.usb_link_state.clear();
        stats.usb_devices = 0;
        stats.target_addr.clear();
    }
    for (name, size) in [
        ("ready", egui::vec2(1040.0, 720.0)),
        ("ready-full", egui::vec2(1040.0, 1100.0)),
    ] {
        let mut h = harness(&shared, size, 2.0);
        save(&mut h, name);
    }
    // No network, and pairing turned off.
    PIPELINE_STATS.lock().listen_addr = "unknown:9876".into();
    shared.pairing.lock().required = false;
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    save(&mut h, "offline-pairing-off");
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
    shared.pairing.lock().required = true;

    // Streaming stopped.
    PIPELINE_STATS.lock().pipeline_running = false;
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    save(&mut h, "stopped");
    PIPELINE_STATS.lock().pipeline_running = true;

    // An iPad on the cable while Apple Devices is missing, then closed.
    for (name, installed) in [
        ("usb-apple-devices-missing", false),
        ("usb-apple-devices-closed", true),
    ] {
        {
            let mut stats = PIPELINE_STATS.lock();
            stats.usb_service_reachable = false;
            stats.usb_cabled_devices = 1;
            stats.apple_devices_installed = installed;
        }
        let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
        save(&mut h, name);
    }
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.usb_service_reachable = true;
        stats.usb_cabled_devices = 0;
    }

    // Second screen chosen, before any iPad connects.
    SettingsFile {
        check_for_updates: false,
        capture_display: Some(eternal_host::control::CAPTURE_VIRTUAL_SENTINEL.into()),
        ..Default::default()
    }
    .save()
    .unwrap();
    *shared.vdd_status.lock() = VddStatus::WaitingForClient;
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    save(&mut h, "extend-waiting");
    h.get_by_label("Check connection").click();
    save(&mut h, "check-connection");
    // The display task failed, and the encoder fell back to the CPU.
    *shared.vdd_status.lock() = VddStatus::TaskFailed;
    PIPELINE_STATS.lock().using_software_fallback = true;
    let mut h = harness(&shared, egui::vec2(1040.0, 900.0), 2.0);
    save(&mut h, "problems-display-task-and-encoder");
    h.get_by_label("Check connection").click();
    save(&mut h, "check-display");
    h.get_by_label("Get help").click();
    save(&mut h, "check-feedback");
    PIPELINE_STATS.lock().nvidia_driver_outdated = true;
    let mut h = harness(&shared, egui::vec2(1040.0, 900.0), 2.0);
    save(&mut h, "problem-nvidia-driver-outdated");
    // Another graphics card encodes instead of the NVIDIA card.
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.using_software_fallback = false;
        stats.active_encoder = "h264_qsv".into();
    }
    let mut h = harness(&shared, egui::vec2(1040.0, 900.0), 2.0);
    save(&mut h, "problem-nvidia-driver-outdated-other-card");
    PIPELINE_STATS.lock().active_encoder.clear();
    PIPELINE_STATS.lock().nvidia_driver_outdated = false;
    *shared.vdd_status.lock() = VddStatus::Failed;
    PIPELINE_STATS.lock().using_software_fallback = false;
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    save(&mut h, "problem-display-timeout");
    // Why the second screen failed, as the driver tasks report it.
    for name in ["driver-not-responding", "driver-tasks-missing"] {
        std::env::set_var("ETERNAL_SIMULATE_PROBLEM", name);
        let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
        save(&mut h, &format!("problem-{name}"));
    }
    std::env::remove_var("ETERNAL_SIMULATE_PROBLEM");
    *shared.vdd_status.lock() = VddStatus::Inactive;
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
    .save()
    .unwrap();

    // Windows keeping the screen from the app, in each way it can.
    for (name, block) in [
        ("secure-desktop", CaptureBlock::SecureDesktop),
        ("display-changing", CaptureBlock::DisplayChanging),
        ("no-display", CaptureBlock::NoDisplay),
        ("unsupported-gpu", CaptureBlock::UnsupportedOnThisGpu),
        ("too-many-capture-apps", CaptureBlock::TooManyCaptureApps),
        ("session-disconnected", CaptureBlock::SessionDisconnected),
    ] {
        *shared.capture_block.lock() = Some(block);
        let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
        save(&mut h, &format!("problem-{name}"));
    }
    *shared.gpu_diagnosis.lock() = Some(eternal_host::gpu_preference::Diagnosis {
        screen_gpu: "AMD Radeon(TM) 780M Graphics".into(),
        app_gpu: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        preference: Some(eternal_host::gpu_preference::Preference::PowerSaving),
    });
    *shared.capture_block.lock() = Some(CaptureBlock::UnsupportedOnThisGpu);
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    save(&mut h, "problem-unsupported-gpu-switch");
    *shared.gpu_diagnosis.lock() = None;
    *shared.capture_block.lock() = None;

    *PIPELINE_STATS.lock() = pipeline_stats();
    connect_ipad(&shared);
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    save(&mut h, "streaming");
    h.get_by_role_and_label(Role::Button, "QR code").click();
    h.run_steps(4);
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
    save(&mut h, "qr");
    h.get_by_label("Done").click();
    nav(&mut h, "Performance");
    save(&mut h, "performance");
    let mut tall = harness(&shared, egui::vec2(1040.0, 1720.0), 2.0);
    nav(&mut tall, "Settings");
    save(&mut tall, "settings-full");
    *shared.gpu_facts.lock() = Some(hybrid_laptop());
    let mut tall = harness(&shared, egui::vec2(1040.0, 2300.0), 2.0);
    nav(&mut tall, "Settings");
    tall.get_by_label("Show options").click();
    save(&mut tall, "settings-troubleshooting-full");
    *shared.gpu_facts.lock() = None;
    let mut small = harness(&shared, egui::vec2(820.0, 560.0), 1.5);
    save(&mut small, "minimum-size");

    // The update popup with a note from latest.json, with no iPad
    // connected; then an iPad app older than 0.3.2 connects.
    let state = dir.join("EternalMonitor/update-state.json");
    let mut cached: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    cached["latest"]["note"] = "Fixes the second screen on laptops with two graphics cards.".into();
    cached["popup"] = serde_json::Value::Null;
    std::fs::write(&state, cached.to_string()).unwrap();
    SettingsFile {
        check_for_updates: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    disconnect_ipad(&shared);
    let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
    wait_for_popup(&mut h);
    save(&mut h, "update-popup-note");
    h.get_by_role_and_label(Role::Dialog, "Update ready")
        .get_by_label("Later")
        .click();
    connect_app(&shared, "Test iPad Pro", 10, 20, 3);
    save(&mut h, "ipad-out-of-date");
    #[cfg(debug_assertions)]
    {
        disconnect_ipad(&shared);
        connect_ipad(&shared);
        h.state_mut().preview_setup_copy();
        save(&mut h, "update-after-streaming");
        h.get_by_label("Update after streaming").click();
        save(&mut h, "update-queued");
    }
    std::fs::remove_dir_all(dir).unwrap();

    // Reopen on the installed version. Only a receiver report from the
    // iPad can change the confirmation from installation to video.
    {
        let (dir, shared) = fixture();
        let saved = serde_json::json!({ "pending": ["0.3.6", env!("CARGO_PKG_VERSION")] });
        std::fs::write(
            dir.join("EternalMonitor/update-state.json"),
            saved.to_string(),
        )
        .unwrap();
        let mut h = harness(&shared, egui::vec2(1040.0, 720.0), 2.0);
        save(&mut h, "update-installed");
        connect_ipad(&shared);
        save(&mut h, "update-confirmed");
        h.get_by_label("Your iPad received video after the update.");

        // Swap iPads between GUI frames. The next session's latest report
        // has no complete frames, so it cannot inherit the first one's result.
        disconnect_ipad(&shared);
        connect_app(&shared, "Second iPad", 0, 0, FEATURE_CHECKS_UPDATES);
        report(&shared, 0, 0);
        h.run_steps(4);
        h.get_by_label("Your iPad connected. Waiting for it to confirm video.");
        disconnect_ipad(&shared);
        h.run_steps(4);
        h.get_by_label(
            "Connect your iPad to check the picture. Only update the iPad app if it asks.",
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Website product shot: realistic names and a healthy link, default window size.
    let (dir, shared) = fixture();
    connect_named(&shared, "iPad Pro", 0, 4);
    PIPELINE_STATS.lock().listen_addr = "192.168.1.20:9876".into();
    let mut site = harness(&shared, egui::vec2(1000.0, 640.0), 2.0);
    save(&mut site, "website-host");
    std::fs::remove_dir_all(dir).unwrap();
}
