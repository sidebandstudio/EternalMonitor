#![cfg(target_os = "macos")]

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use eframe::egui::accesskit::Role;
use egui_kittest::{kittest, kittest::Queryable, Harness, SnapshotResults};
use eternal_host::capture::recovery::CaptureBlock;
use eternal_host::control::{GuiControl, SharedControl, SupervisorCommand, VddStatus};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::cable::way::Say;
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{
    ByeReason, ControlMessage, Hello2, ReceiverReport, StreamConfig, FEATURE_CHECKS_UPDATES,
};

/// The window as it first opens, and the smallest it gets.
const OPENS: egui::Vec2 = egui::vec2(820.0, 640.0);
const SMALLEST: egui::Vec2 = egui::vec2(760.0, 560.0);
/// The pairing key. The one in the QR code is another.
const TOKEN: [u8; 16] = [0x22; 16];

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

fn press(harness: &mut Harness<'_, AnalyzerApp>, button: &str) {
    harness.get_by_role_and_label(Role::Button, button).click();
    harness.run_steps(4);
}

/// Picks `item` in the Help menu.
fn help(harness: &mut Harness<'_, AnalyzerApp>, item: &str) {
    press(harness, "Help");
    press(harness, item);
}

/// Settings from the home page, with Advanced open.
fn advanced(harness: &mut Harness<'_, AnalyzerApp>) {
    press(harness, "Settings");
    // It stays as it was left.
    if harness.query(menu("Encoder input")).is_none() {
        fold(harness);
    }
}

/// Opens or closes Advanced and waits until it has.
fn fold(harness: &mut Harness<'_, AnalyzerApp>) {
    harness
        .get_by_role_and_label(Role::Button, "Advanced")
        .scroll_to_me();
    harness.run_steps(4);
    press(harness, "Advanced");
    harness.run_steps(20);
}

/// Scrolls the page to `label`.
fn show(harness: &mut Harness<'_, AnalyzerApp>, label: &str) {
    // A row's control may have its title's name.
    let row = harness.get_all_by_label(label).next().unwrap();
    row.scroll_to_me();
    harness.run_steps(4);
}

/// The menu of a row, by the row's name.
fn menu(row: &str) -> kittest::By<'_> {
    kittest::by().role(Role::ComboBox).label(row)
}

/// Picks `option` in the menu of `row`.
fn pick(harness: &mut Harness<'_, AnalyzerApp>, row: &str, option: &str) {
    harness.get(menu(row)).scroll_to_me();
    harness.run_steps(4);
    harness.get(menu(row)).click();
    harness.run_steps(4);
    harness.get_by_label(option).click();
    harness.run_steps(4);
}

/// What only Settings and Performance show, from the home page.
fn numbers(harness: &mut Harness<'_, AnalyzerApp>) {
    advanced(harness);
    show(harness, "Performance");
    press(harness, "Performance");
}

/// Back to the home page from Performance.
fn home(harness: &mut Harness<'_, AnalyzerApp>) {
    press(harness, "Back");
    press(harness, "Back");
}

/// What a new install on a PC starts with. On a Mac, where this runs too,
/// HEVC is on.
fn a_pcs_settings() -> SettingsFile {
    SettingsFile {
        hevc_enabled: false,
        ..Default::default()
    }
}

/// Isolated settings, a cached update notice and one connected USB iPad.
fn fixture() -> (std::path::PathBuf, SharedControl) {
    let dir = std::env::temp_dir().join(format!("eternal-gui-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This integration test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    // No name of its own: the pictures say "This PC".
    std::env::set_var("COMPUTERNAME", "");
    // The popup's quiet period after an iPad leaves, shortened from 20 s.
    std::env::set_var("ETERNAL_UPDATE_POPUP_QUIET_MS", POPUP_QUIET_MS.to_string());
    start_popup_clock();
    SettingsFile {
        check_for_updates: false,
        ..a_pcs_settings()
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
    shared.pairing.lock().configure(true, TOKEN);
    // The same QR code in every picture.
    shared.pairing.lock().set_test_qr_key([0x11; 16]);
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
            auth_token: TOKEN,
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
    stats.usb_ipads = 1;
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
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    harness.run_steps(4);
    harness
}

#[test]
fn stream_settings_pairing_and_recovery_are_visible_and_operable() {
    let (dir, shared) = fixture();
    a_sign_in_start_goes_to_the_taskbar(&shared, &dir);
    minimised_work_goes_on(&shared, &dir);
    connect_ipad(&shared);
    // One set of snapshot results for every window this test opened.
    let mut results = SnapshotResults::new();
    let mut harness = harness(&shared, OPENS, 1.0);
    harness.get_by_label("Test iPad Pro shows this screen");
    harness.get_by_label("Connected by cable");

    help(&mut harness, "Check connection");
    for label in [
        "Check again",
        "Windows Firewall",
        "App versions",
        "Check again",
        "Get help",
    ] {
        harness.get_by_label(label);
    }
    snapshot(&mut harness, &shared, "connection-check");
    press(&mut harness, "Get help");
    harness.get_by_label("Open in my email app");
    harness.get_by_label("Close").click();
    harness.run_steps(4);
    assert!(harness.query_by_label("Check again").is_none());
    results.extend_harness(&mut harness);

    // The figures, away from the home page. The names below are also what
    // scripts/win/Inspect-Host.ps1 reads through UI Automation on the
    // reference PC.
    let mut harness = self::harness(&shared, egui::vec2(820.0, 1180.0), 1.0);
    assert!(harness.query_by_label("Round trip").is_none());
    numbers(&mut harness);
    for label in [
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
        "Uptime",
        "Encode time",
        "Connection",
        // 1% of fragments lost in the fixture.
        "Good",
    ] {
        harness.get_by_label(label);
    }
    snapshot(&mut harness, &shared, "performance");

    // The address, the code and the cable, for whoever needs them: Advanced
    // is still open.
    press(&mut harness, "Back");
    for label in [
        "192.0.2.10:9876",
        "Pairing code",
        "USB connection",
        "PC audio",
        "Stream PC audio",
        "Your iPad is connected.",
    ] {
        harness.get_by_label(label);
    }
    harness.get_by_label_contains("PC headphones");
    let old_code = shared.pairing.lock().code();
    show(&mut harness, "Pairing code");
    press(&mut harness, "New code");
    assert_ne!(shared.pairing.lock().code(), old_code);
    press(&mut harness, "Back");

    harness.get_by_label("Graphics tablet").click();
    harness.run_steps(4);
    assert!(shared.tablet_requested.load(Ordering::SeqCst));
    assert!(SettingsFile::load().tablet_mode);
    advanced(&mut harness);
    assert!(harness.query(menu("Mirror this monitor")).is_none());
    show(&mut harness, "Performance");
    press(&mut harness, "Performance");
    harness.get_by_label("Round-trip time");
    assert!(harness.query_by_label("Decode rate").is_none());
    snapshot(&mut harness, &shared, "performance-tablet");
    home(&mut harness);
    harness.get_by_label("Mirror").click();
    harness.run_steps(4);
    assert!(!shared.tablet_requested.load(Ordering::SeqCst));
    assert!(!SettingsFile::load().tablet_mode);

    press(&mut harness, "Settings");
    fold(&mut harness);
    assert!(harness.query(menu("Encoder input")).is_none());
    show(&mut harness, "Settings");
    snapshot(&mut harness, &shared, "settings");
    fold(&mut harness);
    pick(&mut harness, "Frame rate limit", "120 fps");
    assert_eq!(shared.target_fps.load(Ordering::SeqCst), 120);
    pick(&mut harness, "Encoder input", "BGRA");
    assert_eq!(
        *shared.encoder_input.lock(),
        eternal_host::encoder::input::EncoderInput::Bgra
    );
    // Encoder input applies on restart, so the page asks for one.
    harness.get_by_label("Restart the stream to use your changes");
    harness
        .get_by_role_and_label(Role::Button, "Advanced")
        .scroll_to_me();
    harness.run_steps(4);
    snapshot(&mut harness, &shared, "settings-advanced");

    // The second screen's size, remembered for this iPad, then its own again.
    let own = "Match the iPad (2420 × 1668)";
    let resolution = |value: &'static str| menu("Second screen size").value(value);
    let record = dir.join("EternalMonitor").join("vdd-resolutions.json");
    shared.vdd_resolutions.lock().path = Some(record.clone());
    for (open, pick, chosen) in [
        (own, "1814 × 1250", Some((1814, 1250))),
        ("1814 × 1250", own, None),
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
    harness.get(resolution(own)).click();
    harness.run_steps(4);
    harness.get_by_label("1814 × 1250").click();
    harness.run_steps(4);
    harness.get(resolution("1814 × 1250")).click();
    harness.run_steps(4);
    for size in [
        own,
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
    harness.get_by_label(own).click();
    harness.run_steps(4);
    harness.get(resolution(own));
    assert_eq!(shared.vdd_resolutions.lock().choices.chosen(7), None);

    show(&mut harness, "Check for updates automatically");
    assert!(harness.query_by_label("Update now").is_none());
    harness
        .get_by_role_and_label(Role::CheckBox, "Check for updates automatically")
        .click();
    harness.run_steps(4);
    // The banner sits above every page, Settings included.
    harness.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    harness.get_by_label("Version 99.0.0 is ready.");
    // The popup waits for the home page, and while the iPad streams, since
    // this window may be on the screen the iPad shows.
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    press(&mut harness, "Back");
    assert!(harness
        .query_by_role_and_label(Role::Dialog, "Update ready")
        .is_none());
    // Nor over another dialog: the stream ends while Send feedback is open.
    help(&mut harness, "Send feedback");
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
    press(&mut harness, "Settings");
    press(&mut harness, "Back");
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
        .query_by_label("Restart the stream to use your changes")
        .is_none());

    PIPELINE_STATS.lock().using_software_fallback = true;
    harness.run_steps(4);
    harness.get_by_label("Video is using the processor instead of the graphics card");
    // Encoder input is still BGRA from above, so the notice offers to undo it.
    harness.get_by_label("Use recommended settings");
    snapshot(&mut harness, &shared, "software-encoder");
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
        .query_by_label("Restart the stream to use your changes")
        .is_none());

    numbers(&mut harness);
    // The Connection rating follows the latest interval. After a million
    // clean fragments, 8,000 received and 2,000 lost is a bad interval even
    // though the session total is 0.2% loss.
    report(&shared, 1_000_000, 10);
    harness.run_steps(4);
    harness.get_by_label("Excellent");
    report(&shared, 1_008_000, 2_010);
    harness.run_steps(4);
    harness.get_by_label("Poor");
    home(&mut harness);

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
    harness.get_by_label("Update it on your iPad. It's highly recommended.");
    harness.get_by_label("OK").click();
    harness.run_steps(4);
    assert!(harness
        .query_by_label("Your iPad app is out of date")
        .is_none());
    popup_waits_while_the_ipad_has_a_session(&shared, &dir, &mut results);
    disconnect_ipad(&shared);
    popup_waits_after_launch(&shared, &dir, &mut results);
    update_arrives_while_feedback_is_open(&shared, &dir, &mut results);
    advanced_and_hybrid_notice(&shared, &dir, &mut results);
    reset_keeps_environment_overrides(&shared, &dir, &mut results);
    waiting_for_the_port_can_be_stopped(&shared);
    a_mode_chosen_during_a_restart_is_applied(&shared);
    mapping_the_tablet_leaves_the_mirrored_screen_alone(&shared);
    code_pairing_pause_says_why_and_resumes(&shared, &mut results);
    listen_on_is_chosen_and_reset(&shared, &dir, &mut results);
    pairing_off_is_warned(&shared, &dir, &mut results);
    a_vpn_address_gets_a_home_network_hint(&shared);
    a_private_connection_always_has_its_code(&shared);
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
        .with_size(egui::vec2(820.0, 900.0))
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(move |cc| {
            let app = AnalyzerApp::for_platform(cc, control, Platform::Windows);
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
    quiet.get_by_role_and_label(Role::Image, "QR code");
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
        PIPELINE_STATS.lock().pipeline_running = false;
        let mut with_warning = window(shared, Some(Box::new(|| false)), false);
        run_together(&mut [&mut with_warning], 1000, |_, _| {});
        assert_eq!(with_warning.state().minimise_asks, 0);
        with_warning.get_by_label("Another program is in the way");
        drop(holder);
        assert!(port::check(held));
        PIPELINE_STATS.lock().pipeline_running = true;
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
        ..a_pcs_settings()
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
    PIPELINE_STATS.lock().pipeline_running = false;
    run_together(&mut [&mut minimised, &mut taken], 1000, |_, _| {});
    assert_eq!(minimised.state().restore_asks, 1);
    assert!(!minimised.state().minimised);
    minimised.get_by_label("Another program is in the way");

    // What only the home page says counts too, but not a network that may
    // still be coming up.
    drop(holder);
    assert!(port::check(held));
    let address = {
        let mut stats = PIPELINE_STATS.lock();
        stats.pipeline_running = true;
        std::mem::replace(&mut stats.listen_addr, "unknown:9876".into())
    };
    let mut cabled = window(shared, Some(Box::new(|| false)), false);
    assert_eq!(cabled.state().minimise_asks, 1);
    follow(&mut cabled);
    run_together(&mut [&mut cabled], 500, |_, _| {});
    assert_eq!(cabled.state().restore_asks, 0);
    let before = {
        let mut stats = PIPELINE_STATS.lock();
        let before = (stats.usb_devices, stats.usb_ipads);
        stats.usb_service_reachable = false;
        (stats.usb_devices, stats.usb_cabled_devices, stats.usb_ipads) = (0, 1, 1);
        stats.cable.say = Say::Unlock;
        before
    };
    // An iPad that is only locked can wait.
    run_together(&mut [&mut cabled], 500, |_, _| {});
    assert_eq!(cabled.state().restore_asks, 0);
    PIPELINE_STATS.lock().cable.say = Say::Sorry;
    run_together(&mut [&mut cabled], 500, |_, _| {});
    assert_eq!(cabled.state().restore_asks, 1);
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.usb_service_reachable = true;
        stats.usb_cabled_devices = 0;
        stats.cable = Default::default();
        (stats.usb_devices, stats.usb_ipads) = before;
        stats.listen_addr = address;
    }
    assert_eq!(taken.state().restore_asks, 0);
    assert!(taken.state().minimised);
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
        ..a_pcs_settings()
    }
    .save()
    .unwrap();
}

/// Too many wrong codes pause code pairing. Settings says for how long and
/// what still works, and a new code can be had at once.
fn code_pairing_pause_says_why_and_resumes(shared: &SharedControl, results: &mut SnapshotResults) {
    pause_code_pairing(shared);
    let paused_code = shared.pairing.lock().code();
    let shown = |code: u32| {
        let code = format!("{code:06}");
        format!("{} {}", &code[..3], &code[3..])
    };
    let mut window = harness(shared, OPENS, 1.0);
    advanced(&mut window);
    show(&mut window, CODE_PAIRING_PAUSED);
    assert!(window.query_by_label("New code").is_none());
    assert!(window.query_by_label(&shown(paused_code)).is_none());
    window.snapshot("settings-code-pairing-paused");
    results.extend_harness(&mut window);

    press(&mut window, "Show a new code");
    assert!(shared
        .pairing
        .lock()
        .code_pairing_paused(Instant::now())
        .is_none());
    let code = shared.pairing.lock().code();
    assert_ne!(code, paused_code);
    window.get_by_label(&shown(code));
    window.get_by_label("New code");
}

const CODE_PAIRING_PAUSED: &str =
    "No code works for the next 10 min. The QR code and a cable still do.";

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
    let warning = "Any iPad on your network can now connect and use this PC's mouse and keyboard. Turn this on unless every device on your network is yours.";
    let mut window = harness(shared, egui::vec2(820.0, 900.0), 1.0);
    press(&mut window, "Settings");
    let switch = || {
        kittest::by()
            .role(Role::CheckBox)
            .label("Ask new iPads for a code")
    };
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

/// Once the PC has private connections, Settings shows the code that starts
/// one, also while other new iPads need none.
fn a_private_connection_always_has_its_code(shared: &SharedControl) {
    shared.pairing.lock().required = false;
    let off = "Not needed. Ask new iPads for a code is off.";
    let mut window = harness(shared, OPENS, 1.0);
    advanced(&mut window);
    window.get_by_label(off);
    assert!(window.query_by_label("New code").is_none());
    shared.pairing.lock().turn_private();
    window.run_steps(4);
    assert!(window.query_by_label(off).is_none());
    window.get_by_label("New code");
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
    let mut window = harness(shared, egui::vec2(820.0, 900.0), 1.0);
    advanced(&mut window);
    let listen = |value: &'static str| menu("Listen on").value(value);
    window.get(listen("Automatic")).scroll_to_me();
    window.run_steps(4);
    window.get(listen("Automatic")).click();
    window.run_steps(4);
    window.get_by_label("Wi-Fi (192.168.1.20)");
    window.get_by_label("Tailscale (100.80.1.2)").click();
    window.run_steps(4);
    assert_eq!(*shared.listen_on.lock(), ListenOn::Tailscale);
    assert_eq!(settings_file(dir).listen_on, ListenOn::Tailscale);
    assert_eq!(PIPELINE_STATS.lock().listen_addr, "100.80.1.2:9876");
    window.get_by_label("Restart the stream to use your changes");
    assert!(window
        .query_by_label_contains("network isn't connected")
        .is_none());

    // Tailscale goes away: the row says what still works.
    set_test_adapters(Some(vec![wifi]));
    fold(&mut window);
    fold(&mut window);
    window.get(listen("Tailscale (not connected)"));
    show(
        &mut window,
        "That network isn't connected. Until it is, use a cable.",
    );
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

/// Tailscale owns the default route. The Address row and its Copy keep the
/// address they always had; one line adds the Wi-Fi's IP,
/// without the port, for the iPad's PC address field.
fn a_vpn_address_gets_a_home_network_hint(shared: &SharedControl) {
    use eternal_host::network::{set_test_adapters, Adapter, Kind};
    let vpn = "100.80.1.2:9876";
    let hint = "If it doesn't connect and both are on the same network, use 192.168.1.20.";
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
    let mut window = harness(shared, egui::vec2(820.0, 900.0), 1.0);
    advanced(&mut window);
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
    window.get_by_label("Copy address").scroll_to_me();
    window.run_steps(4);
    window.get_by_label("Copy address").click();
    window.step();
    assert_eq!(copied_text(&window).as_deref(), Some(vpn));

    // Shown on the Wi-Fi itself: nothing more.
    PIPELINE_STATS.lock().listen_addr = "192.168.1.20:9876".into();
    let deadline = Instant::now() + Duration::from_secs(10);
    while window
        .query_by_label_contains("both are on the same network")
        .is_some()
    {
        assert!(Instant::now() < deadline, "the hint stayed");
        std::thread::sleep(Duration::from_millis(10));
        window.run_steps(1);
    }
    set_test_adapters(None);
    PIPELINE_STATS.lock().listen_addr = "192.0.2.10:9876".into();
}

/// Another program holds the stream port: Settings offers Stop, which
/// cancels the start that would follow. Start streaming comes back once the
/// port is free.
fn waiting_for_the_port_can_be_stopped(shared: &SharedControl) {
    use eternal_host::startup::port;
    let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let held = holder.local_addr().unwrap().port();
    PIPELINE_STATS.lock().pipeline_running = false;
    // As the supervisor checks before a start.
    assert!(!port::check(held));
    let (supervisor_tx, supervisor_rx) = std::sync::mpsc::channel();
    let mut window = harness_with(shared, egui::vec2(820.0, 900.0), 1.0, supervisor_tx);
    window.get_by_label("Another program is in the way");

    advanced(&mut window);
    window.get_by_label("Starts by itself once nothing is in the way.");
    for button in ["Start streaming", "Restart"] {
        assert!(window
            .query_by_role_and_label(Role::Button, button)
            .is_none());
    }
    window.get_by_label("Stop").scroll_to_me();
    window.run_steps(4);
    press(&mut window, "Stop");
    assert_eq!(supervisor_rx.try_recv(), Ok(SupervisorCommand::Stop));

    drop(holder);
    assert!(port::check(held));
    window.run_steps(4);
    assert!(window
        .query_by_role_and_label(Role::Button, "Stop")
        .is_none());
    window.get_by_role_and_label(Role::Button, "Start streaming");
    PIPELINE_STATS.lock().pipeline_running = true;
}

/// `pipeline_running` is false while the previous workers are stopping. A mode
/// chosen then still needs to reach the supervisor.
fn a_mode_chosen_during_a_restart_is_applied(shared: &SharedControl) {
    connect_ipad(shared);
    PIPELINE_STATS.lock().pipeline_running = false;
    let (supervisor_tx, supervisor_rx) = std::sync::mpsc::channel();
    let mut window = harness_with(shared, OPENS, 1.0, supervisor_tx);
    for mode in ["Graphics tablet", "Mirror"] {
        window.get_by_label(mode).click();
        window.run_steps(4);
        assert_eq!(supervisor_rx.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    }
    PIPELINE_STATS.lock().pipeline_running = true;
    disconnect_ipad(shared);
}

/// Where the tablet draws and which screen Mirror shares are two choices.
fn mapping_the_tablet_leaves_the_mirrored_screen_alone(shared: &SharedControl) {
    use eternal_host::arrangement::{MonitorName, Screen};
    use eternal_host::control::CaptureTarget;
    let before = SettingsFile::load();
    let mut saved = before.clone();
    saved.capture_display = Some(r"\\.\DISPLAY2".into());
    saved.tablet_display = Some(r"\\.\DISPLAY3".into());
    saved.save().unwrap();
    connect_ipad(shared);
    let main = Screen {
        id: (1, 1),
        ipad: false,
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };
    shared.desk.seen(0, vec![main], None);
    shared.desk.named(vec![MonitorName {
        id: main.id,
        device: r"\\.\DISPLAY1".into(),
        name: "U2720Q".into(),
        built_in: false,
    }]);
    let mut window = harness(shared, egui::vec2(820.0, 900.0), 1.0);
    let shares = || shared.capture_target.lock().clone();
    let maps_to = || shared.tablet_target.lock().clone();
    let mirrored = CaptureTarget::Output(r"\\.\DISPLAY2".into());
    assert_eq!(shares(), mirrored);
    window.get_by_label("Graphics tablet").click();
    window.run_steps(4);
    assert_eq!(shares(), mirrored);
    assert_eq!(maps_to(), CaptureTarget::Output(r"\\.\DISPLAY3".into()));
    // It isn't connected: said on the home page, with a way on.
    press(&mut window, "Use the main monitor");
    assert_eq!(shares(), mirrored);
    assert_eq!(maps_to(), CaptureTarget::PrimaryAuto);
    assert_eq!(SettingsFile::load().tablet_display, None);
    window.get_by_label("Mirror").click();
    window.run_steps(4);
    assert_eq!(shares(), mirrored);
    assert_eq!(SettingsFile::load().capture_display, saved.capture_display);
    disconnect_ipad(shared);
    before.save().unwrap();
    *shared.capture_target.lock() = CaptureTarget::from_setting(before.capture_display.as_deref());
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

/// Settings > Advanced on a hybrid laptop, and the home page
/// notice that moves EternalMonitor onto the card its screen is wired to.
/// Nothing here writes Windows settings: off Windows the graphics card
/// setting can't be saved and a restart can't start, which the test checks.
fn advanced_and_hybrid_notice(
    shared: &SharedControl,
    dir: &std::path::Path,
    results: &mut SnapshotResults,
) {
    use eternal_host::gpu_preference::{Diagnosis, Preference, SwitchRecord};
    *shared.gpu_facts.lock() = Some(hybrid_laptop());
    let mut window = harness(shared, egui::vec2(820.0, 900.0), 1.0);
    advanced(&mut window);
    for label in [
        "Graphics card",
        "Window drawing",
        "Video encoder",
        "Video format",
        "Packet size",
        "Set everything to Automatic",
        "EternalMonitor runs on the NVIDIA GeForce RTX 5060 Laptop GPU now.",
        "DISPLAY1 is connected to the AMD Radeon(TM) 780M Graphics.",
    ] {
        // A menu has its row's name too.
        assert_ne!(window.query_all_by_label(label).count(), 0, "{label}");
    }
    // Every choice starts at Automatic.
    window.get(menu("Graphics card").value("Automatic"));
    show(&mut window, "Graphics card");
    snapshot(&mut window, shared, "settings-hybrid");

    // Picking a card waits for a restart, which Windows needs.
    pick(
        &mut window,
        "Graphics card",
        "Power saving (AMD Radeon 780M)",
    );
    window.get_by_label("Restart EternalMonitor").click();
    window.run_steps(4);
    // Saved before any restart; refused here, so nothing restarts.
    window.get_by_label_contains("Couldn't save the graphics card setting");
    assert!(window
        .query_by_label("EternalMonitor couldn't restart by itself")
        .is_none());
    // Smaller packets is the VPN size; Reset puts it back.
    pick(&mut window, "Packet size", "Smaller");
    assert_eq!(shared.max_dgram.load(Ordering::SeqCst), 1200);
    assert_eq!(settings_file(dir).max_dgram, 1200);
    show(&mut window, "Reset");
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
    let mut window = harness(shared, OPENS, 1.0);
    window
        .get_by_label("Windows won't share this screen from the graphics card EternalMonitor uses");
    window.get_by_label_contains("Your screen is connected to the AMD Radeon(TM) 780M Graphics");
    snapshot(&mut window, shared, "home-hybrid-switch");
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
    let mut window = harness(shared, OPENS, 1.0);
    // Capture records the outcome while the window is open.
    *shared.gpu_switch.lock() = Some(record);
    window.run_steps(4);
    window.get_by_label("Another app is choosing EternalMonitor's graphics card");
    window.get_by_role_and_label(Role::Button, "Undo the change");
    window.get_by_role_and_label(Role::Button, "Restart EternalMonitor");
    assert!(window
        .query_by_role_and_label(Role::Button, "Use the AMD Radeon 780M")
        .is_none());
    snapshot(&mut window, shared, "home-hybrid-overridden");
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
        window.get_by_label("An update is installing. Try again in a minute.");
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
        .query_by_label("An update is installing. Try again in a minute.")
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
    snapshot(&mut window, shared, "home-restart-failed");
    results.extend_harness(&mut window);

    *shared.gpu_switch.lock() = None;
    *shared.gpu_diagnosis.lock() = None;
    *shared.capture_block.lock() = None;
    *shared.gpu_facts.lock() = None;
}

/// Reset clears the saved choices under Advanced only: a value an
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
    let mut window = harness(shared, egui::vec2(820.0, 900.0), 1.0);
    advanced(&mut window);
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
    assert!(window
        .query_by_label("Restart the stream to use your changes")
        .is_none());
    press(&mut window, "Back");
    assert!(window
        .query_by_label("Restart the stream to use your changes")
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
        ..a_pcs_settings()
    }
    .save()
    .unwrap();
    connect_ipad(shared);
    let launched = popup_clock();
    let mut window = harness(shared, OPENS, 1.0);
    window.get_by_label("EternalMonitor 99.0.0 for Windows is available");
    #[cfg(debug_assertions)]
    {
        window.state_mut().preview_setup_copy();
        window.run_steps(4);
        window.get_by_label("Update after streaming").click();
        window.run_steps(4);
        window.get_by_label("EternalMonitor updates when you stop streaming");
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
    let mut window = harness(shared, OPENS, 1.0);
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

/// A check that finds an update while Send feedback is open, with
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
        ..a_pcs_settings()
    }
    .save()
    .unwrap();
    std::env::set_var("ETERNAL_UPDATE_BASE", &base);
    let mut window = harness(shared, OPENS, 1.0);
    std::env::remove_var("ETERNAL_UPDATE_BASE");
    help(&mut window, "Send feedback");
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
        ("feedback-panel-long-minimum", SMALLEST),
        ("feedback-panel-long", OPENS),
    ] {
        let mut window = harness(shared, size, 1.0);
        help(&mut window, "Send feedback");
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
/// star card in Settings.
fn feedback_and_star(shared: &SharedControl, dir: &std::path::Path, results: &mut SnapshotResults) {
    let size = OPENS;
    let mut window = harness(shared, size, 1.0);

    // At the end of Advanced, who makes the app and the star.
    advanced(&mut window);
    let star = || {
        kittest::by()
            .role(Role::Button)
            .label("Enjoying EternalMonitor?")
    };
    window.get(star()).scroll_to_me();
    window.run_steps(4);
    snapshot(&mut window, shared, "settings-about");
    window.get(star()).hover();
    window.run_steps(20);
    snapshot(&mut window, shared, "settings-star-hover");

    // What is shared is in words, without field names or ids. Uploads are
    // not configured in tests.
    show(&mut window, "See what is shared");
    press(&mut window, "See what is shared");
    window.run_steps(20);
    window.get_by_label("Sharing diagnostics isn't available in this build.");
    assert!(window.query_by_label_contains("queue_dropped").is_none());
    show(&mut window, "Hide the list");
    snapshot(&mut window, shared, "settings-shared-details");
    press(&mut window, "Hide the list");
    window.run_steps(20);

    // The panel: kind, message, details and the ways to send.
    show(&mut window, "Write to us");
    press(&mut window, "Write to us");
    window.get_by_label("Tell us how it's going");
    window.get_by_role_and_label(Role::Dialog, "Send feedback");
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

    // One click opens the repository and thanks you, for good.
    window.get(star()).scroll_to_me();
    window.run_steps(4);
    window.get(star()).click();
    window.step();
    assert_eq!(
        opened_url(&window).as_deref(),
        Some("https://github.com/sidebandstudio/EternalMonitor")
    );
    window.run_steps(4);
    window.get_by_role_and_label(Role::Button, "Thank you!");
    assert!(settings_file(dir).star_clicked);
    // Move the pointer away so the image shows the card at rest.
    window.get_by_label("Source code").hover();
    window.run_steps(20);
    snapshot(&mut window, shared, "settings-star-thanks");
    results.extend_harness(&mut window);
    let mut reopened = harness(shared, size, 1.0);
    advanced(&mut reopened);
    reopened.get_by_role_and_label(Role::Button, "Thank you!");
    assert!(reopened
        .query_by_role_and_label(Role::Button, "Enjoying EternalMonitor?")
        .is_none());

    // The one-time ask: after three sessions of five minutes, at home, only
    // while no iPad is connected.
    SettingsFile {
        check_for_updates: false,
        feedback_sessions: 3,
        ..a_pcs_settings()
    }
    .save()
    .unwrap();
    let streaming = harness(shared, size, 1.0);
    assert!(streaming
        .query_by_label("How's EternalMonitor working for you? :)")
        .is_none());
    let idle = SharedControl::new(9876, 15_000_000);
    idle.pairing.lock().configure(true, TOKEN);
    // The same QR code in every picture.
    idle.pairing.lock().set_test_qr_key([0x11; 16]);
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

/// Renders the pages and problems at the real window size for design review;
/// `gui_home.rs` does the same for the home page.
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

    // Second screen chosen, before any iPad connects.
    SettingsFile {
        check_for_updates: false,
        capture_display: Some(eternal_host::control::CAPTURE_VIRTUAL_SENTINEL.into()),
        ..a_pcs_settings()
    }
    .save()
    .unwrap();
    *shared.vdd_status.lock() = VddStatus::WaitingForClient;
    let mut h = harness(&shared, OPENS, 2.0);
    help(&mut h, "Check connection");
    save(&mut h, "check-connection");
    connect_ipad(&shared);
    // The display task failed, and the encoder fell back to the CPU.
    *shared.vdd_status.lock() = VddStatus::TaskFailed;
    PIPELINE_STATS.lock().using_software_fallback = true;
    let mut h = harness(&shared, egui::vec2(820.0, 900.0), 2.0);
    save(&mut h, "problems-display-task-and-encoder");
    help(&mut h, "Check connection");
    save(&mut h, "check-display");
    press(&mut h, "Get help");
    save(&mut h, "check-feedback");
    PIPELINE_STATS.lock().nvidia_driver_outdated = true;
    let mut h = harness(&shared, egui::vec2(820.0, 900.0), 2.0);
    save(&mut h, "problem-nvidia-driver-outdated");
    // Another graphics card encodes instead of the NVIDIA card.
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.using_software_fallback = false;
        stats.active_encoder = "h264_qsv".into();
    }
    let mut h = harness(&shared, egui::vec2(820.0, 900.0), 2.0);
    save(&mut h, "problem-nvidia-driver-outdated-other-card");
    PIPELINE_STATS.lock().active_encoder.clear();
    PIPELINE_STATS.lock().nvidia_driver_outdated = false;
    *shared.vdd_status.lock() = VddStatus::Failed;
    PIPELINE_STATS.lock().using_software_fallback = false;
    let mut h = harness(&shared, OPENS, 2.0);
    save(&mut h, "problem-display-timeout");
    // Why the second screen failed, as the driver tasks report it.
    for name in ["driver-not-responding", "driver-tasks-missing"] {
        std::env::set_var("ETERNAL_SIMULATE_PROBLEM", name);
        let mut h = harness(&shared, OPENS, 2.0);
        save(&mut h, &format!("problem-{name}"));
    }
    std::env::remove_var("ETERNAL_SIMULATE_PROBLEM");
    *shared.vdd_status.lock() = VddStatus::Inactive;
    SettingsFile {
        check_for_updates: false,
        ..a_pcs_settings()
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
        let mut h = harness(&shared, OPENS, 2.0);
        save(&mut h, &format!("problem-{name}"));
    }
    *shared.gpu_diagnosis.lock() = Some(eternal_host::gpu_preference::Diagnosis {
        screen_gpu: "AMD Radeon(TM) 780M Graphics".into(),
        app_gpu: "NVIDIA GeForce RTX 5060 Laptop GPU".into(),
        preference: Some(eternal_host::gpu_preference::Preference::PowerSaving),
    });
    *shared.capture_block.lock() = Some(CaptureBlock::UnsupportedOnThisGpu);
    let mut h = harness(&shared, OPENS, 2.0);
    save(&mut h, "problem-unsupported-gpu-switch");
    *shared.gpu_diagnosis.lock() = None;
    *shared.capture_block.lock() = None;

    *PIPELINE_STATS.lock() = pipeline_stats();
    let mut h = harness(&shared, OPENS, 2.0);
    numbers(&mut h);
    save(&mut h, "performance");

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
        ..a_pcs_settings()
    }
    .save()
    .unwrap();
    disconnect_ipad(&shared);
    let mut h = harness(&shared, OPENS, 2.0);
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
        let mut h = harness(&shared, OPENS, 2.0);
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
