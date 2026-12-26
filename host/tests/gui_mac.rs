//! The Mac host's window ([`Platform::Mac`]) in every state, driven as
//! `gui_home.rs` drives the Windows one. In its own process: both set the
//! settings folder and the shared statistics.
#![cfg(target_os = "macos")]

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self,
    accesskit::{Role, Toggled},
    vec2, Key, Vec2,
};
use egui_kittest::{
    kittest::{By, NodeT, Queryable},
    Harness, SnapshotResults,
};
use eternal_credstore::keyring::Durability;
use eternal_credstore::Keyring;
use eternal_host::agents::{channel::Request, Agent};
use eternal_host::arrangement::{Screen, Side};
use eternal_host::capture::recovery::CaptureBlock;
use eternal_host::capture::{SECOND_SCREEN_SWITCHED_OFF, SECOND_SCREEN_TRIED_AGAIN};
use eternal_host::control::{GuiControl, SharedControl, SupervisorCommand};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::input::InputBlocked;
use eternal_host::pairing::Pairing;
use eternal_host::screen_controls::Asker;
use eternal_host::settings::{KnownIpad, SettingsFile, Welcome};
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::supervisor::{StreamStatus, CURRENT_GENERATION};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::{ConfigSource, Connections};
use eternal_host::transport::v3;
use eternal_host::virtual_display::SecondScreenStatus;
use eternal_wire::v2::control::{
    ControlMessage, DeviceSetting, DeviceState, Hello2, ReceiverReport, StreamConfig,
    COMMAND_CONTROL, DEVICE_ALLOWS, DEVICE_COMMAND_KEY, DEVICE_DRAWING_AREA, DEVICE_DRAWING_MODE,
    DEVICE_DRAW_WITH, DEVICE_FINGERS, DEVICE_FRAME_RATE, DEVICE_LIVE_NUMBERS, DEVICE_OFF,
    DEVICE_ON, DEVICE_SCREEN_ON, DEVICE_SETTINGS_VERSION, DEVICE_TOUCH, DRAW_PENCIL,
    FEATURE_CHECKS_UPDATES, FEATURE_DEVICE_SETTINGS, FEATURE_SCREEN_CONTROLS, FEATURE_TABLET,
    FINGERS_TOUCHSCREEN, FIT_FILL, FIT_WHOLE_PICTURE, MODE_MIRROR, MODE_SECOND_SCREEN, MODE_TABLET,
    SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE, SCREEN_SOUND, SCREEN_TEXT, SCREEN_TOUR, SCREEN_TURN,
    SIDE_ABOVE, SIDE_RIGHT, SOUND_HERE, SOUND_NOT_HERE, SOUND_ONLY_HERE, SOUND_ON_BOTH,
    TEXT_BIGGER, TEXT_NORMAL, TOUR_DONE, TOUR_ON, TURN_UPRIGHT,
};
use eternal_wire::v3::Zeroizing;

#[path = "support/window.rs"]
mod support;
use support::nothing_is_covered;

#[path = "support/rows.rs"]
mod rows;
use rows::{missing, Rows};

#[path = "support/tapper.rs"]
mod tapper;
use tapper::Tapper;

/// The window as it first opens, and the smallest it gets.
const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
/// The key in the QR code: another one.
const QR_KEY: [u8; 16] = [0x11; 16];
const DEVICE: &str = "Test iPhone";
const DEVICE_ID: u64 = 7;
const MAC_DOWNLOAD: &str = "https://eternalmonitor.dev/download.html?channel=beta";
const SIDE: &str = "Where your iPhone sits. Use the arrow keys.";
const ASK_PICTURE: &str = "Your Mac can't share its screen yet";
const ASK_NETWORK: &str = "Your iPhone or iPad can't find this Mac on the network";
const ASK_CONTROL: &str = "Your iPhone or iPad can't control this Mac yet";
const IPHONE_CONTROL: &str = "Your iPhone can't control this Mac yet";

struct Fixture<'a>(&'a SharedControl);
impl ConfigSource for Fixture<'_> {
    fn host_name(&self) -> String {
        "Test Mac".into()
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
    fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
        Some(&self.0.pairing)
    }
}

struct Mac {
    dir: PathBuf,
}

impl Mac {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("eternal-gui-mac-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
        // This test never touches the user's real settings.
        std::env::set_var("APPDATA", &dir);
        std::env::set_var("HOME", &dir);
        for moved in ["CODEX_HOME", "COPILOT_HOME", "GEMINI_CLI_HOME"] {
            std::env::remove_var(moved);
        }
        std::env::set_var("COMPUTERNAME", "Test Mac");
        // The same pictures whether or not this Mac reduces motion.
        std::env::set_var("ETERNAL_REDUCED_MOTION", "1");
        let mac = Self { dir };
        mac.afresh();
        mac
    }

    /// A new launch of the app on a Mac with one screen and no device known.
    fn afresh(&self) {
        settings().save().unwrap();
        let mut stats = PipelineStats::new();
        stats.listen_addr = "192.0.2.10:9876".into();
        stats.pipeline_running = true;
        stats.capture_resolution = (1512, 982);
        stats.gpu_name = "Apple M1 Max".into();
        stats.codec_name = "h264_videotoolbox".into();
        stats.usb_service_reachable = true;
        *PIPELINE_STATS.lock() = stats;
    }
}

/// What the window asks for once on Windows is asked for here too, to see
/// that it isn't on a Mac.
fn settings() -> SettingsFile {
    SettingsFile {
        check_for_updates: false,
        ask_start_on_boot: true,
        ..Default::default()
    }
}

fn known_device() -> SettingsFile {
    SettingsFile {
        last_ipad: Some(KnownIpad {
            id: DEVICE_ID,
            name: DEVICE.into(),
            ..Default::default()
        }),
        ..settings()
    }
}

/// The Mac host as it is when the app starts.
fn shared() -> SharedControl {
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    // The same QR code in every picture.
    shared.pairing.lock().set_test_qr_key(QR_KEY);
    // As main.rs leaves it on macOS.
    shared.audio_enabled.store(false, Ordering::SeqCst);
    shared.vdd_resolutions.lock().normal_text = true;
    shared.desk.seen(0, vec![screen(0, 1512, 982)], None);
    shared
}

fn screen(left: i32, width: i32, height: i32) -> Screen {
    Screen {
        id: (0, left as u32),
        ipad: false,
        left,
        top: 0,
        width,
        height,
    }
}

fn cable() -> PeerId {
    PeerId::usb(7)
}

fn wifi() -> PeerId {
    PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)))
}

fn hello(nonce: u32, token: [u8; 16]) -> ControlMessage {
    ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: nonce,
        listen_port: 50000,
        decoder_caps: 3,
        // An app of today: it asks for a tablet too, which a Mac isn't.
        feature_caps: 3 | FEATURE_CHECKS_UPDATES | FEATURE_SCREEN_CONTROLS | FEATURE_TABLET,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: DEVICE.into(),
        device_id: DEVICE_ID,
        preferred_fps: 60,
        auth_token: token,
        pairing_code: 0,
    })
}

/// The device tries to connect without the code, and is turned away.
fn ask(shared: &SharedControl) {
    let mut session = shared.session.lock();
    let hello = hello(11, [0; 16]);
    let actions = session.handle_control(wifi(), 0, hello, &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, None);
}

/// The device connects, without a picture yet.
fn connect(shared: &SharedControl, peer: PeerId, ago: Duration) {
    let mut session = shared.session.lock();
    let now = Instant::now() - ago;
    let actions = session.handle_control(peer, 0, hello(12, TOKEN), &Fixture(shared), now);
    assert_eq!(actions.new_target, Some(peer));
}

/// The device says it shows pictures.
fn picture(shared: &SharedControl, peer: PeerId) {
    pictures(shared, peer, 40);
}

fn pictures(shared: &SharedControl, peer: PeerId, shown: u32) {
    let mut session = shared.session.lock();
    let id = session.session_id().unwrap();
    session.handle_control(
        peer,
        id,
        ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: 1,
            frames_complete: shown,
            frags_received: 900,
            rtt_ms_x10: 32,
            ..Default::default()
        }),
        &Fixture(shared),
        Instant::now(),
    );
}

/// A device with its second screen up, right of the Mac. Nothing here makes
/// a real one.
fn live(shared: &SharedControl, peer: PeerId) {
    connect(shared, peer, Duration::ZERO);
    picture(shared, peer);
    *shared.mac_second_screen.lock() = SecondScreenStatus::Active(9);
    shared.vdd_live.lock().size = Some((1814, 1250));
}

fn window(shared: &SharedControl, size: Vec2) -> Harness<'static, AnalyzerApp> {
    window_of(shared, size, |app| app)
}

fn window_of(
    shared: &SharedControl,
    size: Vec2,
    made: impl FnOnce(AnalyzerApp) -> AnalyzerApp,
) -> Harness<'static, AnalyzerApp> {
    window_asking(shared, size, std::sync::mpsc::channel().0, made)
}

/// [`window_of`], with what it asks the stream's supervisor for sent to
/// `supervisor_tx`.
fn window_asking(
    shared: &SharedControl,
    size: Vec2,
    supervisor_tx: Sender<SupervisorCommand>,
    made: impl FnOnce(AnalyzerApp) -> AnalyzerApp,
) -> Harness<'static, AnalyzerApp> {
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.0)
        .with_step_dt(1.0 / 4.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| made(AnalyzerApp::for_platform(cc, control, Platform::Mac)));
    window.run_steps(4);
    window
}

/// A picture of a state, which also has to speak of a Mac. The pairing code
/// is another one every time: its digits are masked.
fn snapshot(window: &mut Harness<'_, AnalyzerApp>, name: &str) {
    window.run_steps(4);
    no_windows_wording(window, name);
    let height = window.ctx.content_rect().bottom();
    for button in window.query_all_by_role_and_label(Role::Button, "Disconnect") {
        let rect = button.rect();
        assert!(rect.bottom() < height, "{name}: Disconnect at {rect:?}");
    }
    let digits =
        |text: &str| text.len() == 7 && text.bytes().all(|b| b == b' ' || b.is_ascii_digit());
    let code = window
        .query(By::new().predicate(move |node| node.value().is_some_and(|text| digits(&text))))
        .map(|node| node.rect());
    if let Some(code) = code {
        window.mask(code);
    }
    window.snapshot(name);
}

fn shows(window: &Harness<'_, AnalyzerApp>, text: &str) -> bool {
    window.query_by_label(text).is_some()
}

fn shows_code(window: &Harness<'_, AnalyzerApp>) -> bool {
    window
        .query_by_role_and_label(Role::Image, "QR code")
        .is_some()
}

fn buttons(window: &Harness<'_, AnalyzerApp>, label: &str) -> usize {
    window
        .query_all_by_role_and_label(Role::Button, label)
        .count()
}

fn press(window: &mut Harness<'_, AnalyzerApp>, button: &str) {
    window.get_by_role_and_label(Role::Button, button).click();
    window.run_steps(4);
}

/// The page the click before this opens in the browser.
fn opened(window: &mut Harness<'_, AnalyzerApp>) -> Option<String> {
    (0..4).find_map(|_| {
        window.step();
        let commands = &window.output().platform_output.commands;
        commands.iter().find_map(|command| match command {
            egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
            _ => None,
        })
    })
}

/// The rows nobody needs every day, on the Settings page.
fn open_advanced(window: &mut Harness<'_, AnalyzerApp>) {
    window
        .get_by_role_and_label(Role::Button, "Advanced")
        .scroll_to_me();
    window.run_steps(4);
    press(window, "Advanced");
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn the_mac_window_offers_what_the_mac_host_does_and_nothing_else() {
    let mac = Mac::new();
    let mut results = SnapshotResults::new();
    a_new_device_goes_from_the_code_to_the_second_screen(&mac, &mut results);
    the_code_comes_before_an_open_page(&mac, &mut results);
    the_mac_gets_the_name_its_user_gives_it(&mac, &mut results);
    the_device_moves_where_the_user_puts_it(&mac, &mut results);
    the_windows_own_buttons_stand_in_the_header(&mac, &mut results);
    mirror_shows_the_main_screen(&mac, &mut results);
    the_device_asks_for_what_a_mac_can_do(&mac);
    a_mac_plays_too_only_when_someone_chose_that(&mac, &mut results);
    each_permission_has_one_button(&mac, &mut results);
    a_mac_without_its_list_says_why(&mac);
    an_older_app_needs_the_beta(&mac, &mut results);
    the_short_tour_speaks_of_a_mac(&mac, &mut results);
    a_second_screen_that_failed_mirrors_and_says_so(&mac, &mut results);
    a_picture_that_stops_offers_no_repair(&mac);
    what_is_in_the_way_has_one_button(&mac, &mut results);
    a_known_device_is_waited_for_by_name(&mac, &mut results);
    the_other_pages_speak_of_a_mac(&mac, &mut results);
    the_devices_page_has_what_a_mac_has(&mac, &mut results);
    the_page_for_ai_agents_speaks_of_a_mac(&mac, &mut results);
    the_first_start_of_a_mac(&mac, &mut results);
    a_macs_first_start_fits_in_every_language(&mac);
    home_fits_in_every_language(&mac, &mut results);
    every_quit_saves_and_cleans_up(&mac);
    updates_are_off(&shared(), &mac.dir, &mut results);
    windows_only_parts_are_left_out(&shared(), &mut results);
    std::fs::remove_dir_all(&mac.dir).unwrap();
    results.unwrap();
}

fn a_new_device_goes_from_the_code_to_the_second_screen(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    let mut home = window(&shared, OPENS);
    assert!(shows_code(&home));
    for way in ["Scan the code", "Tap this Mac", "Plug in a cable"] {
        assert!(shows(&home, way), "{way}");
    }
    snapshot(&mut home, "mac-first");

    ask(&shared);
    home.run_steps(4);
    let code = format!("{:06}", shared.pairing.lock().code());
    home.get_by_label(&format!("{} {}", &code[..3], &code[3..]));
    snapshot(&mut home, "mac-pairing");

    // The main screen's picture isn't the second screen: nothing to drag
    // before macOS has it.
    connect(&shared, wifi(), Duration::ZERO);
    picture(&shared, wifi());
    home.run_steps(4);
    assert!(shows(&home, "Adding your second screen"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());
    snapshot(&mut home, "mac-starting");

    *shared.mac_second_screen.lock() = SecondScreenStatus::Active(9);
    home.run_steps(12);
    assert!(shows(&home, "Test iPhone is your second screen"));
    // What the Mac host can't do yet isn't offered.
    for label in ["Graphics tablet", "Turn upright", "Not now"] {
        assert!(!shows(&home, label), "{label}");
    }
    // The sound stays on the Mac until the user chooses the device.
    assert!(!shared.audio_enabled.load(Ordering::SeqCst));
    press(&mut home, "Sound on Mac");
    assert!(shared.audio_enabled.load(Ordering::SeqCst));
    press(&mut home, "Sound on iPhone");
    assert!(!shared.audio_enabled.load(Ordering::SeqCst));
    assert!(shows(&home, "Sound on Mac"));
    let size = |name| home.get_by_role_and_label(Role::RadioButton, name);
    assert!(shows(&home, "Text size"));
    let normal = size("Normal").accesskit_node().toggled();
    assert_eq!(normal, Some(Toggled::True));
    snapshot(&mut home, "mac-second");
    home.get_by_role_and_label(Role::RadioButton, "Bigger text")
        .click();
    home.run_steps(4);
    let chosen = shared.vdd_resolutions.lock().choices.chosen(DEVICE_ID);
    assert_eq!(chosen, Some((1210, 834)));
    press(&mut home, "Disconnect");
    assert!(!shared.client_connected());
    results.extend_harness(&mut home);

    // One that takes its time says so and can be called off.
    let shared = self::shared();
    connect(&shared, wifi(), Duration::from_secs(8));
    let mut home = window(&shared, OPENS);
    assert!(shows(&home, "Adding your second screen"));
    snapshot(&mut home, "mac-starting-late");
    press(&mut home, "Cancel");
    assert!(!shared.client_connected());
    results.extend_harness(&mut home);
    mac.afresh();
}

fn the_mac_gets_the_name_its_user_gives_it(mac: &Mac, results: &mut SnapshotResults) {
    let tap = |home: &Harness<'_, AnalyzerApp>| -> String {
        let card = home.get_by_label("Tap this Mac");
        card.accesskit_node().data().description().unwrap().into()
    };
    let shared = shared();
    let mut home = window(&shared, OPENS);
    assert_eq!(tap(&home), "Tap Test Mac on your iPhone or iPad.");
    press(&mut home, "Rename this Mac");
    no_windows_wording(&mut home, "the name");
    snapshot(&mut home, "mac-name-box");
    home.get_by_role_and_label(Role::TextInput, "Name of this Mac")
        .type_text("Studio");
    home.run_steps(4);
    press(&mut home, "Save");
    assert_eq!(shared.computer.shown(), "Studio");
    assert_eq!(tap(&home), "Tap Studio on your iPhone or iPad.");
    results.extend_harness(&mut home);
    mac.afresh();
}

fn the_device_moves_where_the_user_puts_it(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    live(&shared, wifi());
    let mut home = window(&shared, OPENS);
    let device = home.get_by_role_and_label(Role::Slider, SIDE);
    assert_eq!(device.value().as_deref(), Some("Right of your Mac"));
    let from = device.rect().center();
    let left = egui::pos2(OPENS.x - from.x, from.y);
    home.drag_at(from);
    home.run_steps(1);
    home.hover_at(from - vec2(40.0, 0.0));
    home.run_steps(1);
    home.hover_at(left);
    snapshot(&mut home, "mac-drag");
    assert_eq!(
        shared.desk.side(DEVICE_ID),
        Side::Right,
        "still in the hand"
    );
    home.drop_at(left);
    home.run_steps(4);
    assert_eq!(shared.desk.side(DEVICE_ID), Side::Left);
    // Away from the pointer.
    home.hover_at(egui::pos2(4.0, OPENS.y - 4.0));
    snapshot(&mut home, "mac-second-left");

    for (key, side, says) in [
        (Key::ArrowUp, Side::Above, "Above your Mac"),
        (Key::ArrowRight, Side::Right, "Right of your Mac"),
        (Key::ArrowDown, Side::Below, "Below your Mac"),
        (Key::ArrowLeft, Side::Left, "Left of your Mac"),
    ] {
        home.get_by_role_and_label(Role::Slider, SIDE).focus();
        home.run_steps(1);
        home.key_press(key);
        home.run_steps(3);
        assert_eq!(shared.desk.side(DEVICE_ID), side);
        let device = home.get_by_role_and_label(Role::Slider, SIDE);
        assert_eq!(device.value().as_deref(), Some(says));
    }
    results.extend_harness(&mut home);

    // Two screens on the desk, as macOS has them, and a move it refused.
    let shared = self::shared();
    let mut device = screen(4072, 1210, 834);
    device.ipad = true;
    shared.desk.seen(
        0,
        vec![screen(0, 1512, 982), screen(1512, 2560, 1440), device],
        Some(DEVICE_ID),
    );
    live(&shared, wifi());
    let mut home = window(&shared, OPENS);
    snapshot(&mut home, "mac-two-screens");
    shared.desk.fail_for_test();
    home.run_steps(4);
    // Not pressed: it would open System Settings.
    home.get_by_role_and_label(Role::Button, "Arrange it in System Settings");
    snapshot(&mut home, "mac-not-moved");
    results.extend_harness(&mut home);
    mac.afresh();
}

/// A Mac with two screens and an iPad left of them.
fn two_screens(mac: &Mac) -> SharedControl {
    mac.afresh();
    let shared = shared();
    let mut device = screen(-1210, 1210, 834);
    device.ipad = true;
    let screens = vec![device, screen(0, 1512, 982), screen(1512, 2560, 1440)];
    shared.desk.seen(0, screens, Some(DEVICE_ID));
    live(&shared, wifi());
    shared
}

/// Nothing of the header is under them, on the first page and on the others.
/// In full screen they are away.
fn the_windows_own_buttons_stand_in_the_header(mac: &Mac, results: &mut SnapshotResults) {
    let shared = two_screens(mac);
    for (full_screen, first) in [(false, 90.0..100.0), (true, 25.0..30.0)] {
        let mut home = window_of(&shared, OPENS, |app| app.with_its_own_bar(full_screen));
        let logo = home.get_by_label("EternalMonitor").rect();
        assert!(logo.left() > first.start, "{logo:?}");
        if !full_screen {
            snapshot(&mut home, "mac-own-bar");
        }
        press(&mut home, "Settings");
        let back = home.get_by_role_and_label(Role::Button, "Back").rect();
        assert!(first.contains(&(back.left() + 12.0)), "{back:?}");
        results.extend_harness(&mut home);
    }
    mac.afresh();
}

/// Not a check: pictures to look at, in the folder `EM_UI_REVIEW_DIR`.
#[test]
#[ignore = "writes pictures for a review"]
fn review_window() {
    let folder = PathBuf::from(std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR"));
    let mac = Mac::new();
    let shared = two_screens(&mac);
    for (name, size) in [("mac", OPENS), ("mac-large", vec2(1728.0, 1080.0))] {
        for (bar, own) in [("old", false), ("own", true)] {
            let mut home = window_of(&shared, size, |app| match own {
                true => app.with_its_own_bar(false),
                false => app,
            });
            home.run_steps(10);
            let path = folder.join(format!("{name}-{bar}.png"));
            home.render().unwrap().save(path).unwrap();
        }
    }
}

fn mirror_shows_the_main_screen(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    live(&shared, cable());
    let mut home = window(&shared, OPENS);
    assert!(shows(&home, "Connected by cable"));
    assert!(
        SettingsFile::load().mac_second_screen,
        "on in a new install"
    );
    // Whether or not a stream runs, the display goes at once.
    let asked = || SECOND_SCREEN_SWITCHED_OFF.load(Ordering::SeqCst);
    let before = asked();
    home.get_by_label("Mirror").click();
    home.run_steps(4);
    assert!(!SettingsFile::load().mac_second_screen);
    let deadline = Instant::now() + Duration::from_secs(5);
    while asked() == before {
        assert!(Instant::now() < deadline, "the display was left there");
        std::thread::sleep(Duration::from_millis(5));
    }
    *shared.mac_second_screen.lock() = SecondScreenStatus::Off;
    home.run_steps(4);
    assert!(shows(&home, "Test iPhone shows this screen"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());
    snapshot(&mut home, "mac-mirror");
    press(&mut home, "Fill the iPhone");
    snapshot(&mut home, "mac-mirror-fill");
    press(&mut home, "Show everything");
    home.get_by_role_and_label(Role::Button, "Fill the iPhone");

    home.get_by_label("Second screen").click();
    home.run_steps(4);
    assert!(SettingsFile::load().mac_second_screen);
    assert!(shows(&home, "Adding your second screen"));
    results.extend_harness(&mut home);
    mac.afresh();
}

/// A Mac is silent while the device has its sound, also for an older app that
/// says nothing about it, until both are chosen.
fn a_mac_plays_too_only_when_someone_chose_that(mac: &Mac, results: &mut SnapshotResults) {
    mac.afresh();
    let shared = shared();
    live(&shared, wifi());
    let mut home = window(&shared, OPENS);
    let too = |home: &Harness<'_, AnalyzerApp>| {
        let switch = home.query_by_role_and_label(Role::CheckBox, "Play on the Mac too")?;
        Some(switch.accesskit_node().toggled() == Some(Toggled::True))
    };
    assert_eq!(too(&home), None, "the sound stays on the Mac");
    press(&mut home, "Sound on Mac");
    assert_eq!(too(&home), Some(false));
    assert!(shared.sound_moves());
    let mut device = Tapper::new(&shared, DEVICE_ID);
    assert_eq!(device.hears().sound, SOUND_ONLY_HERE);
    device.tap(SCREEN_SOUND, SOUND_HERE);
    home.run_steps(4);
    assert!(shared.sound_moves());
    snapshot(&mut home, "mac-sound-moves");
    device.tap(SCREEN_SOUND, SOUND_ON_BOTH);
    home.run_steps(4);
    assert_eq!(too(&home), Some(true));
    assert!(!shared.sound_moves());
    assert!(SettingsFile::load().mac_plays_too && SettingsFile::load().pc_plays_too);
    device.tap(SCREEN_SOUND, SOUND_ONLY_HERE);
    device.tap(SCREEN_SOUND, SOUND_NOT_HERE);
    home.run_steps(4);
    assert!(!shared.sound_moves(), "the device doesn't play it");
    results.extend_harness(&mut home);
    mac.afresh();
}

/// The panel on the device: everything it is offered does something, and
/// what a Mac can't do isn't offered and changes nothing.
fn the_device_asks_for_what_a_mac_can_do(mac: &Mac) {
    let shared = shared();
    live(&shared, wifi());
    let (supervisor_tx, asked) = std::sync::mpsc::channel();
    let mut home = window_asking(&shared, OPENS, supervisor_tx, |app| app);
    let mut device = Tapper::new(&shared, DEVICE_ID);
    let restarted = || {
        assert_eq!(asked.try_iter().count(), 1, "the stream restarts once");
        CURRENT_GENERATION.fetch_add(1, Ordering::SeqCst);
    };
    let both = 1 << MODE_SECOND_SCREEN | 1 << MODE_MIRROR;
    let now = device.hears();
    assert_eq!(
        (now.modes, now.mode, now.busy),
        (both, MODE_SECOND_SCREEN, 0)
    );
    assert_eq!(
        now.can,
        1 << SCREEN_MODE | 1 << SCREEN_SIDE | 1 << SCREEN_TEXT
    );
    assert_eq!((now.side, now.turn), (SIDE_RIGHT, 0));
    assert_eq!(now.text, TEXT_NORMAL);

    for (kind, value) in [(SCREEN_MODE, MODE_TABLET), (SCREEN_TURN, TURN_UPRIGHT)] {
        let before = device.hears();
        device.tap(kind, value);
        home.run_steps(4);
        let mut now = device.hears();
        now.handled = before.handled;
        assert_eq!(now, before, "{kind}");
    }
    assert!(!shared.tablet_requested.load(Ordering::SeqCst));
    assert_eq!(asked.try_iter().count(), 0, "the stream goes on");

    // The text size, "Changing" until macOS has set it.
    device.tap(SCREEN_TEXT, TEXT_BIGGER);
    home.run_steps(4);
    let now = device.hears();
    assert_eq!((now.text, now.busy), (TEXT_NORMAL, 1 << SCREEN_TEXT));
    shared.vdd_live.lock().size = Some((1210, 834));
    home.run_steps(4);
    let now = device.hears();
    assert_eq!((now.text, now.busy), (TEXT_BIGGER, 0));
    assert_eq!(asked.try_iter().count(), 0, "the stream goes on");

    // Mirror, once the stream has restarted, and Fill in it.
    device.tap(SCREEN_MODE, MODE_MIRROR);
    home.run_steps(4);
    assert!(!SettingsFile::load().mac_second_screen);
    let now = device.hears();
    assert_eq!((now.mode, now.busy), (MODE_MIRROR, 1 << SCREEN_MODE));
    restarted();
    *shared.mac_second_screen.lock() = SecondScreenStatus::Off;
    home.run_steps(4);
    let now = device.hears();
    assert_eq!((now.mode, now.busy), (MODE_MIRROR, 0));
    assert_eq!((now.modes, now.side), (both, 0));
    assert_eq!(now.can, 1 << SCREEN_MODE | 1 << SCREEN_FIT);
    device.tap(SCREEN_FIT, FIT_FILL);
    home.run_steps(4);
    assert_eq!(device.hears().fit, FIT_FILL);
    home.get_by_label_contains("It fills the iPhone");
    device.tap(SCREEN_FIT, FIT_WHOLE_PICTURE);
    home.run_steps(4);
    assert_eq!(device.hears().fit, FIT_WHOLE_PICTURE);
    assert_eq!(asked.try_iter().count(), 0, "Fill leaves the stream alone");

    // Back: on its way until macOS has the second screen.
    device.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
    home.run_steps(4);
    assert!(SettingsFile::load().mac_second_screen);
    restarted();
    home.run_steps(4);
    let now = device.hears();
    assert_eq!((now.mode, now.busy), (MODE_SECOND_SCREEN, 1 << SCREEN_MODE));
    let can = 1 << SCREEN_MODE | 1 << SCREEN_TEXT;
    assert_eq!(now.can, can, "nothing to move yet");
    // While the Mac is locked it doesn't come, and the device hears why.
    *shared.capture_block.lock() = Some(CaptureBlock::SecureDesktop);
    home.run_steps(4);
    assert_eq!(device.hears().busy, 0);
    *shared.capture_block.lock() = None;
    *shared.mac_second_screen.lock() = SecondScreenStatus::Active(9);
    home.run_steps(4);
    assert_eq!(device.hears().busy, 0);

    // It failed: the device gets the mirror, and asking again tries again.
    *shared.mac_second_screen.lock() = SecondScreenStatus::Unavailable("refused".into());
    home.run_steps(4);
    let now = device.hears();
    assert_eq!((now.mode, now.busy), (MODE_MIRROR, 0));
    let tries = || SECOND_SCREEN_TRIED_AGAIN.load(Ordering::SeqCst);
    let before = tries();
    device.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
    home.run_steps(4);
    assert_eq!(tries(), before + 1);
    assert_eq!(
        asked.try_iter().count(),
        0,
        "the main screen's picture goes on"
    );

    // The side, "Changing" until macOS has moved the screen. No test does.
    let shared = self::shared();
    live(&shared, wifi());
    let mut home = window(&shared, OPENS);
    let mut device = Tapper::new(&shared, DEVICE_ID);
    device.tap(SCREEN_SIDE, SIDE_ABOVE);
    home.run_steps(4);
    assert_eq!(shared.desk.side(DEVICE_ID), Side::Above);
    let now = device.hears();
    assert_eq!((now.side, now.busy), (SIDE_ABOVE, 1 << SCREEN_SIDE));
    mac.afresh();
}

/// Each permission macOS still wants is one sentence with one button, gone
/// by itself once it is given. Not pressed here: it would open System
/// Settings.
fn each_permission_has_one_button(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    let mut home = window(&shared, OPENS);
    let open = "Open System Settings";
    assert_eq!(buttons(&home, open), 0);

    // Without touch and the keyboard the picture still works: the code stays.
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    home.run_steps(4);
    assert!(shows(&home, ASK_CONTROL) && shows_code(&home));
    assert_eq!(buttons(&home, open), 1);
    snapshot(&mut home, "mac-accessibility-off");

    // The network comes before touch. A code would lead nowhere without it.
    shared.local_network_refused.store(true, Ordering::SeqCst);
    home.run_steps(4);
    assert!(shows(&home, ASK_NETWORK) && !shows_code(&home));
    assert!(!shows(&home, ASK_CONTROL));
    assert_eq!(buttons(&home, open), 1);
    snapshot(&mut home, "mac-local-network-off");
    shared.local_network_refused.store(false, Ordering::SeqCst);

    // Without the picture too, only the picture is asked for.
    *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
    home.run_steps(4);
    assert!(shows(&home, ASK_PICTURE) && !shows_code(&home));
    assert!(!shows(&home, ASK_CONTROL));
    assert_eq!(buttons(&home, open), 1);
    snapshot(&mut home, "mac-screen-recording-off");

    // Back from System Settings, macOS wants the app opened again.
    home.state_mut().sent_for_screen_recording();
    home.run_steps(4);
    assert_eq!(buttons(&home, open), 0);
    assert_eq!(buttons(&home, "Reopen EternalMonitor"), 1);
    snapshot(&mut home, "mac-reopen");
    results.extend_harness(&mut home);
    let mut home = window(&shared, OPENS);

    // A device that connects meanwhile is named, and shows no screen.
    connect(&shared, wifi(), Duration::ZERO);
    home.run_steps(4);
    assert!(shows(&home, DEVICE) && shows(&home, ASK_PICTURE));
    assert!(!shows(&home, "Test iPhone is your second screen"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());
    assert_eq!(buttons(&home, open), 1);
    assert_eq!(buttons(&home, "iPhone settings"), 1);
    snapshot(&mut home, "mac-screen-recording-off-connected");

    *shared.capture_block.lock() = None;
    picture(&shared, wifi());
    *shared.mac_second_screen.lock() = SecondScreenStatus::Active(9);
    home.run_steps(8);
    assert!(shows(&home, "Test iPhone is your second screen"));
    assert!(shows(&home, IPHONE_CONTROL) && !shows(&home, ASK_PICTURE));
    assert_eq!(buttons(&home, "iPhone settings"), 1);
    snapshot(&mut home, "mac-accessibility-off-connected");

    *shared.input_blocked.lock() = Some(InputBlocked::ScreenLocked);
    home.run_steps(4);
    assert_eq!(buttons(&home, open), 0, "a locked Mac needs nothing");
    results.extend_harness(&mut home);
    mac.afresh();
}

/// The Keychain of a copy that isn't signed for it.
struct NoKeychain;
impl Keyring for NoKeychain {
    fn load(&self) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn store(&mut self, _: &[u8]) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    fn flush(&mut self) -> io::Result<Durability> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Without its list of paired devices a Mac takes no connection. The window
/// says so where the code would be, and in Settings.
fn a_mac_without_its_list_says_why(mac: &Mac) {
    let shared = shared();
    let dir = mac.dir.join("credentials");
    let mut home = window(&shared, OPENS);
    assert!(shows_code(&home));

    v3::enable_in(&shared, &dir, NoKeychain);
    let test_copy = "This copy can't make a private connection";
    home.run_steps(4);
    assert!(shows(&home, test_copy) && !shows_code(&home));
    press(&mut home, "Settings");
    assert!(shows(&home, test_copy));
    assert_eq!(buttons(&home, "Start over"), 0);
    drop(home);

    std::fs::write(dir.join("host-id"), b"short").unwrap();
    v3::enable_in(&shared, &dir, NoKeychain);
    let mut home = window(&shared, OPENS);
    let unreadable = "This Mac can't read its list of devices";
    assert!(shows(&home, unreadable) && !shows_code(&home));
    assert_eq!(buttons(&home, "Start over"), 1);
    press(&mut home, "Settings");
    assert!(shows(&home, unreadable));
    assert_eq!(buttons(&home, "Start over"), 1);
    mac.afresh();
}

const TOUR_SIDE: &str = "Drag the iPhone to the side it sits on";
const TOUR_OFFER: &str = "Two things to try on this Mac?";

/// It comes with the Mac's own picture, not with the sentence that stands for
/// it, and explains only what this window has.
fn the_short_tour_speaks_of_a_mac(mac: &Mac, results: &mut SnapshotResults) {
    let seconds = |home: &mut Harness<'_, AnalyzerApp>, seconds: usize| home.run_steps(seconds * 4);
    let device = || {
        let shared = shared();
        let mut device = screen(1512, 1210, 834);
        device.ipad = true;
        let screens = vec![screen(0, 1512, 982), device];
        shared.desk.seen(0, screens, Some(DEVICE_ID));
        live(&shared, wifi());
        shared
    };
    SettingsFile {
        tour_due: true,
        ..settings()
    }
    .save()
    .unwrap();
    let shared = device();
    *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
    let mut home = window(&shared, OPENS);
    seconds(&mut home, 8);
    assert!(shows(&home, ASK_PICTURE) && !shows(&home, TOUR_SIDE));
    assert!(SettingsFile::load().tour_due, "it is still to come");
    // Then one card at a time.
    *shared.capture_block.lock() = None;
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    seconds(&mut home, 8);
    assert!(shows(&home, IPHONE_CONTROL) && !shows(&home, TOUR_SIDE));
    *shared.input_blocked.lock() = None;
    seconds(&mut home, 5);
    assert!(shows(&home, TOUR_SIDE) && shows(&home, "1 of 3"));
    snapshot(&mut home, "mac-tour-side");
    press(&mut home, "Already correct");
    let stands_at = |home: &mut Harness<'_, AnalyzerApp>, left: f32| {
        let windows = &mut home.input_mut().viewports;
        let window = windows.entry(egui::ViewportId::ROOT).or_default();
        window.outer_rect = Some(egui::Rect::from_min_size(egui::pos2(left, 80.0), OPENS));
        home.run_steps(4);
    };
    stands_at(&mut home, 300.0);
    assert!(shows(&home, "Now drag this window onto your iPhone"));
    stands_at(&mut home, 1400.0);
    press(&mut home, "Next");
    press(&mut home, "Help");
    assert!(shows(
        &home,
        "With \"Send feedback\" you can tell us what went wrong"
    ));
    assert_eq!(buttons(&home, "Send feedback"), 1);
    assert_eq!(buttons(&home, "Fix a problem"), 0);
    snapshot(&mut home, "mac-tour-help");
    press(&mut home, "Done");
    results.extend_harness(&mut home);

    // After the device's own it is offered, once nothing else is asked.
    let shared = device();
    let mut home = window(&shared, OPENS);
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    let mut tapper = Tapper::new(&shared, DEVICE_ID);
    tapper.tap(SCREEN_TOUR, TOUR_ON);
    home.run_steps(1);
    press(&mut home, "Help");
    press(&mut home, "Show the short tour");
    assert!(shows(&home, "It comes after the tour on your iPhone"));
    tapper.tap(SCREEN_TOUR, TOUR_DONE);
    seconds(&mut home, 1);
    assert!(shows(&home, TOUR_SIDE), "asked for, it comes");
    results.extend_harness(&mut home);

    SettingsFile {
        tour_due: true,
        ..settings()
    }
    .save()
    .unwrap();
    let shared = device();
    let mut home = window(&shared, OPENS);
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    Tapper::new(&shared, DEVICE_ID).tap(SCREEN_TOUR, TOUR_DONE);
    seconds(&mut home, 4);
    assert!(shows(&home, IPHONE_CONTROL) && !shows(&home, TOUR_OFFER));
    *shared.input_blocked.lock() = None;
    seconds(&mut home, 3);
    assert!(shows(&home, TOUR_OFFER));
    snapshot(&mut home, "mac-tour-offer");
    results.extend_harness(&mut home);
    mac.afresh();
}

/// A Mac never takes an app from before the private connection, so it offers
/// only the Beta app. During the first start as well.
fn an_older_app_needs_the_beta(mac: &Mac, results: &mut SnapshotResults) {
    const WANTS: &str = "A device with an older app wants to connect";
    for first in [false, true] {
        let mut settings = settings();
        if first {
            settings.start_new_install(false);
            settings.welcome = Welcome::Connect;
        }
        settings.save().unwrap();
        let shared = shared();
        shared.session.lock().set_connections(Connections::V3);
        let mut home = window(&shared, OPENS);
        assert!(!shows(&home, WANTS));
        ask(&shared);
        home.run_steps(4);
        assert!(shows(&home, WANTS));
        assert_eq!(buttons(&home, "Get the Beta app"), 1);
        assert_eq!(buttons(&home, "Let it connect"), 0);
        snapshot(
            &mut home,
            ["mac-older-app", "mac-older-app-first"][usize::from(first)],
        );
        press(&mut home, "Not now");
        ask(&shared);
        home.run_steps(4);
        assert!(!shows(&home, WANTS), "not again today");
        results.extend_harness(&mut home);
        mac.afresh();
    }
}

fn a_second_screen_that_failed_mirrors_and_says_so(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    live(&shared, wifi());
    // It keeps asking macOS for this one by itself.
    *shared.mac_second_screen.lock() = SecondScreenStatus::NotCapturable(9);
    let mut home = window(&shared, OPENS);
    assert!(shows(&home, "Mirroring for now"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());
    snapshot(&mut home, "mac-second-not-shared");

    *shared.mac_second_screen.lock() = SecondScreenStatus::Unavailable("refused".into());
    home.run_steps(4);
    assert!(shows(&home, "The second screen didn't start"));
    home.get_by_role_and_label(Role::Button, "Try again");
    snapshot(&mut home, "mac-second-failed");
    press(&mut home, "What happened");
    snapshot(&mut home, "mac-second-failed-explained");
    let asked = || SECOND_SCREEN_TRIED_AGAIN.load(Ordering::SeqCst);
    let before = asked();
    press(&mut home, "Try again");
    assert_eq!(asked(), before + 1, "the button asks for the second screen");
    results.extend_harness(&mut home);
    mac.afresh();
}

fn what_is_in_the_way_has_one_button(mac: &Mac, results: &mut SnapshotResults) {
    use eternal_host::startup::port;
    let shared = shared();
    let mut state = |name: &str, says: &str, button: &str| {
        let mut home = window(&shared, OPENS);
        assert!(shows(&home, says), "{name}: {says}");
        assert_eq!(buttons(&home, button), 1, "{name}");
        assert!(!shows_code(&home), "{name}: a code that leads nowhere");
        snapshot(&mut home, name);
        results.extend_harness(&mut home);
    };

    PIPELINE_STATS.lock().pipeline_running = false;
    let off = "Click Start streaming so your iPhone or iPad can connect.";
    state("mac-off", off, "Start streaming");
    shared.sharing_stopped.store(true, Ordering::SeqCst);
    let stopped = "You stopped sharing this Mac's screen";
    state("mac-sharing-stopped", stopped, "Start streaming");
    shared.sharing_stopped.store(false, Ordering::SeqCst);

    let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let held = holder.local_addr().unwrap().port();
    assert!(!port::check(held));
    state(
        "mac-port-taken",
        "Another program is in the way",
        "Try again",
    );
    drop(holder);
    assert!(port::check(held));

    mac.afresh();
    PIPELINE_STATS.lock().listen_addr = "unknown:9876".into();
    let offline = "This Mac isn't on a network";
    state("mac-offline", offline, "Open network settings");
    mac.afresh();

    // A cable that isn't used is named, with nothing to repair on a Mac.
    live(&shared, wifi());
    PIPELINE_STATS.lock().usb_devices = 1;
    PIPELINE_STATS.lock().usb_ipads = 1;
    let (supervisor_tx, asked) = std::sync::mpsc::channel();
    let mut home = window_asking(&shared, OPENS, supervisor_tx, |app| app);
    home.run_steps(24);
    assert!(shows(
        &home,
        "The cable is plugged in, but you're still on Wi-Fi."
    ));
    assert!(!shows(&home, "Use the cable"));
    snapshot(&mut home, "mac-cable-unused");

    *shared.capture_block.lock() = Some(CaptureBlock::SecureDesktop);
    home.run_steps(4);
    assert!(shows(&home, "This Mac is locked"));
    snapshot(&mut home, "mac-locked");

    // A change of the display that goes on for more than a minute.
    let ago = |seconds| {
        *shared.capture_block.lock() = Some(CaptureBlock::DisplayChanging);
        *shared.capture_blocked_since.lock() =
            Instant::now().checked_sub(Duration::from_secs(seconds));
    };
    let reopen = "Reopen EternalMonitor";
    ago(50);
    home.run_steps(4);
    assert!(shows(&home, "macOS is changing the display"));
    assert_eq!(buttons(&home, reopen), 0);
    ago(61);
    home.run_steps(4);
    assert!(shows(&home, "macOS is changing the display"));
    assert_eq!(buttons(&home, reopen), 1);
    snapshot(&mut home, "mac-display-changing-long");

    // The stream keeps failing: the next try is up to a minute away.
    *shared.capture_block.lock() = None;
    shared.waits_a_minute.store(true, Ordering::SeqCst);
    PIPELINE_STATS.lock().stream_status = Some(StreamStatus::Recovering);
    PIPELINE_STATS.lock().pipeline_running = false;
    home.run_steps(4);
    assert!(shows(&home, "The picture keeps stopping"));
    assert_eq!(buttons(&home, "Try again"), 1);
    snapshot(&mut home, "mac-keeps-stopping");
    assert_eq!(asked.try_iter().count(), 0, "nobody has clicked yet");
    press(&mut home, "Try again");
    assert!(
        matches!(
            asked.try_recv(),
            Ok(SupervisorCommand::StartFromHeader { restart: true, .. })
        ),
        "the button starts the stream again at once"
    );
    shared.waits_a_minute.store(false, Ordering::SeqCst);
    results.extend_harness(&mut home);
    mac.afresh();
}

fn a_known_device_is_waited_for_by_name(mac: &Mac, results: &mut SnapshotResults) {
    known_device().save().unwrap();
    let shared = shared();
    let mut home = window(&shared, OPENS);
    assert!(shows(&home, "Ready when you are") && !shows_code(&home));
    snapshot(&mut home, "mac-back");
    home.get_by_role_and_label(Role::CheckBox, "Streaming");
    press(&mut home, "Connect another device");
    assert!(shows_code(&home));
    no_windows_wording(&mut home, "another device");
    press(&mut home, "Back to Test iPhone");

    // One on a cable waits for the user once they disconnect it here.
    shared.cables.plug_in_for_test(7);
    live(&shared, cable());
    home.run_steps(4);
    press(&mut home, "Disconnect");
    assert!(shows(&home, "Test iPhone is disconnected"));
    snapshot(&mut home, "mac-disconnected");
    results.extend_harness(&mut home);
    mac.afresh();
}

/// Settings, Performance and the feedback form, with a device connected.
fn the_code_comes_before_an_open_page(mac: &Mac, results: &mut SnapshotResults) {
    mac.afresh();
    let shared = shared();
    let mut window = window(&shared, OPENS);
    press(&mut window, "Help");
    press(&mut window, "What's new");
    window.get_by_label("What's new in EternalMonitor");
    ask(&shared);
    window.run_steps(4);
    let code = format!("{:06}", shared.pairing.lock().code());
    window.get_by_label(&format!("{} {}", &code[..3], &code[3..]));
    results.extend_harness(&mut window);
}

fn the_other_pages_speak_of_a_mac(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    live(&shared, cable());
    let mut window = window(&shared, OPENS);
    press(&mut window, "Settings");
    window.get_by_label("Your devices");
    snapshot(&mut window, "mac-settings");
    open_advanced(&mut window);
    no_windows_wording(&mut window, "Settings, Advanced");
    // Automatic is the format of the Mac's own encoder, and Reset goes back
    // to it.
    let format = |value| {
        By::new()
            .role(Role::ComboBox)
            .label("Video format")
            .value(value)
    };
    window.get(format("Automatic (HEVC)")).scroll_to_me();
    window.run_steps(30);
    snapshot(&mut window, "mac-settings-advanced");
    window.get(format("Automatic (HEVC)")).click();
    window.run_steps(4);
    window.get_by_label("H.264").click();
    window.run_steps(4);
    window.get(format("H.264"));
    assert!(!shared.hevc_enabled.load(Ordering::SeqCst));
    window
        .get_by_role_and_label(Role::Button, "Reset")
        .scroll_to_me();
    window.run_steps(30);
    press(&mut window, "Reset");
    assert!(shared.hevc_enabled.load(Ordering::SeqCst));
    window.get_by_label("Off. Sound plays on this Mac.");
    let audio = window.get_by_role_and_label(Role::CheckBox, "Stream Mac audio");
    audio.scroll_to_me();
    window.run_steps(4);
    let audio = window.get_by_role_and_label(Role::CheckBox, "Stream Mac audio");
    audio.click();
    window.run_steps(4);
    assert!(shared.audio_enabled.load(Ordering::SeqCst));
    window.get_by_label("Starts when your iPhone connects.");
    window
        .get_by_role_and_label(Role::Button, "Performance")
        .scroll_to_me();
    window.run_steps(4);
    press(&mut window, "Performance");
    no_windows_wording(&mut window, "Performance");
    press(&mut window, "Back");
    press(&mut window, "Back");
    press(&mut window, "Help");
    // They are about Windows Firewall, the cable and the display driver.
    for windows_only in ["Check connection", "Fix a problem"] {
        assert!(!shows(&window, windows_only), "{windows_only}");
    }
    press(&mut window, "Send feedback");
    window.get_by_role_and_label(Role::CheckBox, "Include app and Mac details");
    no_windows_wording(&mut window, "Send feedback");
    results.extend_harness(&mut window);
    mac.afresh();
}

/// The device says its settings to this Mac, or that it isn't allowed to
/// change them (`flags`).
fn says_its_settings(shared: &SharedControl, flags: u8) {
    let settings = [
        (DEVICE_TOUCH, DEVICE_ON),
        (DEVICE_SCREEN_ON, DEVICE_ON),
        (DEVICE_DRAW_WITH, DRAW_PENCIL),
        (DEVICE_DRAWING_AREA, 100),
        (DEVICE_FRAME_RATE, 0),
        (DEVICE_LIVE_NUMBERS, DEVICE_OFF),
        (DEVICE_COMMAND_KEY, COMMAND_CONTROL),
        (DEVICE_DRAWING_MODE, DEVICE_OFF),
        (DEVICE_FINGERS, FINGERS_TOUCHSCREEN),
    ];
    let setting = |(kind, value)| DeviceSetting {
        kind,
        can: true,
        value: vec![value],
    };
    let asker = Asker {
        session: shared.session.lock().session_id().unwrap(),
        device: DEVICE_ID,
        after: None,
    };
    let said = DeviceState {
        version: DEVICE_SETTINGS_VERSION,
        flags,
        preferred_fps: 120,
        handled: 0,
        revision: 0,
        settings: settings.map(setting).to_vec(),
    };
    shared.device_settings.hear(asker, said);
}

/// The device's own settings, without those for drawing in Windows apps and
/// for the Windows key, in words that fit a Mac.
fn the_devices_page_has_what_a_mac_has(mac: &Mac, results: &mut SnapshotResults) {
    use eternal_host::i18n::Lang;
    let open = |shared: &SharedControl, size, label: &str| {
        let mut page = window(shared, size);
        press(&mut page, label);
        page
    };
    let has_settings = |shared: &SharedControl| {
        let ControlMessage::Hello2(mut hello) = hello(13, TOKEN) else {
            unreachable!()
        };
        hello.feature_caps |= FEATURE_DEVICE_SETTINGS;
        let hello = ControlMessage::Hello2(hello);
        let mut session = shared.session.lock();
        session.handle_control(cable(), 0, hello, &Fixture(shared), Instant::now());
        drop(session);
        picture(shared, cable());
    };
    let everything = vec2(OPENS.x, 720.0);

    known_device().save().unwrap();
    let shared = shared();
    let mut page = open(&shared, everything, "iPhone settings");
    page.get_by_label("Open EternalMonitor on your iPhone to see its settings here");
    no_windows_wording(&mut page, "the device's page, away");

    // An app from before this page.
    live(&shared, cable());
    page.run_steps(4);
    page.get_by_label("Update EternalMonitor on your iPhone to change more here");
    page.get_by_label("Until then, touch is in its own Settings.");
    no_windows_wording(&mut page, "the device's page, older app");

    has_settings(&shared);
    says_its_settings(&shared, 0);
    page.run_steps(4);
    page.get_by_label("Touch is in this device's own Settings");
    page.get_by_label("To change it here, turn on \"Ask new devices for a code\" under \"This app\". Then connect your iPhone again.");
    no_windows_wording(&mut page, "the device's page, not paired");

    says_its_settings(&shared, DEVICE_ALLOWS);
    page.run_steps(4);
    press(&mut page, "More");
    page.run_steps(8);
    for row in ["Touch controls this Mac", "Keep the screen on"] {
        page.get_by_role_and_label(Role::CheckBox, row);
    }
    page.get_by_role_and_label(Role::CheckBox, "Show live numbers");
    page.get_by_label("While you use this Mac.");
    for windows_only in [
        "Drawing",
        "Drawing mode",
        "Draw with",
        "Fingers work as",
        "⌘ key acts as",
        "Mirror this monitor",
        "Second screen size",
        "Orientation",
    ] {
        assert!(!shows(&page, windows_only), "{windows_only}");
    }
    snapshot(&mut page, "mac-device");
    results.extend_harness(&mut page);
    every_row_there_was_is_still_there(&shared);

    for lang in Lang::ALL {
        SettingsFile {
            language: Some(lang.code().into()),
            ..known_device()
        }
        .save()
        .unwrap();
        eternal_host::i18n::activate(lang);
        let shown = eternal_host::i18n::about_device(eternal_host::i18n::Device::Iphone, || {
            eternal_host::i18n::tr("iPad settings")
        });
        let written = eternal_host::i18n::logical(shown).unwrap_or(shown);
        let mut page = open(&shared, vec2(SMALLEST.x, 1300.0), written);
        says_its_settings(&shared, DEVICE_ALLOWS);
        page.run_steps(4);
        let more = eternal_host::i18n::tr("More");
        press(&mut page, eternal_host::i18n::logical(more).unwrap_or(more));
        page.run_steps(8);
        nothing_is_covered(&page, SMALLEST.x, &format!("{}, the device", lang.code()));
        results.extend_harness(&mut page);
    }
    eternal_host::i18n::activate(Lang::En);
    mac.afresh();
}

/// "Fix it" repairs what goes wrong on a PC, so a Mac doesn't offer it.
fn a_picture_that_stops_offers_no_repair(mac: &Mac) {
    let shared = shared();
    live(&shared, wifi());
    let mut home = window(&shared, OPENS);
    for stop in 1..=4 {
        for _ in 0..6 {
            PIPELINE_STATS.lock().encode_frame_count += 30;
            pictures(&shared, wifi(), 40 + stop);
            home.run_steps(1);
            std::thread::sleep(Duration::from_millis(450));
        }
    }
    home.run_steps(4);
    assert!(shows(&home, "Test iPhone is your second screen"));
    for offer in ["Fix it", "Picture keeps freezing"] {
        assert!(!shows(&home, offer), "{offer}");
    }
    mac.afresh();
}

/// macOS tells the app that it exits, and ends the process after that: what
/// isn't saved yet is saved, and then the host's teardown runs, once.
fn every_quit_saves_and_cleans_up(mac: &Mac) {
    let quits = Arc::new(Mutex::new(Vec::new()));
    let seen = quits.clone();
    SettingsFile {
        mac_second_screen: false,
        ..settings()
    }
    .save()
    .unwrap();
    let shared = shared();
    live(&shared, wifi());
    let fills = || SettingsFile::load().ipad_fit.iter().any(|fit| fit.fill);
    let mut window = window_of(&shared, OPENS, |app| {
        app.quitting_with(move || seen.lock().unwrap().push(fills()))
    });
    window
        .get_by_role_and_label(Role::Button, "Fill the iPhone")
        .click();
    window.run_steps(1);
    assert!(!fills(), "saved a moment later");
    assert!(quits.lock().unwrap().is_empty());
    eframe::App::on_exit(window.state_mut());
    eframe::App::on_exit(window.state_mut());
    assert_eq!(*quits.lock().unwrap(), [true]);
    mac.afresh();
}

/// The home page at its smallest in every language, with the most it says:
/// every text and button is inside the window's width, and none is under
/// another. German is the longest and Arabic reads the other way.
fn home_fits_in_every_language(mac: &Mac, results: &mut SnapshotResults) {
    use eternal_host::i18n::Lang;
    for lang in Lang::ALL {
        let code = lang.code();
        SettingsFile {
            language: Some(code.into()),
            ..settings()
        }
        .save()
        .unwrap();
        let shared = shared();
        *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
        let mut home = window(&shared, SMALLEST);
        let fits = |home: &mut Harness<'_, AnalyzerApp>, state: &str| {
            home.run_steps(6);
            nothing_is_covered(home, SMALLEST.x, &format!("{code}, {state}"));
            if [Lang::De, Lang::Ar].contains(&lang) {
                home.snapshot(format!("mac-lang-{code}-{state}"));
            }
        };
        fits(&mut home, "waiting");
        shared.local_network_refused.store(true, Ordering::SeqCst);
        home.run_steps(4);
        nothing_is_covered(&home, SMALLEST.x, &format!("{code}, no local network"));
        shared.local_network_refused.store(false, Ordering::SeqCst);
        v3::enable_in(&shared, &mac.dir.join("credentials"), NoKeychain);
        home.run_steps(4);
        nothing_is_covered(&home, SMALLEST.x, &format!("{code}, no private connection"));
        *shared.v3.lock() = None;
        shared.session.lock().set_connections(Connections::V2);
        *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
        connect(&shared, wifi(), Duration::ZERO);
        fits(&mut home, "screen-recording-off");
        home.state_mut().sent_for_screen_recording();
        home.run_steps(4);
        nothing_is_covered(&home, SMALLEST.x, &format!("{code}, reopen"));
        *shared.capture_block.lock() = None;
        picture(&shared, wifi());
        *shared.mac_second_screen.lock() = SecondScreenStatus::Active(9);
        fits(&mut home, "second");
        // The last thing on the page is all there without scrolling.
        let bottom = home
            .get_all_by_role(Role::Button)
            .map(|button| button.rect().bottom())
            .fold(0.0, f32::max);
        assert!(bottom <= SMALLEST.y, "{code}: Disconnect ends at {bottom}");
        shared.deck.sample_on_a_device(Some(false));
        fits(&mut home, "second-or-deck");
        results.extend_harness(&mut home);
    }
    mac.afresh();
}

fn the_page_for_ai_agents_speaks_of_a_mac(mac: &Mac, results: &mut SnapshotResults) {
    let shared = shared();
    live(&shared, wifi());
    shared.agents.open(&mac.dir, "gui-mac".into());
    shared.agents.attach(|| {});
    let mut home = window(&shared, OPENS);
    press(&mut home, "Settings");
    press(&mut home, "Open");
    assert!(shows(&home, "“Put the iPhone on the left”"));
    no_windows_wording(&mut home, "agents, off");

    // Both are connected: whether they are on this Mac changes nothing.
    assert!(shared.agents.set_on(true));
    for (agent, key) in [(Agent::Claude, "key"), (Agent::ClaudeCode, "another key")] {
        shared.agents.connected(agent, key);
    }
    let request = Request {
        key: "key".into(),
        tool: Some("change_screen".into()),
        arguments: serde_json::json!({"side": "left"}),
    };
    let answer = shared.agents.request(&request).unwrap().unwrap();
    home.run_steps(4);
    drop(answer);
    home.get_by_label("Your iPhone: Right of your Mac, now Left of your Mac");
    snapshot(&mut home, "mac-agents");
    shared.agents.set_on(false);
    results.extend_harness(&mut home);
    mac.afresh();
}

/// The Mac host has no updates yet: its window never checks, offers or
/// installs one, even with automatic checks on and a newer version cached,
/// and a version mismatch only says which side is older.
fn updates_are_off(shared: &SharedControl, dir: &Path, results: &mut SnapshotResults) {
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
    window.run_steps(4);
    for offer in ["EternalMonitor 99.0 is ready", "Update now", "Later"] {
        assert!(window.query_by_label(offer).is_none(), "{offer}");
    }
    // The updater never started: it would have rewritten its state file.
    assert_eq!(
        (
            std::fs::read(&state).unwrap(),
            std::fs::metadata(&state).unwrap().modified().unwrap(),
        ),
        before,
        "the update state was read or written"
    );

    press(&mut window, "Settings");
    open_advanced(&mut window);
    window
        .get_by_label("This Mac doesn't update itself yet. New versions are on the website.")
        .scroll_to_me();
    window.run_steps(4);
    for control in [
        "Check for updates automatically",
        "Get Beta updates",
        "Check now",
        "Update now",
    ] {
        assert!(window.query_by_label(control).is_none(), "{control}");
    }
    // "Try the Beta", further up, has its own Download.
    let lowest = window
        .get_all_by_role_and_label(Role::Button, "Download")
        .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    lowest.unwrap().click();
    assert_eq!(opened(&mut window).as_deref(), Some(MAC_DOWNLOAD));

    // This Mac is older than the app: it says so, and where the new one is.
    press(&mut window, "Back");
    eternal_host::updates::note_ipad_protocol(3, 3);
    assert_eq!(
        eternal_host::updates::recent_mismatch(),
        Some(eternal_host::updates::OlderSide::Pc)
    );
    window.run_steps(4);
    window.get_by_label("EternalMonitor on this Mac is out of date");
    window.get_by_label(
        "The app on your iPhone or iPad is newer, so they can't connect. Download the new EternalMonitor for this Mac.",
    );
    for offer in [
        "Download from the website",
        "Update now",
        "Check for updates",
    ] {
        assert!(window.query_by_label(offer).is_none(), "{offer}");
    }
    snapshot(&mut window, "mac-version-mismatch");
    window
        .get_by_role_and_label(Role::Button, "Download")
        .click();
    assert_eq!(opened(&mut window).as_deref(), Some(MAC_DOWNLOAD));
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
    no_windows_wording(&mut window, "home, after a mismatch");
    results.extend_harness(&mut window);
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
        &[
            "Graphics tablet",
            "Check connection",
            "Fix a problem",
            "Skip setup",
        ],
    );
    press(&mut window, "Settings");
    open_advanced(&mut window);
    for label in ["Video format", "Listen on"] {
        window.get_by_role_and_label(Role::ComboBox, label);
    }
    absent(
        &window,
        &[
            "Graphics card",
            "Window drawing",
            "Video encoder",
            "Encoder input",
            "Open when Windows starts",
            "Keep running when I close the window",
        ],
    );
    no_windows_wording(&mut window, "Settings, everything open");
    // Nobody was ever here, and the limits have their place all the same.
    window
        .get_by_role_and_label(Role::Tab, "Your iPhone or iPad")
        .click();
    window.run_steps(4);
    press(&mut window, "More");
    for label in ["Frame rate limit", "Quality limit"] {
        window.get_by_role_and_label(Role::ComboBox, label);
    }
    absent(
        &window,
        &[
            "Second screen size",
            "Orientation",
            "Mirror this monitor",
            "Monitor",
        ],
    );
    no_windows_wording(&mut window, "Settings, the device's tab");
    results.extend_harness(&mut window);
}

/// Everything the two pages had before they were one, by its AutomationId.
/// The two limits moved to the device's; "Frame rate on this iPad" was "Frame
/// rate".
fn every_row_there_was_is_still_there(shared: &SharedControl) {
    use Role::{Button, CheckBox, ComboBox, Label, Link, RadioButton};
    const DEVICE_HAD: &Rows = &[
        (
            Button,
            &["Automatic", "Sharper", "Smoother", "30", "60", "120"],
        ),
        (
            CheckBox,
            &[
                "Touch controls this Mac",
                "Keep the screen on",
                "Show live numbers",
            ],
        ),
        (RadioButton, &["More room", "Normal", "Bigger text"]),
        (Label, &["Picture", "Text size", "Frame rate on this iPad"]),
    ];
    const MOVED: &Rows = &[(ComboBox, &["Frame rate limit", "Quality limit"])];
    const APP_HAD: &Rows = &[
        (
            Button,
            &[
                "Open",
                "Forget",
                "Download",
                "On your iPhone or iPad",
                "Show",
                "Write to us",
                "Performance",
                "Copy address",
                "New code",
                "Restart",
                "Stop",
                "Reset",
                "Enjoying EternalMonitor?",
            ],
        ),
        (CheckBox, &["Ask new iPads for a code", "Mac audio"]),
        (
            ComboBox,
            &["Language", "Video format", "Packet size", "Listen on"],
        ),
        (
            Link,
            &["sideband.studio", "Source code", "hello@sideband.studio"],
        ),
        (
            Label,
            &[
                "Use with your AI agent",
                "Forget all iPads",
                "On this Mac",
                "Tell us what you find",
                "What's new",
                "Send feedback",
                "Frame rate",
                "Delay",
                "Lost data",
                "Data rate",
                "More numbers",
                "Address",
                "Pairing code",
                "USB connection",
                "Streaming",
                "Mac audio",
                "Set everything to Automatic",
            ],
        ),
    ];
    let mut page = window(shared, vec2(820.0, 3000.0));
    says_its_settings(shared, DEVICE_ALLOWS);
    press(&mut page, "iPhone settings");
    press(&mut page, "More");
    page.run_steps(12);
    assert_eq!(missing(&page, DEVICE_HAD), [""; 0]);
    assert_eq!(missing(&page, MOVED), [""; 0]);
    page.get_by_role_and_label(Role::Tab, "This app").click();
    page.run_steps(4);
    press(&mut page, "Advanced");
    page.run_steps(12);
    assert_eq!(missing(&page, APP_HAD), [""; 0]);
    assert_eq!(missing(&page, MOVED).len(), 2, "each has one place");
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

/// What only the user can give comes first, one at a time.
fn the_first_start_of_a_mac(mac: &Mac, results: &mut SnapshotResults) {
    let mut first = settings();
    first.start_new_install(false);
    first.save().unwrap();
    let shared = shared();
    *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    let mut home = window_of(&shared, OPENS, |mut app| {
        app.opened_from_the_download();
        app
    });
    let image = |home: &Harness<'_, AnalyzerApp>, name: &str| {
        home.query_by_role_and_label(Role::Image, name).is_some()
    };
    assert_eq!(buttons(&home, "Move it there"), 1);
    snapshot(&mut home, "mac-first-move");
    press(&mut home, "Not now");
    assert!(shows(&home, "Let EternalMonitor show your screen"));
    assert_eq!(buttons(&home, "Open System Settings"), 1);
    assert_eq!(
        buttons(&home, "Not now"),
        0,
        "there is no picture without it"
    );
    snapshot(&mut home, "mac-first-screen");
    home.state_mut().sent_for_screen_recording();
    home.run_steps(4);
    assert_eq!(buttons(&home, "Reopen EternalMonitor"), 1);

    *shared.capture_block.lock() = None;
    home.run_steps(8);
    assert!(shows(&home, "Let your iPhone or iPad control this Mac"));
    *shared.input_blocked.lock() = None;
    home.run_steps(8);
    assert!(image(&home, "Code for the app"));
    snapshot(&mut home, "mac-first-app");
    shared.local_network_refused.store(true, Ordering::SeqCst);
    home.run_steps(8);
    assert!(shows(&home, "Let your iPhone or iPad find this Mac"));
    press(&mut home, "Not now");
    assert!(image(&home, "Code for the app"));
    press(&mut home, "I have it already");
    // The code would lead nowhere yet.
    assert!(!image(&home, "QR code"));
    shared.local_network_refused.store(false, Ordering::SeqCst);
    home.run_steps(4);
    assert!(image(&home, "QR code"));
    snapshot(&mut home, "mac-first-connect");
    iphone(&shared);
    home.run_steps(4);
    assert!(shows(&home, "You're connected"));
    snapshot(&mut home, "mac-first-done");
    results.extend_harness(&mut home);
    mac.afresh();
}

/// The pages only a Mac has, in the smallest window.
fn a_macs_first_start_fits_in_every_language(mac: &Mac) {
    use eternal_host::i18n::Lang;
    for lang in Lang::ALL {
        let code = lang.code();
        let mut first = SettingsFile {
            language: Some(code.into()),
            ..settings()
        };
        first.start_new_install(false);
        first.save().unwrap();
        let shared = shared();
        *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
        let mut home = window_of(&shared, SMALLEST, |mut app| {
            app.opened_from_the_download();
            app
        });
        let fits = |home: &mut Harness<'_, AnalyzerApp>, page: &str| {
            home.run_steps(8);
            nothing_is_covered(home, SMALLEST.x, &format!("{code}, first start, {page}"));
        };
        let press = |home: &mut Harness<'_, AnalyzerApp>, button: &'static str| {
            let id = By::new()
                .role(Role::Button)
                .predicate(move |node| node.author_id().unwrap_or("Not now") == button);
            home.get(id).click();
            home.run_steps(4);
        };
        fits(&mut home, "move");
        press(&mut home, "Not now");
        fits(&mut home, "screen");
        home.state_mut().sent_for_screen_recording();
        fits(&mut home, "reopen");
        *shared.capture_block.lock() = None;
        *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
        fits(&mut home, "control");
        *shared.input_blocked.lock() = None;
        shared.local_network_refused.store(true, Ordering::SeqCst);
        fits(&mut home, "network");
        shared.local_network_refused.store(false, Ordering::SeqCst);
        fits(&mut home, "app");
    }
    mac.afresh();
}

/// An iPhone with its second screen up.
fn iphone(shared: &SharedControl) {
    let mut hello = hello(12, TOKEN);
    if let ControlMessage::Hello2(hello) = &mut hello {
        (hello.screen_px_w, hello.screen_px_h) = (2622, 1206);
        (hello.screen_pt_w, hello.screen_pt_h) = (874, 402);
    }
    let actions =
        shared
            .session
            .lock()
            .handle_control(wifi(), 0, hello, &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, Some(wifi()));
    picture(shared, wifi());
    *shared.mac_second_screen.lock() = SecondScreenStatus::Active(9);
    shared.vdd_live.lock().size = Some((1748, 804));
}

/// The first start of a new install, to look at: `EM_UI_REVIEW_DIR` says
/// where to.
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_first_start() {
    let folder = std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR");
    let folder = Path::new(&folder);
    let mac = Mac::new();
    let mut first = settings();
    first.start_new_install(false);
    first.save().unwrap();
    let shared = shared();
    *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
    let mut home = window_of(&shared, OPENS, |mut app| {
        app.opened_from_the_download();
        app
    });
    let save = |home: &mut Harness<'_, AnalyzerApp>, name: &str| {
        home.run_steps(8);
        let path = folder.join(format!("first-mac-{name}.png"));
        home.render().unwrap().save(path).unwrap();
    };
    save(&mut home, "1-move");
    press(&mut home, "Not now");
    save(&mut home, "2-screen");
    drop(home);
    let mut home = window_of(&shared, OPENS, |mut app| {
        app.sent_for_screen_recording();
        app
    });
    save(&mut home, "3-reopen");
    *shared.capture_block.lock() = None;
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    save(&mut home, "4-control");
    *shared.input_blocked.lock() = None;
    save(&mut home, "5-app");
    press(&mut home, "I have it already");
    save(&mut home, "6-connect");
    iphone(&shared);
    save(&mut home, "7-done");
    mac.afresh();
}

/// The first start as it moves, at 30 frames a second.
#[test]
#[ignore = "writes review images; run explicitly"]
fn film_first_start() {
    let out = std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR");
    let out = Path::new(&out).join("film-mac");
    std::fs::create_dir_all(&out).unwrap();
    let mac = Mac::new();
    // As it moves for most people.
    std::env::remove_var("ETERNAL_REDUCED_MOTION");
    let mut first = settings();
    first.start_new_install(false);
    first.save().unwrap();
    let shared = shared();
    *shared.capture_block.lock() = Some(CaptureBlock::ScreenRecordingDenied);
    *shared.input_blocked.lock() = Some(InputBlocked::NoPermission);
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx: std::sync::mpsc::channel().0,
    };
    let mut home = Harness::builder()
        .with_size(vec2(854.0, 640.0))
        .with_pixels_per_point(1.5)
        .with_step_dt(1.0 / 30.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Mac));
    let mut frame = 0;
    let mut shoot = |home: &mut Harness<'_, AnalyzerApp>, frames: usize| {
        for _ in 0..frames {
            home.run_steps(1);
            let path = out.join(format!("{frame:03}.png"));
            home.render().unwrap().save(path).unwrap();
            frame += 1;
        }
    };
    home.run_steps(2);
    shoot(&mut home, 75);
    *shared.capture_block.lock() = None;
    shoot(&mut home, 75);
    *shared.input_blocked.lock() = None;
    shoot(&mut home, 75);
    home.get_by_role_and_label(Role::Button, "I have it already")
        .click();
    shoot(&mut home, 60);
    iphone(&shared);
    shoot(&mut home, 225);
    mac.afresh();
}

/// Both pages of settings, to look at: `EM_UI_REVIEW_DIR` says where to.
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_settings() {
    let folder = std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR");
    let folder = Path::new(&folder);
    let mac = Mac::new();
    known_device().save().unwrap();
    let shared = shared();
    let ControlMessage::Hello2(mut hello) = hello(13, TOKEN) else {
        unreachable!()
    };
    hello.feature_caps |= FEATURE_DEVICE_SETTINGS;
    let hello = ControlMessage::Hello2(hello);
    let now = Instant::now();
    let mut session = shared.session.lock();
    session.handle_control(cable(), 0, hello, &Fixture(&shared), now);
    drop(session);
    picture(&shared, cable());
    let save = |page: &mut Harness<'_, AnalyzerApp>, name: &str| {
        page.run_steps(12);
        let path = folder.join(format!("mac-{name}.png"));
        page.render().unwrap().save(path).unwrap();
    };
    for (size, name) in [(OPENS, "normal"), (vec2(820.0, 1300.0), "tall")] {
        let mut page = window(&shared, size);
        says_its_settings(&shared, DEVICE_ALLOWS);
        press(&mut page, "iPhone settings");
        if name == "tall" {
            press(&mut page, "More");
        }
        save(&mut page, &format!("device-{name}"));
        page.get_by_role_and_label(Role::Tab, "This app").click();
        page.run_steps(4);
        if name == "tall" {
            press(&mut page, "Advanced");
        }
        save(&mut page, &format!("app-{name}"));
    }
    mac.afresh();
}
