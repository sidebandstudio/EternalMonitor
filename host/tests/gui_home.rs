#![cfg(target_os = "macos")]
//! The home page from the code to the first picture and back, driven through
//! AccessKit, with a picture of every state in `snapshots/home-*.png`.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit::Role, vec2, Key, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::agents::{channel::Request, Agent, Answer, What};
use eternal_host::arrangement::{MonitorName, Screen, Side};
use eternal_host::camera::pc_camera::Problem;
use eternal_host::camera::wishes::Status;
use eternal_host::camera::{Camera, Program, Programs, Taken};
use eternal_host::control::{
    CaptureTarget, GuiControl, SharedControl, SupervisorCommand, TabletLeft, VddStatus,
    CAPTURE_VIRTUAL_SENTINEL,
};
use eternal_host::gui::{AnalyzerApp, Platform, ScreenMode};
use eternal_host::pairing::{NewPairing, Pairing};
use eternal_host::settings::{KnownIpad, SettingsFile, Welcome};
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::supervisor::{StreamStatus, CURRENT_GENERATION};
use eternal_host::transport::cable::way::{NotInstalled, Say};
use eternal_host::transport::cable::{Cable, Progress, View, Wish};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::{ConfigSource, Connections};
use eternal_host::vdd_settings::Orientation;
use eternal_wire::camera::wire::{self, Doing, State, Wanted};
use eternal_wire::v2::control::{
    ControlMessage, Hello2, ReceiverReport, StreamConfig, FEATURE_CHECKS_UPDATES, FEATURE_DECK,
    FEATURE_ONLY_DECK, FEATURE_SCREEN_CONTROLS, FEATURE_TABLET, FEATURE_WANTS_INPUT, FIT_FILL,
    FIT_WHOLE_PICTURE, MODE_MIRROR, MODE_SECOND_SCREEN, MODE_TABLET, SCREEN_FIT, SCREEN_MODE,
    SCREEN_SIDE, SCREEN_SOUND, SCREEN_TEXT, SCREEN_TOUR, SCREEN_TURN, SIDE_ABOVE, SIDE_BETWEEN,
    SOUND_HERE, SOUND_NOT_HERE, SOUND_ONLY_HERE, SOUND_ON_BOTH, TEXT_BIGGER, TOUR_BROKEN_OFF,
    TOUR_DONE, TOUR_ON, TURN_SIDEWAYS, TURN_UPRIGHT,
};

#[path = "support/tapper.rs"]
mod tapper;
use tapper::Tapper;

/// The window as it first opens, and the smallest it gets.
const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
/// The key in the QR code: another one.
const QR_KEY: [u8; 16] = [0x11; 16];
const IPAD: &str = "Test iPad";
const IPAD_ID: u64 = 7;
const SIDE: &str = "Where your iPad sits. Use the arrow keys.";
const START_QUESTION: &str = "Open EternalMonitor when Windows starts?";

struct Fixture<'a>(&'a SharedControl);
impl ConfigSource for Fixture<'_> {
    fn host_name(&self) -> String {
        "DESK-PC".into()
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

struct Pc {
    dir: PathBuf,
}

impl Pc {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("eternal-gui-home-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
        // This test never touches the user's real settings.
        std::env::set_var("APPDATA", &dir);
        std::env::set_var("HOME", &dir);
        for moved in ["CODEX_HOME", "COPILOT_HOME", "GEMINI_CLI_HOME"] {
            std::env::remove_var(moved);
        }
        std::env::set_var("COMPUTERNAME", "DESK-PC");
        let pc = Self { dir };
        pc.afresh();
        pc
    }

    /// A new launch of the app on a PC with one 1920 by 1080 screen, Second
    /// screen chosen and no iPad known.
    fn afresh(&self) {
        self.save(second_screen());
        let mut stats = PipelineStats::new();
        stats.listen_addr = "192.0.2.10:9876".into();
        stats.pipeline_running = true;
        stats.capture_resolution = (1920, 1080);
        stats.usb_service_reachable = true;
        *PIPELINE_STATS.lock() = stats;
        eternal_host::firewall::set_test_report(None);
        std::env::remove_var("ETERNAL_SIMULATE_PROBLEM");
    }

    fn save(&self, settings: SettingsFile) {
        settings.save().unwrap();
    }

    fn saved(&self) -> SettingsFile {
        SettingsFile::load()
    }
}

fn second_screen() -> SettingsFile {
    SettingsFile {
        check_for_updates: false,
        capture_display: Some(CAPTURE_VIRTUAL_SENTINEL.into()),
        new_ipads_normal_text: true,
        ..Default::default()
    }
}

fn mirror() -> SettingsFile {
    SettingsFile {
        capture_display: None,
        ..second_screen()
    }
}

/// A PC as it is when the app starts: its settings are read already.
fn shared() -> SharedControl {
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    // The same QR code in every picture.
    shared.pairing.lock().set_test_qr_key(QR_KEY);
    let saved = SettingsFile::load();
    let too = saved.computer_plays_too(false);
    shared.computer_plays_too.store(too, Ordering::SeqCst);
    *shared.capture_target.lock() = CaptureTarget::from_setting(saved.capture_display.as_deref());
    shared.vdd_resolutions.lock().normal_text = saved.new_ipads_normal_text;
    shared.computer.restore(saved.computer_name.as_deref());
    shared.desk.seen(0, vec![pc_screen(0, 1920, 1080)], None);
    shared
}

fn pc_screen(left: i32, width: i32, height: i32) -> Screen {
    Screen {
        id: (1, left as u32),
        ipad: false,
        left,
        top: 0,
        width,
        height,
    }
}

fn window(
    shared: &SharedControl,
    size: Vec2,
    scale: f32,
) -> (Harness<'static, AnalyzerApp>, Receiver<SupervisorCommand>) {
    window_at(shared, size, scale, 1.0 / 4.0)
}

/// As [`window`], each step `dt` seconds after the one before.
fn window_at(
    shared: &SharedControl,
    size: Vec2,
    scale: f32,
    dt: f32,
) -> (Harness<'static, AnalyzerApp>, Receiver<SupervisorCommand>) {
    let (supervisor_tx, commands) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(scale)
        .with_step_dt(dt)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    harness.run_steps(4);
    (harness, commands)
}

fn cable() -> PeerId {
    PeerId::usb(7)
}

fn wifi() -> PeerId {
    PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)))
}

fn hello(nonce: u32, token: [u8; 16]) -> ControlMessage {
    hello_with(
        nonce,
        token,
        FEATURE_CHECKS_UPDATES | FEATURE_TABLET | FEATURE_SCREEN_CONTROLS,
    )
}

fn hello_with(nonce: u32, token: [u8; 16], features: u16) -> ControlMessage {
    ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: nonce,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: 3 | features,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: IPAD.into(),
        device_id: IPAD_ID,
        preferred_fps: 60,
        auth_token: token,
        pairing_code: 0,
    })
}

/// The iPad tries to connect without the code, and is turned away.
fn ask(shared: &SharedControl) {
    let mut session = shared.session.lock();
    let hello = hello(11, [0; 16]);
    let actions = session.handle_control(wifi(), 0, hello, &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, None);
}

/// The iPad connects, without a picture yet.
fn connect(shared: &SharedControl, peer: PeerId, ago: Duration) {
    connect_with(shared, peer, ago, hello(12, TOKEN));
}

fn connect_with(shared: &SharedControl, peer: PeerId, ago: Duration, hello: ControlMessage) {
    let mut session = shared.session.lock();
    let now = Instant::now() - ago;
    let actions = session.handle_control(peer, 0, hello, &Fixture(shared), now);
    assert_eq!(actions.new_target, Some(peer));
}

/// The iPad says it shows pictures.
fn picture(shared: &SharedControl, peer: PeerId) {
    let mut session = shared.session.lock();
    let id = session.session_id().unwrap();
    session.handle_control(
        peer,
        id,
        ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: 1,
            frames_complete: 40,
            frags_received: 900,
            rtt_ms_x10: 32,
            ..Default::default()
        }),
        &Fixture(shared),
        Instant::now(),
    );
}

/// An iPad with its second screen up, right of the PC.
fn live(shared: &SharedControl, peer: PeerId) {
    connect(shared, peer, Duration::ZERO);
    picture(shared, peer);
    if *shared.capture_target.lock() == CaptureTarget::VirtualExtended {
        eternal_host::capture::second_screen::set_test_second_screen(shared);
    }
}

fn snapshot(harness: &mut Harness<'_, AnalyzerApp>, name: &str) {
    harness.run_steps(4);
    disconnect_is_in_sight(harness, name);
    harness.snapshot(name);
}

/// Whatever else the page has to say.
fn disconnect_is_in_sight(window: &Harness<'_, AnalyzerApp>, name: &str) {
    let height = window.ctx.content_rect().bottom();
    for button in window.query_all_by_role_and_label(Role::Button, "Disconnect") {
        let rect = button.rect();
        assert!(rect.bottom() < height, "{name}: Disconnect at {rect:?}");
    }
}

fn shows(harness: &Harness<'_, AnalyzerApp>, text: &str) -> bool {
    harness.query_by_label(text).is_some()
}

fn press(harness: &mut Harness<'_, AnalyzerApp>, button: &str) {
    harness.get_by_role_and_label(Role::Button, button).click();
    harness.run_steps(4);
}

/// Drive the optional Windows invitation through the same Home and
/// accessibility tree as the rest of this suite. It shares process-wide
/// settings with the snapshot test, so run it on its own.
#[cfg(feature = "hardware-dashboard")]
#[test]
#[ignore = "run separately with the hardware-dashboard feature"]
fn the_dashboard_is_offered_after_setup_only_once() {
    let pc = Pc::new();
    let prefs = eternal_host::settings::app_data_dir()
        .unwrap()
        .join("hardware-dashboard.json");
    let enabled = || {
        let json = std::fs::read(&prefs).unwrap();
        serde_json::from_slice::<serde_json::Value>(&json).unwrap()["enabled"]
            .as_bool()
            .unwrap()
    };
    let save_view = |home: &mut Harness<'_, AnalyzerApp>, name: &str| {
        if let Some(folder) = std::env::var_os("EM_UI_REVIEW_DIR") {
            save(
                home,
                &Path::new(&folder).join(format!("dashboard-{name}.png")),
            );
        }
    };
    const OPEN: &str = "Open dashboard";
    const SWITCH: &str = "Hardware dashboard";

    pc.save(SettingsFile {
        ask_start_on_boot: true,
        ..second_screen()
    });
    let control = shared();
    let (mut home, _commands) = window(&control, SMALLEST, 1.0);
    assert!(!shows(&home, OPEN));
    home.get_by_role_and_label(Role::CheckBox, SWITCH);
    live(&control, wifi());
    home.run_steps(10);
    save_view(&mut home, "startup");
    home.get_by_role_and_label(Role::Button, "Disconnect");
    disconnect_is_in_sight(&home, "Windows startup question");
    assert!(shows(&home, START_QUESTION));
    assert!(!shows(&home, OPEN));
    assert!(!prefs.exists());

    press(&mut home, "Not now");
    assert!(!shows(&home, OPEN), "protect against a second click");
    home.run_steps(10);
    save_view(&mut home, "invitation");
    home.get_by_role_and_label(Role::Button, OPEN);
    home.get_by_role_and_label(Role::Button, "Disconnect");
    disconnect_is_in_sight(&home, "dashboard invitation");
    assert!(!enabled());
    let before = home
        .get_by_role_and_label(Role::Button, "Disconnect")
        .rect();
    press(&mut home, "No thanks");
    assert!(
        home.get_by_role_and_label(Role::Button, "Disconnect")
            .rect()
            .top()
            >= before.top() - 1.0
    );
    home.run_steps(10);
    disconnect_is_in_sight(&home, "dashboard declined");
    save_view(&mut home, "declined");
    assert!(!shows(&home, OPEN));
    assert!(!enabled());
    drop(home);

    let control = shared();
    live(&control, cable());
    let (mut home, _commands) = window(&control, OPENS, 1.5);
    assert!(!shows(&home, OPEN));
    save_view(&mut home, "dismissed");
    home.get_by_role_and_label(Role::CheckBox, SWITCH).click();
    home.run_steps(4);
    assert!(enabled());
    home.get_by_role_and_label(Role::CheckBox, SWITCH).click();
    home.run_steps(4);
    assert!(!enabled());
    assert!(!shows(&home, OPEN));
    drop(home);

    // Translation length and the extra row for sound can change the fit.
    // The invitation should stay usable with the least space and no motion.
    std::env::set_var("ETERNAL_REDUCED_MOTION", "1");
    let mut clipped = Vec::new();
    for lang in eternal_host::i18n::Lang::ALL {
        std::fs::remove_file(&prefs).unwrap();
        pc.save(SettingsFile {
            language: Some(lang.code().into()),
            ..second_screen()
        });
        let control = shared();
        live(&control, wifi());
        let (mut home, _commands) = window(&control, SMALLEST, 1.0);
        home.run_steps(8);
        save_view(&mut home, &format!("offer-{}", lang.code()));
        let viewport = home.ctx.content_rect();
        for key in [OPEN, "No thanks", "Disconnect"] {
            let text = eternal_host::i18n::tr(key);
            let label = eternal_host::i18n::logical(text).unwrap_or(text);
            let rect = home.get_by_role_and_label(Role::Button, label).rect();
            if !viewport.contains_rect(rect) {
                clipped.push((lang, key, rect));
            }
        }
    }
    std::env::remove_var("ETERNAL_REDUCED_MOTION");
    assert!(clipped.is_empty(), "buttons outside Home: {clipped:?}");
    std::fs::remove_dir_all(&pc.dir).unwrap();
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn home_from_the_code_to_the_picture_and_back() {
    let pc = Pc::new();
    let mut results = SnapshotResults::new();
    a_new_ipad_goes_from_the_code_to_the_second_screen(&pc, &mut results);
    a_disconnected_ipad_waits_for_its_button(&pc, &mut results);
    the_ipad_that_takes_over_is_remembered(&pc, &mut results);
    silence_is_named_on_its_button(&pc, &mut results);
    the_sound_moves_to_the_ipad_or_plays_on_both(&pc, &mut results);
    the_choice_of_where_it_plays_fits_every_language(&pc);
    the_network_comes_back(&pc, &mut results);
    the_ipad_moves_where_the_user_puts_it(&pc, &mut results);
    fine_placement_uses_the_gap_below_a_shorter_monitor(&pc, &mut results);
    each_mode_says_what_it_does(&pc, &mut results);
    mirror_uses_the_monitor_chosen_on_the_desk(&pc);
    a_click_on_a_monitor_draws_on_it(&pc, &mut results);
    an_ipad_that_cannot_be_a_tablet_ends_that_mode(&pc);
    mirror_is_there_while_the_window_waits_as_a_tablet(&pc);
    the_button_turns_the_screen_and_says_how_it_stands(&pc, &mut results);
    the_ipad_changes_what_this_page_shows(&pc, &mut results);
    quick_taps_on_the_ipad_restart_the_stream_once(&pc);
    what_the_pc_cannot_do_stays_as_it_was(&pc);
    the_ipad_hears_what_came_of_a_turn(&pc);
    an_agent_changes_what_this_page_shows(&pc, &mut results);
    an_agent_hears_what_is_not_possible(&pc);
    what_a_person_chose_after_an_agent_stays(&pc);
    an_undo_is_offered_only_where_it_does_something(&pc);
    what_is_set_but_does_not_show_is_listed_as_that(&pc);
    nothing_begins_for_an_agent_that_may_not_or_has_gone(&pc);
    the_first_change_of_the_fit_can_be_undone(&pc);
    two_undos_at_once_take_back_two_changes(&pc);
    a_turn_that_waits_for_the_next_start_can_be_undone(&pc);
    an_agent_hears_of_the_last_seconds_on_every_page(&pc);
    an_off_that_cannot_be_saved_is_said_on_the_page(&pc);
    what_is_in_the_way_has_one_button(&pc, &mut results);
    the_window_of_a_cable_that_did_not_connect(&pc, &mut results);
    a_device_becomes_a_deck_and_a_screen_again(&pc, &mut results);
    a_deck_brings_the_question_about_the_next_start_too(&pc);
    a_second_screen_that_failed_mirrors_and_says_so(&pc, &mut results);
    the_open_window_asks_for_the_cable(&pc);
    a_cable_goes_unused(&pc, &mut results);
    a_known_ipad_is_waited_for_by_name(&pc, &mut results);
    an_iphone_is_never_called_an_ipad(&pc);
    the_window_waits_for_an_iphone_or_an_ipad(&pc, &mut results);
    a_code_nobody_here_asked_for_is_replaced(&pc);
    a_device_that_asks_is_seen_on_every_page(&pc, &mut results);
    an_older_app_is_let_in_with_a_click(&pc, &mut results);
    another_ipad_gets_the_code_after_disconnect(&pc, &mut results);
    several_new_pairings_are_one_notice(&pc, &mut results);
    the_pc_gets_the_name_its_user_gives_it(&pc, &mut results);
    a_name_in_another_script_is_drawn(&pc, &mut results);
    the_short_tour_is_done_in_the_window(&pc, &mut results);
    the_tour_waits_for_the_ipads_own(&pc, &mut results);
    with_less_motion_the_tour_is_in_place_at_once(&pc);
    what_comes_in_between_ends_the_tour(&pc);
    escape_lets_go_before_it_skips_the_tour(&pc);
    help_brings_the_tour_after_the_ipads(&pc);
    the_tour_waits_for_a_device_with_a_screen(&pc);
    the_ipads_tour_ends_with_its_connection(&pc);
    the_window_stays_when_its_place_is_gone(&pc);
    an_answered_card_leaves_nothing_under_the_pointer(&pc);
    a_program_wants_the_camera(&pc, &mut results);
    the_first_start_ends_with_the_first_picture(&pc, &mut results);
    the_first_start_goes_on_by_itself(&pc);
    the_first_start_can_be_skipped_and_shown_again(&pc);
    the_switch_stops_and_starts_streaming(&pc, &mut results);
    a_camera_reads_the_code_for_the_app(&pc);
    std::fs::remove_dir_all(&pc.dir).unwrap();
    results.unwrap();
}

fn a_new_ipad_goes_from_the_code_to_the_second_screen(pc: &Pc, results: &mut SnapshotResults) {
    pc.save(SettingsFile {
        ask_start_on_boot: true,
        ..second_screen()
    });
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    // Nothing to answer first: the code and both ways in are there.
    home.get_by_role_and_label(Role::Image, "QR code");
    for way in ["Scan the code", "Tap this PC", "Plug in a cable"] {
        assert!(shows(&home, way), "{way}");
    }
    snapshot(&mut home, "home-first");

    // It asks from a distance, without the code.
    ask(&shared);
    home.run_steps(4);
    let code = format!("{:06}", shared.pairing.lock().code());
    let code = format!("{} {}", &code[..3], &code[3..]);
    let digits = home.get_by_label(&code).rect();
    home.mask(digits);
    home.snapshot("home-pairing");

    connect(&shared, wifi(), Duration::ZERO);
    home.run_steps(4);
    assert!(!shows(&home, &code), "the code is of no more use");
    assert!(shows(&home, "Adding your second screen"));
    assert!(!shows(&home, "Cancel"));

    // The main screen's picture isn't the second screen: nothing to drag
    // before Windows has it.
    picture(&shared, wifi());
    home.run_steps(4);
    assert!(shows(&home, "Adding your second screen"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());

    // The picture first, then the one question, and only once.
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    home.run_steps(2);
    assert!(shows(&home, "Test iPad is your second screen"));
    assert!(!shows(&home, START_QUESTION), "not over the first picture");
    home.run_steps(6);
    assert!(shows(&home, START_QUESTION));
    assert!(pc.saved().ask_start_on_boot);
    // The way out stays while it is open.
    home.get_by_role_and_label(Role::Button, "Disconnect");
    snapshot(&mut home, "home-question");
    // Windows refuses (always, outside Windows): it says so right there.
    press(&mut home, "Yes");
    home.get_by_label_contains("Windows didn't allow it.");
    assert!(shows(&home, START_QUESTION));
    assert!(pc.saved().ask_start_on_boot);
    press(&mut home, "Not now");
    assert!(!shows(&home, START_QUESTION));
    assert!(!pc.saved().ask_start_on_boot);
    assert_eq!(
        pc.saved().last_ipad,
        Some(KnownIpad {
            id: 7,
            name: IPAD.into(),
            iphone: Some(false),
            ..Default::default()
        })
    );
    // The row below glides up first.
    seconds(&mut home, 2);
    snapshot(&mut home, "home-second");

    press(&mut home, "Disconnect");
    assert!(!shared.client_connected());
    results.extend_harness(&mut home);

    // One that takes its time says so and can be called off.
    let shared = self::shared();
    connect(&shared, wifi(), Duration::from_secs(8));
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Adding your second screen"));
    press(&mut home, "Cancel");
    assert!(!shared.client_connected());
    results.extend_harness(&mut home);

    // So does a change of mode later on, from when the user clicked.
    let shared = self::shared();
    connect(&shared, wifi(), Duration::from_secs(600));
    picture(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    home.run_steps(4);
    assert!(shows(&home, "Test iPad is your second screen"));
    home.get_by_label("Mirror").click();
    home.run_steps(4);
    assert!(shows(&home, "Test iPad shows this screen"));
    *shared.vdd_status.lock() = VddStatus::Inactive;
    home.get_by_label("Second screen").click();
    home.run_steps(4);
    assert!(shows(&home, "Adding your second screen"));
    assert!(!shows(&home, "Cancel"));
    home.run_steps(24);
    assert!(shows(&home, "Cancel"));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// The iPad is on a cable, and the user disconnects it here. The PC calls it
/// again only once they say so.
fn a_disconnected_ipad_waits_for_its_button(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    shared.cables.plug_in_for_test(7);
    // Another device is on a cable of its own.
    shared.cables.plug_in_for_test(8);
    live(&shared, cable());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    press(&mut home, "Disconnect");
    assert!(!shared.client_connected());
    assert!(shared.cables.left_alone(Some(IPAD_ID)));
    assert!(shows(&home, "Test iPad is disconnected"));
    snapshot(&mut home, "home-disconnected");

    // Another iPad can connect meanwhile.
    press(&mut home, "Connect another device");
    home.get_by_role_and_label(Role::Image, "QR code");
    press(&mut home, "Back to Test iPad");
    press(&mut home, "Connect again");
    assert!(!shared.cables.left_alone(None), "the other one never was");
    assert!(shows(&home, "Ready when you are"));

    // On Wi-Fi now, and the cable it has used is in.
    live(&shared, wifi());
    home.run_steps(6);
    press(&mut home, "Disconnect");
    assert!(shows(&home, "Test iPad is disconnected"));

    // No network, and the button still works: nothing is in its way.
    let address = std::mem::replace(
        &mut PIPELINE_STATS.lock().listen_addr,
        "unknown:9876".into(),
    );
    home.run_steps(4);
    assert!(!shows(&home, "This PC isn't on a network"));
    PIPELINE_STATS.lock().listen_addr = address;

    // Forgotten, it still has its cable, and there is a way back to it.
    press(&mut home, "Settings");
    home.get_by_role_and_label(Role::Button, "Forget")
        .scroll_to_me();
    home.run_steps(4);
    press(&mut home, "Forget");
    press(&mut home, "Back");
    press(&mut home, "Connect another device");
    home.get_by_role_and_label(Role::Image, "QR code");
    press(&mut home, "Back");
    press(&mut home, "Connect again");
    assert!(!shared.cables.left_alone(None));
    results.extend_harness(&mut home);
    pc.afresh();

    // A phone charges, and the iPad was on Wi-Fi: the PC can't call it.
    let shared = self::shared();
    shared.cables.plug_in_for_test(8);
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    press(&mut home, "Disconnect");
    assert!(!shared.cables.left_alone(None));
    assert!(shows(&home, "Ready when you are"));
    assert!(!shows(&home, "Connect again"));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// The iPad that connects last is the one to wait for, also when it takes
/// over while the window shows the first one.
fn the_ipad_that_takes_over_is_remembered(pc: &Pc, results: &mut SnapshotResults) {
    pc.save(known_ipad(second_screen()));
    let shared = shared();
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    shared.disconnect_ipad();
    let ControlMessage::Hello2(first) = hello(13, TOKEN) else {
        unreachable!()
    };
    let second = ControlMessage::Hello2(Hello2 {
        device_name: "Second iPad".into(),
        device_id: 8,
        ..first
    });
    let actions =
        shared
            .session
            .lock()
            .handle_control(wifi(), 0, second, &Fixture(&shared), Instant::now());
    assert!(actions.new_target.is_some());
    picture(&shared, wifi());
    home.run_steps(4);
    assert!(shows(&home, "Second iPad is your second screen"));
    assert_eq!(pc.saved().last_ipad.map(|ipad| ipad.id), Some(8));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// Sound that doesn't work says so where it is switched.
fn silence_is_named_on_its_button(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    home.get_by_role_and_label(Role::Button, "Sound on iPad");
    PIPELINE_STATS.lock().audio.error = Some("no device".into());
    home.run_steps(4);
    snapshot(&mut home, "home-no-sound");
    home.get_by_label_contains("The sound stopped working.");
    press(&mut home, "Try again");
    assert!(shared.audio_again.load(Ordering::SeqCst));
    // Off, there is nothing to miss.
    press(&mut home, "No sound on iPad");
    home.get_by_role_and_label(Role::Button, "Sound on PC");
    assert!(home
        .query_by_label_contains("The sound stopped working.")
        .is_none());
    results.extend_harness(&mut home);
    pc.afresh();
}

/// The choice between the iPad alone and both, for an app that says that it
/// plays the sound. For an older one the PC plays, whatever is chosen.
fn the_sound_moves_to_the_ipad_or_plays_on_both(pc: &Pc, results: &mut SnapshotResults) {
    let too = |home: &Harness<'_, AnalyzerApp>| {
        let switch = home.query_by_role_and_label(Role::CheckBox, "Play on the PC too")?;
        let on = switch.accesskit_node().toggled();
        Some(on == Some(egui::accesskit::Toggled::True))
    };
    for (new_install, picture) in [(false, "home-sound-on-both"), (true, "home-sound-moves")] {
        let plays_too = !new_install;
        pc.afresh();
        let mut settings = second_screen();
        settings.pc_plays_too = plays_too;
        pc.save(settings);
        let shared = shared();
        live(&shared, wifi());
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        // An older app says nothing.
        assert_eq!((too(&home), shared.sound_can_move(false)), (None, false));

        let mut ipad = Tapper::new(&shared, IPAD_ID);
        ipad.tap(SCREEN_SOUND, SOUND_HERE);
        home.run_steps(4);
        assert_eq!(too(&home), Some(plays_too));
        assert_eq!(pc.saved().pc_plays_too, plays_too, "nobody chose yet");
        let says = |both| if both { SOUND_ON_BOTH } else { SOUND_ONLY_HERE };
        assert_eq!(ipad.hears().sound, says(plays_too));
        assert_ne!(ipad.hears().can & 1 << SCREEN_SOUND, 0);
        snapshot(&mut home, picture);

        // Chosen on the iPad, then here.
        ipad.tap(SCREEN_SOUND, says(!plays_too));
        home.run_steps(4);
        assert_eq!(too(&home), Some(!plays_too));
        assert_eq!(pc.saved().pc_plays_too, !plays_too);
        home.get_by_role_and_label(Role::CheckBox, "Play on the PC too")
            .click();
        home.run_steps(4);
        assert_eq!(pc.saved().pc_plays_too, plays_too);
        assert_eq!(ipad.hears().sound, says(plays_too));

        // The iPad stops playing it, so the PC does, and there is no choice.
        ipad.tap(SCREEN_SOUND, SOUND_NOT_HERE);
        home.run_steps(4);
        assert_eq!((too(&home), shared.sound_can_move(false)), (None, false));
        ipad.tap(SCREEN_SOUND, SOUND_HERE);
        press(&mut home, "Sound on iPad");
        assert_eq!(too(&home), None, "no sound goes to the iPad");
        assert_eq!(ipad.hears().can & 1 << SCREEN_SOUND, 0);
        results.extend_harness(&mut home);
    }
    pc.afresh();
}

/// In the smallest window, beside every button that row can have.
fn the_choice_of_where_it_plays_fits_every_language(pc: &Pc) {
    let folder = std::env::var("EM_UI_REVIEW_DIR").ok();
    for lang in eternal_host::i18n::Lang::ALL {
        pc.save(SettingsFile {
            language: Some(lang.code().into()),
            ..second_screen()
        });
        let shared = shared();
        let features =
            FEATURE_CHECKS_UPDATES | FEATURE_TABLET | FEATURE_SCREEN_CONTROLS | FEATURE_DECK;
        connect_with(
            &shared,
            wifi(),
            Duration::ZERO,
            hello_with(12, TOKEN, features),
        );
        picture(&shared, wifi());
        eternal_host::capture::second_screen::set_test_second_screen(&shared);
        let (mut home, _commands) = window(&shared, SMALLEST, 1.0);
        Tapper::new(&shared, IPAD_ID).tap(SCREEN_SOUND, SOUND_HERE);
        home.run_steps(6);
        if let Some(folder) = &folder {
            let file = Path::new(folder).join(format!("sound-{}.png", lang.code()));
            home.render().unwrap().save(file).unwrap();
        }
        let tr = |text| {
            let shown = eternal_host::i18n::tr(text);
            eternal_host::i18n::logical(shown).unwrap_or(shown)
        };
        let switch = home
            .get_by_role_and_label(Role::CheckBox, tr("Play on the PC too"))
            .rect();
        let leave = home
            .get_by_role_and_label(Role::Button, tr("Disconnect"))
            .rect();
        // In one piece, wherever it is.
        let size = home.get_by_label(tr("Text size")).rect();
        let normal = home
            .get_by_role_and_label(Role::RadioButton, tr("Normal"))
            .rect();
        assert!(
            (size.center().y - normal.center().y).abs() < 2.0,
            "{lang:?}"
        );
        let screen = home.ctx.content_rect();
        for rect in [switch, size, normal, leave] {
            assert!(screen.contains_rect(rect), "{lang:?}: {rect:?}");
        }
        assert!(!switch.intersects(leave), "{lang:?}");
    }
    pc.afresh();
}

/// The app often starts before Wi-Fi is up, and a laptop changes networks.
fn the_network_comes_back(pc: &Pc, results: &mut SnapshotResults) {
    use eternal_host::network::{set_test_adapters, Adapter, Kind};
    pc.afresh();
    let network = |ip: &str| {
        Some(vec![Adapter {
            name: "Wi-Fi".into(),
            kind: Kind::Wifi,
            up: true,
            gateway: true,
            ipv4: vec![ip.parse().unwrap()],
        }])
    };
    set_test_adapters(Some(Vec::new()));
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    // Four seconds of the window's time, and a moment for the reading.
    let settle = |home: &mut Harness<'_, AnalyzerApp>| {
        for _ in 0..16 {
            home.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let code = |home: &Harness<'_, AnalyzerApp>| {
        home.query_by_role_and_label(Role::Image, "QR code")
            .is_some()
    };
    settle(&mut home);
    assert!(shows(&home, "This PC isn't on a network"));
    assert!(!code(&home));
    for ip in ["192.0.2.10", "192.0.2.20"] {
        set_test_adapters(network(ip));
        settle(&mut home);
        assert_eq!(PIPELINE_STATS.lock().listen_addr, format!("{ip}:9876"));
        assert!(!shows(&home, "This PC isn't on a network"));
        assert!(code(&home));
    }
    set_test_adapters(None);
    results.extend_harness(&mut home);
    pc.afresh();
}

fn fine_placement_uses_the_gap_below_a_shorter_monitor(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let screens = vec![
        pc_screen(0, 1080, 1920),
        pc_screen(1080, 1920, 1080),
        Screen {
            id: (1, 3),
            ipad: true,
            top: 1920,
            ..pc_screen(0, 960, 720)
        },
    ];
    shared.desk.seen(0, screens.clone(), Some(IPAD_ID));
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, SMALLEST, 1.0);
    let open = |home: &mut Harness<'_, AnalyzerApp>| {
        home.get_by_role_and_label(Role::CheckBox, "Fine placement")
            .click();
        home.run_steps(4);
    };
    let position = |home: &Harness<'_, AnalyzerApp>| {
        home.get_by_role_and_label(Role::Slider, SIDE)
            .value()
            .unwrap()
    };
    home.run_steps(4);
    home.snapshot("home-placement-switch");
    open(&mut home);
    assert_eq!(position(&home), "Monitor 1 · Below · 0 px");
    home.get_by_role_and_label(Role::Button, "Monitor 2")
        .click();
    home.run_steps(3);
    assert_eq!(position(&home), "Monitor 2 · Below · 480 px");
    home.get_by_role_and_label(Role::Slider, SIDE).focus();
    home.run_steps(2);
    home.key_press(Key::ArrowRight);
    home.run_steps(3);
    assert_eq!(position(&home), "Monitor 2 · Below · 481 px");
    home.hover_at(egui::pos2(600.0, 137.0));
    home.run_steps(2);
    home.snapshot("home-fine-placement");
    let apply = home.get_by_role_and_label(Role::Button, "Apply");
    assert!(apply.rect().bottom() < SMALLEST.y);
    home.key_press_modifiers(egui::Modifiers::SHIFT, Key::ArrowLeft);
    home.run_steps(2);
    assert_eq!(position(&home), "Monitor 2 · Below · 471 px");
    home.get_by_role_and_label(Role::Button, "Cancel").click();
    home.run_steps(4);
    assert_eq!(shared.desk.screens(), screens);
    open(&mut home);
    assert_eq!(position(&home), "Monitor 1 · Below · 0 px");
    let from = home
        .get_by_role_and_label(Role::Slider, SIDE)
        .rect()
        .center();
    let monitor = home.get_by_role_and_label(Role::Button, "Monitor 2").rect();
    let to = monitor.center_bottom() + vec2(0.0, monitor.height() / 3.0);
    home.drag_at(from);
    home.run_steps(2);
    home.hover_at(to);
    home.run_steps(3);
    home.key_press(Key::Escape);
    home.run_steps(1);
    home.drop_at(to);
    home.run_steps(3);
    assert_eq!(position(&home), "Monitor 1 · Below · 0 px");
    home.drag_at(from);
    home.run_steps(2);
    home.hover_at(to);
    home.run_steps(3);
    home.drop_at(to);
    home.run_steps(3);
    assert_eq!(position(&home), "Monitor 2 · Below · 480 px");
    assert_eq!(shared.desk.screens(), screens);
    home.get_by_role_and_label(Role::Button, "Apply").click();
    home.run_steps(4);
    assert_eq!(position(&home), "Below your PC");
    shared.desk.seen(0, Vec::new(), None);
    assert_eq!(shared.desk.screens(), screens, "a real request is pending");
    results.extend_harness(&mut home);
}

fn the_ipad_moves_where_the_user_puts_it(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let ipad = home.get_by_role_and_label(Role::Slider, SIDE);
    assert_eq!(ipad.value().as_deref(), Some("Right of your PC"));
    let from = ipad.rect().center();

    // Held over the left side, then let go there.
    let left = egui::pos2(OPENS.x - from.x, from.y);
    home.drag_at(from);
    home.run_steps(1);
    home.hover_at(from - vec2(40.0, 0.0));
    home.run_steps(1);
    home.hover_at(left);
    home.run_steps(4);
    assert_eq!(shared.desk.side(7), Side::Right, "still in the hand");
    home.snapshot("home-drag");
    // Escape puts it back.
    home.key_press(Key::Escape);
    home.run_steps(1);
    home.drop_at(left);
    home.run_steps(4);
    assert_eq!(shared.desk.side(7), Side::Right, "given up");

    home.drag_at(from);
    home.run_steps(1);
    home.hover_at(from - vec2(40.0, 0.0));
    home.run_steps(1);
    home.hover_at(left);
    home.run_steps(1);
    home.drop_at(left);
    home.run_steps(4);
    assert_eq!(shared.desk.side(7), Side::Left);
    let ipad = home.get_by_role_and_label(Role::Slider, SIDE);
    assert_eq!(ipad.value().as_deref(), Some("Left of your PC"));
    assert!(ipad.rect().center().x < OPENS.x / 2.0);
    // Away from the pointer.
    home.hover_at(egui::pos2(4.0, OPENS.y - 4.0));
    snapshot(&mut home, "home-second-left");

    // The arrow keys, one press a side.
    for (key, side) in [
        (Key::ArrowUp, Side::Above),
        (Key::ArrowRight, Side::Right),
        (Key::ArrowDown, Side::Below),
        (Key::ArrowLeft, Side::Left),
    ] {
        home.get_by_role_and_label(Role::Slider, SIDE).focus();
        home.run_steps(1);
        home.key_press(key);
        home.run_steps(3);
        assert_eq!(shared.desk.side(7), side, "{key:?}");
    }
    results.extend_harness(&mut home);

    // Two screens on the desk, as Windows has them.
    let shared = self::shared();
    let mut ipad = pc_screen(4480, 1210, 834);
    ipad.ipad = true;
    shared.desk.seen(
        0,
        vec![pc_screen(0, 1920, 1080), pc_screen(1920, 2560, 1440), ipad],
        Some(7),
    );
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    snapshot(&mut home, "home-two-screens");
    results.extend_harness(&mut home);

    // Windows put the iPad between the two. It is drawn there, on no side,
    // and every side is a move, also the one it is nearest to.
    let shared = self::shared();
    let mut ipad = pc_screen(1920, 1210, 834);
    ipad.ipad = true;
    let split = vec![pc_screen(0, 1920, 1080), ipad, pc_screen(3130, 2560, 1440)];
    shared.desk.seen(0, split.clone(), Some(7));
    live(&shared, wifi());
    for (size, name) in [(SMALLEST, "home-between-small"), (OPENS, "home-between")] {
        let (mut home, _commands) = window(&shared, size, 1.0);
        snapshot(&mut home, name);
        results.extend_harness(&mut home);
    }
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let ipad = home.get_by_role_and_label(Role::Slider, SIDE);
    assert_eq!(ipad.value().as_deref(), Some("Between your monitors"));
    home.get_by_label_contains("It's between your monitors.");
    assert_eq!(Tapper::new(&shared, IPAD_ID).hears().side, SIDE_BETWEEN);
    assert_eq!(shared.desk.side(7), Side::Above);
    home.get_by_role_and_label(Role::Slider, SIDE).focus();
    home.run_steps(1);
    home.key_press(Key::ArrowUp);
    home.run_steps(3);
    // A read from before the move doesn't count any more.
    shared.desk.seen(0, Vec::new(), None);
    assert_eq!(shared.desk.screens(), split, "the move was asked for");
    let ipad = home.get_by_role_and_label(Role::Slider, SIDE);
    assert_eq!(ipad.value().as_deref(), Some("Above your PC"));
    home.get_by_label_contains("Then move windows across that edge.");
    results.extend_harness(&mut home);

    // One above the other, with a third beside them.
    let shared = self::shared();
    let below = |mut screen: Screen, top| {
        screen.top = top;
        screen
    };
    let mut ipad = pc_screen(1, 1210, 834);
    ipad.ipad = true;
    let stack = vec![
        pc_screen(0, 1920, 1080),
        below(ipad, 1080),
        below(pc_screen(2, 2560, 1440), 1914),
        below(pc_screen(-1440, 1440, 2560), 300),
    ];
    shared.desk.seen(0, stack, Some(7));
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    snapshot(&mut home, "home-between-stack");
    results.extend_harness(&mut home);
}

fn each_mode_says_what_it_does(pc: &Pc, results: &mut SnapshotResults) {
    pc.save(mirror());
    let shared = shared();
    live(&shared, cable());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Connected by cable"));
    // Why there are bars, in words, and no size to choose.
    home.get_by_label_contains("bars above and below");
    assert!(!shows(&home, "Text size"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());
    snapshot(&mut home, "home-mirror");

    home.get_by_label("Graphics tablet").click();
    home.run_steps(4);
    assert!(pc.saved().tablet_mode);
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    assert!(shows(&home, "Test iPad is your drawing tablet"));
    snapshot(&mut home, "home-tablet");

    home.get_by_label("Second screen").click();
    home.run_steps(4);
    assert_eq!(
        *shared.capture_target.lock(),
        CaptureTarget::VirtualExtended
    );
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    home.run_steps(4);
    // It starts at Normal. Bigger text is the same screen with less on it.
    let size = || eternal_host::capture::vdd_resolution_menu(&shared).unwrap();
    assert_eq!(size().current, size().text_sizes().unwrap()[1]);
    home.get_by_label("Bigger text").click();
    home.run_steps(4);
    assert!(size().saved.0 * 10 < size().sizes[0].0 * 6, "{:?}", size());
    while commands.try_recv().is_ok() {}
    home.get_by_label("Turn upright").click();
    home.run_steps(8);
    assert!(commands.try_recv().is_err(), "the stream goes on");
    let turned = size();
    assert!(turned.saved.0 < turned.saved.1, "{turned:?}");
    assert!(turned.saved.0 * 10 < turned.sizes[0].0 * 6, "{turned:?}");
    snapshot(&mut home, "home-upright-bigger-text");
    home.get_by_label("Turn sideways");
    results.extend_harness(&mut home);
    pc.afresh();
}

fn selected_monitor(home: &Harness<'_, AnalyzerApp>, name: &str) -> bool {
    let node = home.get_by_role_and_label(Role::RadioButton, name);
    node.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}
fn monitor_names(names: &[(i32, &str)]) -> Vec<MonitorName> {
    let named = |&(left, name): &(i32, &str)| MonitorName {
        id: (1, left as u32),
        device: format!(r"\\.\AT{left}"),
        name: name.into(),
        built_in: name.is_empty(),
    };
    names.iter().map(named).collect()
}

fn mirror_uses_the_monitor_chosen_on_the_desk(pc: &Pc) {
    pc.save(mirror());
    let shared = shared();
    let main = pc_screen(0, 1920, 1080);
    let other = pc_screen(1920, 2560, 1440);
    let names = [(0, ""), (1920, "U2720Q")];
    shared.desk.seen(0, vec![main, other], None);
    shared.desk.named(monitor_names(&names));
    live(&shared, cable());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    assert!(selected_monitor(&home, "Built-in screen"));
    let monitor = home.get_by_role_and_label(Role::RadioButton, "U2720Q");
    assert_eq!(
        monitor.accesskit_node().data().description(),
        Some("2560 × 1440")
    );
    monitor.focus();
    home.run_steps(1);
    home.key_press(Key::Space);
    home.run_steps(4);
    assert!(selected_monitor(&home, "U2720Q"));
    let target = r"\\.\AT1920";
    assert_eq!(
        *shared.capture_target.lock(),
        CaptureTarget::Output(target.into())
    );
    assert_eq!(pc.saved().capture_display.as_deref(), Some(target));
    assert_eq!(pc.saved().mirror_display.as_deref(), Some(target));
    assert_eq!(pc.saved().tablet_display, None);
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    assert!(!shows(&home, "Restart the stream to use your changes"));
    pictured(&mut home, "mirror-monitors");
    home.get_by_role_and_label(Role::RadioButton, "U2720Q")
        .click();
    home.run_steps(4);
    assert!(
        commands.try_recv().is_err(),
        "already mirroring this monitor"
    );

    shared.desk.seen(0, vec![main], None);
    shared.desk.named(monitor_names(&names[..1]));
    home.run_steps(4);
    assert!(!selected_monitor(&home, "Built-in screen"));
    assert_eq!(pc.saved().mirror_display.as_deref(), Some(target));
    assert!(commands.try_recv().is_err());
    pictured(&mut home, "mirror-missing");
    press(&mut home, "Use the main monitor");
    assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    assert_eq!(pc.saved().mirror_display, None);
    assert!(!shows(&home, "Built-in screen"));
    pc.afresh();
}

/// The iPad as a graphics tablet on a PC with several monitors: each is a
/// choice in the picture.
fn a_click_on_a_monitor_draws_on_it(pc: &Pc, results: &mut SnapshotResults) {
    let tablet = SettingsFile {
        tablet_mode: true,
        ..mirror()
    };
    pc.save(tablet.clone());
    let shared = shared();
    let wide = pc_screen(0, 3440, 1440);
    let full = pc_screen(3440, 1920, 1080);
    shared.desk.seen(0, vec![wide, full], None);
    let two = [(0, "Odyssey G8"), (3440, "DELL U2419H")];
    shared.desk.named(monitor_names(&two));
    live(&shared, cable());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    snapshot(&mut home, "home-tablet-two-monitors");
    assert!(selected_monitor(&home, "Odyssey G8") && !selected_monitor(&home, "DELL U2419H"));
    home.get_by_label("DELL U2419H").click();
    home.run_steps(4);
    assert!(selected_monitor(&home, "DELL U2419H") && !selected_monitor(&home, "Odyssey G8"));
    home.get_by_label_contains("You draw on DELL U2419H.");
    let there = CaptureTarget::Output(r"\\.\AT3440".into());
    assert_eq!(*shared.tablet_target.lock(), there);
    assert_eq!(pc.saved().tablet_display.as_deref(), Some(r"\\.\AT3440"));
    assert!(commands.try_recv().is_err(), "the iPad stays connected");

    // Unplugged, nothing is drawn anywhere until somebody chooses.
    shared.desk.seen(0, vec![wide], None);
    shared.desk.named(monitor_names(&two[..1]));
    snapshot(&mut home, "home-tablet-monitor-gone");
    home.get_by_label("The monitor you draw on isn't connected");
    assert!(!selected_monitor(&home, "Odyssey G8"));
    assert_eq!(*shared.tablet_target.lock(), there);
    // With the keyboard. The main monitor is saved as that.
    home.get_by_role_and_label(Role::RadioButton, "Odyssey G8")
        .focus();
    home.run_steps(1);
    home.key_press(Key::Space);
    home.run_steps(4);
    assert_eq!(*shared.tablet_target.lock(), CaptureTarget::PrimaryAuto);
    assert_eq!(pc.saved().tablet_display, None);
    // It is the only one now, so there is nothing to choose.
    assert!(home
        .query_by_role_and_label(Role::RadioButton, "Odyssey G8")
        .is_none());

    let ring = "Show a ring where the Pencil is";
    assert!(shared.mark_pen.load(Ordering::SeqCst), "on by itself");
    home.get_by_role_and_label(Role::CheckBox, ring).click();
    home.run_steps(4);
    assert!(!shared.mark_pen.load(Ordering::SeqCst) && !pc.saved().tablet_ring);
    home.get_by_role_and_label(Role::CheckBox, ring).click();
    home.run_steps(4);
    assert!(pc.saved().tablet_ring);

    let left = pc_screen(-1440, 1440, 2560);
    shared.desk.seen(0, vec![left, wide, full], None);
    shared.desk.named(monitor_names(&[
        (-1440, ""),
        (0, "Odyssey G8"),
        (3440, "DELL U2419H"),
    ]));
    home.run_steps(4);
    home.get_by_role_and_label(Role::RadioButton, "Built-in screen");
    snapshot(&mut home, "home-tablet-three-monitors");
    results.extend_harness(&mut home);
    pc.afresh();
}

/// A device that may only look can't connect in that mode, and nothing else on
/// the page would leave it.
fn mirror_is_there_while_the_window_waits_as_a_tablet(pc: &Pc) {
    struct Chosen<'a>(&'a SharedControl);
    impl ConfigSource for Chosen<'_> {
        fn host_name(&self) -> String {
            Fixture(self.0).host_name()
        }
        fn stream_config(&self) -> StreamConfig {
            Fixture(self.0).stream_config()
        }
        fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
            Some(&self.0.pairing)
        }
        fn tablet_mode(&self) -> bool {
            self.0.tablet_requested.load(Ordering::SeqCst)
        }
    }
    let comes = |shared: &SharedControl, nonce: u32| {
        let ControlMessage::Hello2(hello) = hello_with(nonce, TOKEN, FEATURE_TABLET) else {
            unreachable!()
        };
        let looks = ControlMessage::Hello2(Hello2 {
            feature_caps: hello.feature_caps & !FEATURE_WANTS_INPUT,
            ..hello
        });
        let mut session = shared.session.lock();
        let actions = session.handle_control(wifi(), 0, looks, &Chosen(shared), Instant::now());
        actions.new_target == Some(wifi())
    };
    let tablet = SettingsFile {
        tablet_mode: true,
        ..mirror()
    };
    let new = SettingsFile {
        welcome: Welcome::Connect,
        ..tablet.clone()
    };
    for (n, (settings, size)) in [
        (known_ipad(tablet.clone()), OPENS),
        (tablet.clone(), SMALLEST),
        (new, SMALLEST),
    ]
    .into_iter()
    .enumerate()
    {
        pc.save(settings);
        let shared = shared();
        shared.tablet_requested.store(true, Ordering::SeqCst);
        let (mut home, commands) = window(&shared, size, 1.0);
        home.run_steps(4);
        assert!(!comes(&shared, 40), "it can't draw");
        assert!(shows(&home, "Graphics tablet"));
        pictured(&mut home, &format!("home-waits-as-tablet-{n}"));
        press(&mut home, "Use Mirror");
        assert!(!shows(&home, "Graphics tablet") && !shows(&home, "Use Mirror"));
        assert!(!pc.saved().tablet_mode, "it stays that way");
        assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
        assert!(comes(&shared, 41));
        picture(&shared, wifi());
        home.run_steps(4);
        let now = ["Test iPad shows this screen", "You're connected"][usize::from(n == 2)];
        assert!(shows(&home, now));
    }

    // Not where nothing connects anyway, or in another mode.
    pc.save(tablet);
    let shared = shared();
    shared.tablet_requested.store(true, Ordering::SeqCst);
    PIPELINE_STATS.lock().pipeline_running = false;
    let (home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Start streaming") && !shows(&home, "Use Mirror"));
    drop(home);
    pc.save(mirror());
    PIPELINE_STATS.lock().pipeline_running = true;
    let (home, _commands) = window(&self::shared(), OPENS, 1.0);
    assert!(!shows(&home, "Use Mirror"));
    pc.afresh();
}

/// The transport leaves the tablet mode for it, whether or not the window is
/// there yet. The page says why, once, and the PC stays out of that mode.
fn an_ipad_that_cannot_be_a_tablet_ends_that_mode(pc: &Pc) {
    let as_tablet = SettingsFile {
        tablet_mode: true,
        ..mirror()
    };
    for before_the_window in [true, false] {
        pc.save(as_tablet.clone());
        let shared = shared();
        let left = TabletLeft {
            ipad: Some(IPAD_ID),
        };
        if before_the_window {
            shared.leave_tablet(left);
        }
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        if !before_the_window {
            home.run_steps(2);
            assert!(pc.saved().tablet_mode);
            shared.leave_tablet(left);
        }
        live(&shared, wifi());
        home.run_steps(4);
        assert!(!pc.saved().tablet_mode, "it stays that way");
        assert!(shows(&home, "Test iPad shows this screen"));
        home.get_by_label_contains("can't be a graphics tablet yet");

        // The same iPad later, with an app that can: nothing to say, and it
        // isn't made a tablet.
        let again = hello(13, TOKEN);
        let actions = shared.session.lock().handle_control(
            wifi(),
            0,
            again,
            &Fixture(&shared),
            Instant::now(),
        );
        assert_eq!(actions.new_target, Some(wifi()));
        picture(&shared, wifi());
        home.run_steps(4);
        assert!(shows(&home, "Test iPad shows this screen"));
        assert!(home
            .query_by_label_contains("can't be a graphics tablet yet")
            .is_none());
        assert!(!pc.saved().tablet_mode);
    }
    pc.afresh();
}

/// The button asks for the turn. What it says next is how the screen stands,
/// not what was asked: Windows can refuse.
fn the_button_turns_the_screen_and_says_how_it_stands(pc: &Pc, results: &mut SnapshotResults) {
    use eternal_host::capture::second_screen::settle_queued;
    pc.save(second_screen());
    let shared = shared();
    live(&shared, cable());
    let (width, height) = eternal_host::capture::vdd_resolution_menu(&shared)
        .unwrap()
        .current;
    shared.vdd_live.lock().size = Some((width, height));
    has_the_ipads_sizes(&shared);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(!settle_queued(&shared));
    press(&mut home, "Turn upright");
    assert!(settle_queued(&shared), "the second screen is asked to turn");
    assert_eq!(pc.saved().vdd_orientation, Orientation::Portrait);
    assert!(shows(&home, "Turn upright") && !shows(&home, "Turn sideways"));

    shared.vdd_live.lock().size = Some((height, width));
    home.run_steps(4);
    press(&mut home, "Turn sideways");
    assert_eq!(pc.saved().vdd_orientation, Orientation::Landscape);
    assert!(shows(&home, "Turn sideways"));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// The stream that was asked to restart has.
fn restarted() {
    CURRENT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
}

/// The second screen started with the iPad's own sizes, so it can be turned.
fn has_the_ipads_sizes(shared: &SharedControl) {
    let (device, modes) = eternal_host::capture::connected_vdd_modes(shared).unwrap();
    *shared.vdd_prepared.lock() = Some(eternal_host::capture::PreparedModes {
        device,
        modes: eternal_host::vdd_settings::both_ways(modes),
        settled: None,
    });
}

fn the_ipad_changes_what_this_page_shows(pc: &Pc, results: &mut SnapshotResults) {
    pc.save(mirror());
    let shared = shared();
    live(&shared, wifi());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    let now = ipad.hears();
    assert_eq!((now.mode, now.busy, now.fit), (MODE_MIRROR, 0, 0));
    let sound = 1 << SCREEN_SOUND;
    assert_eq!(now.can, 1 << SCREEN_MODE | 1 << SCREEN_FIT | sound);

    // Fill, there and here.
    ipad.tap(SCREEN_FIT, FIT_FILL);
    assert_eq!(ipad.hears().busy, 1 << SCREEN_FIT);
    home.run_steps(4);
    assert_eq!((ipad.hears().busy, ipad.hears().fit), (0, FIT_FILL));
    home.get_by_label_contains("left and right edges are trimmed");
    snapshot(&mut home, "home-mirror-fill");
    press(&mut home, "Show everything");
    assert_eq!(ipad.hears().fit, FIT_WHOLE_PICTURE);
    home.get_by_label_contains("bars above and below");
    assert!(commands.try_recv().is_err(), "the stream goes on");

    // Second screen: on its way until Windows has it.
    ipad.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
    home.run_steps(4);
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    assert_ne!(ipad.hears().busy & 1 << SCREEN_MODE, 0);
    restarted();
    home.run_steps(4);
    assert_ne!(ipad.hears().busy & 1 << SCREEN_MODE, 0, "no screen yet");
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    home.run_steps(4);
    let now = ipad.hears();
    assert_eq!((now.mode, now.busy), (MODE_SECOND_SCREEN, 0));
    assert!(shows(&home, "Test iPad is your second screen"));

    ipad.tap(SCREEN_TEXT, TEXT_BIGGER);
    home.run_steps(4);
    let menu = eternal_host::capture::vdd_resolution_menu(&shared).unwrap();
    assert_eq!(menu.saved, menu.text_sizes().unwrap()[2]);
    assert_eq!(ipad.hears().text, TEXT_BIGGER);

    // Turned once the screen is, not when it was asked to.
    let turning = |ipad: &Tapper| ipad.hears().busy & 1 << SCREEN_TURN != 0;
    shared.vdd_live.lock().size = Some(menu.saved);
    // One with Windows' own sizes stays as it is, and says so at once.
    ipad.tap(SCREEN_TURN, TURN_UPRIGHT);
    home.run_steps(4);
    assert_eq!((ipad.hears().turn, ipad.hears().busy), (TURN_SIDEWAYS, 0));
    has_the_ipads_sizes(&shared);
    ipad.tap(SCREEN_TURN, TURN_UPRIGHT);
    home.run_steps(4);
    assert!(turning(&ipad), "it stands as before");
    assert!(shows(&home, "Turn upright"));
    assert!(commands.try_recv().is_err(), "the stream goes on");
    *shared.vdd_status.lock() = VddStatus::Attaching;
    home.run_steps(4);
    assert!(turning(&ipad), "it is off");
    shared.vdd_live.lock().size = Some((menu.saved.1, menu.saved.0));
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    home.run_steps(4);
    assert_eq!((ipad.hears().turn, ipad.hears().busy), (TURN_UPRIGHT, 0));

    ipad.tap(SCREEN_SIDE, SIDE_ABOVE);
    home.run_steps(4);
    let now = ipad.hears();
    assert_eq!((now.side, now.busy), (SIDE_ABOVE, 1 << SCREEN_SIDE));
    assert_eq!(shared.desk.side(IPAD_ID), Side::Above);

    // The tablet, from the iPad, and back on this page.
    ipad.tap(SCREEN_MODE, MODE_TABLET);
    home.run_steps(4);
    assert!(shows(&home, "Test iPad is your drawing tablet"));
    assert_eq!(ipad.hears().mode, MODE_TABLET);
    restarted();
    home.get_by_label("Mirror").click();
    home.run_steps(4);
    assert_eq!(ipad.hears().mode, MODE_MIRROR);
    restarted();
    results.extend_harness(&mut home);
    assert_eq!(pc.saved().capture_display, None);
    pc.afresh();
}

/// What an AI agent asks, and the answer once there is one.
struct Asked(tokio::sync::oneshot::Receiver<Answer>);

impl Asked {
    fn new(shared: &SharedControl, tool: &str, arguments: serde_json::Value) -> Self {
        let request = Request {
            key: "key".into(),
            tool: Some(tool.into()),
            arguments,
        };
        Self(shared.agents.request(&request).unwrap().unwrap())
    }

    fn answer(&mut self) -> Option<Answer> {
        self.0.try_recv().ok()
    }

    /// What came of each change.
    fn outcomes(&mut self) -> Vec<String> {
        let answer = self.answer().expect("an answer").expect("results");
        let results = answer["results"].as_array().unwrap().iter();
        results
            .map(|result| result["outcome"].as_str().unwrap().to_owned())
            .collect()
    }

    fn refusal(&mut self) -> String {
        self.answer().expect("an answer").unwrap_err()
    }
}

/// The switch in Settings is on, and Claude is connected.
fn let_an_agent_in(pc: &Pc, shared: &SharedControl) {
    let _ = std::fs::remove_file(pc.dir.join(eternal_host::agents::RECORD));
    shared.agents.open(&pc.dir, "gui".into());
    shared.agents.connected(Agent::Claude, "key");
    shared.agents.attach(|| {});
    assert!(shared.agents.set_on(true));
}

fn an_agent_changes_what_this_page_shows(pc: &Pc, results: &mut SnapshotResults) {
    use serde_json::json;
    pc.save(mirror());
    let shared = shared();
    live(&shared, wifi());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    let_an_agent_in(pc, &shared);

    let mut asked = Asked::new(&shared, "get_status", json!({}));
    home.run_steps(1);
    let status = asked.answer().unwrap().unwrap();
    assert_eq!(status["stream"], "showing");
    assert_eq!(status["device"]["name_chosen_by_a_person"], IPAD);
    assert_eq!(status["screen"]["now"]["mode"], "mirror");
    let said = status.to_string();
    let code = format!("{:06}", shared.pairing.lock().code());
    for secret in [code.as_str(), "192.0.2", "DESK-PC", "2222", "1111"] {
        assert!(!said.contains(secret), "{secret} in {said}");
    }
    let mut asked = Asked::new(&shared, "get_stream_health", json!({}));
    home.run_steps(1);
    let health = asked.answer().unwrap().unwrap();
    assert!(
        health["pictures_a_second"]["wanted"].is_number(),
        "{health}"
    );

    // The second screen with bigger text: one request, one restart.
    let wanted = json!({"text_size": "bigger", "mode": "second_screen"});
    let mut asked = Asked::new(&shared, "change_screen", wanted);
    home.run_steps(4);
    assert_eq!(commands.try_iter().count(), 1);
    assert!(asked.answer().is_none(), "the stream has yet to restart");
    restarted();
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    home.run_steps(4);
    let answer = asked.answer().unwrap().unwrap();
    assert_eq!(answer["results"][0]["outcome"], "done", "{answer}");
    assert_eq!(answer["results"][1]["outcome"], "done", "{answer}");
    let now = &answer["status"]["screen"]["now"];
    assert_eq!(now["mode"], "second_screen");
    assert_eq!(now["text_size"], "bigger");
    assert!(shows(&home, "Test iPad is your second screen"));

    // It takes back its newest.
    let mut asked = Asked::new(&shared, "undo_change", json!({}));
    home.run_steps(4);
    let answer = asked.answer().unwrap().unwrap();
    assert_eq!(answer["results"][0]["outcome"], "done", "{answer}");
    assert_eq!(answer["status"]["screen"]["now"]["text_size"], "normal");

    // The person takes back the other, on the page Settings opens. Another
    // agent has yet to come.
    shared.agents.connected(Agent::ClaudeCode, "another key");
    press(&mut home, "Settings");
    press(&mut home, "Open");
    home.get_by_label("Text size: Normal, now Bigger text");
    home.get_by_label("Your iPad: Mirror, now Second screen");
    home.get_by_label("Undone");
    snapshot(&mut home, "agents");
    let undo = "Undo: Your iPad: Mirror, now Second screen";
    home.get_by_role_and_label(Role::Button, undo)
        .scroll_to_me();
    home.run_steps(4);
    press(&mut home, undo);
    assert_eq!(commands.try_iter().count(), 1);
    assert!(shows(&home, "One moment"), "the click was heard");
    assert!(!shows(&home, undo));
    restarted();
    home.run_steps(4);
    assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);
    assert!(shared.agents.changes().iter().all(|made| made.undone));
    assert!(!offers_undo(&home));

    // From here on it may only look, and then not even that.
    home.get_by_role_and_label(Role::CheckBox, "Let AI agents use EternalMonitor")
        .scroll_to_me();
    home.run_steps(4);
    home.get_by_label("Claude: Only look").click();
    home.run_steps(4);
    let allowed = |shared: &SharedControl| shared.agents.connection(Agent::Claude).unwrap();
    assert!(!allowed(&shared).may_change);
    home.get_by_role_and_label(Role::CheckBox, "Let AI agents use EternalMonitor")
        .click();
    home.run_steps(4);
    assert!(!shared.agents.on());
    assert!(!shows(&home, "Claude: Only look"));
    results.extend_harness(&mut home);
    pc.afresh();
}

fn an_agent_hears_what_is_not_possible(pc: &Pc) {
    use serde_json::json;
    pc.save(mirror());
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let_an_agent_in(pc, &shared);
    let mut asked = Asked::new(&shared, "change_screen", json!({"mode": "mirror"}));
    home.run_steps(1);
    let none = asked.answer().unwrap().unwrap_err();
    assert!(none.contains("No iPad or iPhone is connected"), "{none}");

    live(&shared, wifi());
    home.run_steps(2);
    // A mirror stands nowhere, and is one already.
    let mut asked = Asked::new(
        &shared,
        "change_screen",
        json!({"mode": "mirror", "side": "left"}),
    );
    home.run_steps(2);
    let answer = asked.answer().unwrap().unwrap();
    assert_eq!(
        answer["results"][0]["outcome"], "was_already_so",
        "{answer}"
    );
    assert_eq!(
        answer["results"][1]["outcome"], "not_possible_now",
        "{answer}"
    );
    assert_eq!(shared.agents.changes(), []);
    shared.agents.set_on(false);
    pc.afresh();
}

/// A window with an iPad and an agent, on a PC that starts with `settings`.
fn with_an_agent(
    pc: &Pc,
    settings: SettingsFile,
) -> (
    SharedControl,
    Harness<'static, AnalyzerApp>,
    Receiver<SupervisorCommand>,
) {
    pc.save(settings);
    let shared = shared();
    live(&shared, wifi());
    let (home, commands) = window(&shared, OPENS, 1.0);
    let_an_agent_in(pc, &shared);
    (shared, home, commands)
}

/// From mirroring to a second screen with bigger text.
fn an_agent_sets_up_the_second_screen(shared: &SharedControl, home: &mut Harness<'_, AnalyzerApp>) {
    let wanted = serde_json::json!({"mode": "second_screen", "text_size": "bigger"});
    let mut asked = Asked::new(shared, "change_screen", wanted);
    home.run_steps(4);
    second_screen_comes(shared, home);
    assert_eq!(asked.outcomes(), ["done", "done"]);
}

fn second_screen_comes(shared: &SharedControl, home: &mut Harness<'_, AnalyzerApp>) {
    restarted();
    eternal_host::capture::second_screen::set_test_second_screen(shared);
    home.run_steps(4);
}

fn undo(shared: &SharedControl) -> Asked {
    Asked::new(shared, "undo_change", serde_json::Value::Null)
}

fn open_the_agents_page(home: &mut Harness<'_, AnalyzerApp>) {
    press(home, "Settings");
    press(home, "Open");
}

fn offers_undo(home: &Harness<'_, AnalyzerApp>) -> bool {
    home.query_all_by_role(Role::Button).any(|button| {
        button
            .accesskit_node()
            .label()
            .is_some_and(|label| label.starts_with("Undo"))
    })
}

/// Which text size is saved: 0 is the smallest text.
fn text_size(shared: &SharedControl) -> Option<usize> {
    let menu = eternal_host::capture::vdd_resolution_menu(shared).unwrap();
    let sizes = menu.text_sizes().unwrap();
    sizes.iter().position(|size| *size == menu.saved)
}

fn what_a_person_chose_after_an_agent_stays(pc: &Pc) {
    let (shared, mut home, commands) = with_an_agent(pc, mirror());
    an_agent_sets_up_the_second_screen(&shared, &mut home);
    home.get_by_label("More room").click();
    home.run_steps(4);
    assert_eq!(text_size(&shared), Some(0));
    commands.try_iter().count();

    let mut asked = undo(&shared);
    home.run_steps(4);
    let why = asked.refusal();
    assert!(why.contains("chosen something else for text_size"), "{why}");
    assert_eq!(text_size(&shared), Some(0));

    // The change before it is still the agent's own.
    let mut asked = undo(&shared);
    home.run_steps(4);
    assert_eq!(commands.try_iter().count(), 1);
    restarted();
    home.run_steps(4);
    assert_eq!(asked.outcomes(), ["done"]);
    assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);

    open_the_agents_page(&mut home);
    assert!(shows(&home, "Changed again since"));
    assert!(shows(&home, "Undone"));
    assert!(!offers_undo(&home));
    shared.agents.set_on(false);
    pc.afresh();
}

fn an_undo_is_offered_only_where_it_does_something(pc: &Pc) {
    let (shared, mut home, commands) = with_an_agent(pc, mirror());
    an_agent_sets_up_the_second_screen(&shared, &mut home);
    // A mirror has no text size of its own: that waits for the second screen.
    home.get_by_label("Mirror").click();
    home.run_steps(4);
    restarted();
    home.run_steps(4);
    commands.try_iter().count();
    open_the_agents_page(&mut home);
    assert!(!offers_undo(&home));

    // It is in the way of nothing: the agent hears about the mode at once.
    let mut asked = undo(&shared);
    home.run_steps(4);
    let why = asked.refusal();
    assert!(why.contains("chosen something else for mode"), "{why}");
    let mut asked = undo(&shared);
    home.run_steps(4);
    assert!(asked.refusal().contains("no change of this agent"));
    assert_eq!(commands.try_iter().count(), 0);

    // With the second screen it can be undone again.
    press(&mut home, "Back");
    press(&mut home, "Back");
    home.get_by_label("Second screen").click();
    home.run_steps(4);
    second_screen_comes(&shared, &mut home);
    open_the_agents_page(&mut home);
    let text = "Undo: Text size: Normal, now Bigger text";
    home.get_by_role_and_label(Role::Button, text)
        .scroll_to_me();
    home.run_steps(4);
    press(&mut home, text);
    assert_eq!(text_size(&shared), Some(1));
    assert!(!offers_undo(&home));
    shared.agents.set_on(false);
    pc.afresh();
}

fn what_is_set_but_does_not_show_is_listed_as_that(pc: &Pc) {
    use serde_json::json;
    let (shared, mut home, commands) = with_an_agent(pc, mirror());
    let wanted = json!({"mode": "second_screen"});
    let mut asked = Asked::new(&shared, "change_screen", wanted);
    home.run_steps(4);
    assert_eq!(shared.agents.changes().len(), 1, "listed as it begins");
    restarted();
    *shared.vdd_status.lock() = VddStatus::Failed;
    home.run_steps(4);
    assert_eq!(asked.outcomes(), ["set_but_not_showing"]);
    let mut asked = Asked::new(&shared, "get_status", json!({}));
    home.run_steps(1);
    let screen = asked.answer().unwrap().unwrap()["screen"].clone();
    assert_eq!(screen["now"]["mode"], "mirror");
    assert_eq!(screen["set_but_not_showing"]["mode"], "second_screen");

    open_the_agents_page(&mut home);
    home.get_by_label("Your iPad: Mirror, now Second screen");
    home.get_by_label_contains("Saved, but not showing now");
    assert!(offers_undo(&home));

    commands.try_iter().count();
    let mut asked = undo(&shared);
    home.run_steps(4);
    restarted();
    home.run_steps(4);
    assert_eq!(asked.outcomes(), ["done"]);
    assert_eq!(pc.saved().capture_display, None);
    assert!(!offers_undo(&home));
    assert!(home
        .query_by_label_contains("Saved, but not showing now")
        .is_none());
    shared.agents.set_on(false);
    pc.afresh();
}

/// One change is on its way, and another waits behind it when the agent loses
/// its permission or goes.
fn nothing_begins_for_an_agent_that_may_not_or_has_gone(pc: &Pc) {
    use serde_json::json;
    for how in ["switched off", "only look", "disconnected", "gone"] {
        for tool in ["undo_change", "change_screen"] {
            let (shared, mut home, commands) = with_an_agent(pc, mirror());
            an_agent_sets_up_the_second_screen(&shared, &mut home);
            let tablet = json!({"mode": "graphics_tablet"});
            let _slow = Asked::new(&shared, "change_screen", tablet);
            home.run_steps(2);
            let arguments = match tool {
                "change_screen" => json!({"mode": "mirror"}),
                _ => json!({}),
            };
            let waits = Asked::new(&shared, tool, arguments);
            home.run_steps(2);
            commands.try_iter().count();
            match how {
                "switched off" => assert!(shared.agents.set_on(false)),
                "only look" => shared.agents.set_may_change(Agent::Claude, false),
                "disconnected" => shared.agents.disconnected(Agent::Claude),
                _ => drop(waits),
            }
            restarted();
            home.run_steps(6);
            assert_eq!(commands.try_iter().count(), 0, "{how}, {tool}");
            let tablet = &shared.tablet_requested;
            assert!(tablet.load(std::sync::atomic::Ordering::SeqCst), "{how}");
            shared.agents.set_on(false);
        }
    }
    pc.afresh();
}

fn the_first_change_of_the_fit_can_be_undone(pc: &Pc) {
    let (shared, mut home, _commands) = with_an_agent(pc, mirror());
    let wanted = serde_json::json!({"picture_fit": "fill"});
    let mut asked = Asked::new(&shared, "change_screen", wanted);
    home.run_steps(4);
    assert_eq!(asked.outcomes(), ["done"]);
    let changes = shared.agents.changes();
    let fit = What::Screen {
        device: IPAD_ID,
        kind: SCREEN_FIT,
        before: FIT_WHOLE_PICTURE,
        after: FIT_FILL,
    };
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].what, fit);
    let mut asked = undo(&shared);
    home.run_steps(4);
    assert_eq!(asked.outcomes(), ["done"]);
    home.get_by_label_contains("bars above and below");
    assert!(shared.agents.changes()[0].undone);
    shared.agents.set_on(false);
    pc.afresh();
}

fn two_undos_at_once_take_back_two_changes(pc: &Pc) {
    let (shared, mut home, _commands) = with_an_agent(pc, second_screen());
    for size in ["bigger", "more_room"] {
        let wanted = serde_json::json!({"text_size": size});
        let mut asked = Asked::new(&shared, "change_screen", wanted);
        home.run_steps(4);
        assert_eq!(asked.outcomes(), ["done"]);
    }
    let mut both = [undo(&shared), undo(&shared)];
    home.run_steps(6);
    for asked in &mut both {
        assert_eq!(asked.outcomes(), ["done"]);
    }
    assert_eq!(text_size(&shared), Some(1), "as at first");
    assert!(shared.agents.changes().iter().all(|made| made.undone));
    shared.agents.set_on(false);
    pc.afresh();
}

/// A screen with sizes Windows chose isn't turned before it starts again.
fn a_turn_that_waits_for_the_next_start_can_be_undone(pc: &Pc) {
    let (shared, mut home, _commands) = with_an_agent(pc, second_screen());
    let menu = eternal_host::capture::vdd_resolution_menu(&shared).unwrap();
    shared.vdd_live.lock().size = Some(menu.saved);
    let wanted = serde_json::json!({"orientation": "upright"});
    let mut asked = Asked::new(&shared, "change_screen", wanted);
    home.run_steps(6);
    assert_eq!(asked.outcomes(), ["set_but_not_showing"]);
    assert_eq!(pc.saved().vdd_orientation, Orientation::Portrait);
    let mut asked = undo(&shared);
    home.run_steps(6);
    assert_eq!(asked.outcomes(), ["done"]);
    assert_eq!(pc.saved().vdd_orientation, Orientation::Landscape);
    shared.agents.set_on(false);
    pc.afresh();
}

fn an_off_that_cannot_be_saved_is_said_on_the_page(pc: &Pc) {
    let (shared, mut home, _commands) = with_an_agent(pc, mirror());
    open_the_agents_page(&mut home);
    let says = |home: &Harness<'_, AnalyzerApp>| {
        home.query_by_label_contains("couldn't be saved").is_some()
    };
    assert!(!says(&home));
    // Nothing can be put in the place of a folder.
    let record = pc.dir.join(eternal_host::agents::RECORD);
    std::fs::remove_file(&record).unwrap();
    std::fs::create_dir(&record).unwrap();
    home.get_by_role_and_label(Role::CheckBox, "Let AI agents use EternalMonitor")
        .click();
    home.run_steps(4);
    assert!(!shared.agents.on() && says(&home));
    std::fs::remove_dir(&record).unwrap();
    pc.afresh();
}

/// The numbers are from one report to the next, on a page without them too.
fn an_agent_hears_of_the_last_seconds_on_every_page(pc: &Pc) {
    let (shared, mut home, _commands) = with_an_agent(pc, mirror());
    open_the_agents_page(&mut home);
    let mut report = ReceiverReport {
        stream_epoch: 1,
        frames_complete: 40,
        frags_received: 900,
        rtt_ms_x10: 32,
        ..Default::default()
    };
    let mut reports = |received, lost| {
        report.frags_received += received;
        report.frags_lost += lost;
        let mut session = shared.session.lock();
        let id = session.session_id().unwrap();
        let said = ControlMessage::ReceiverReport(report);
        session.handle_control(wifi(), id, said, &Fixture(&shared), Instant::now());
    };
    let lost = |home: &mut Harness<'_, AnalyzerApp>| {
        let mut asked = Asked::new(&shared, "get_stream_health", serde_json::json!({}));
        home.run_steps(1);
        asked.answer().unwrap().unwrap()["lost_percent"].clone()
    };
    reports(500, 500);
    home.run_steps(1);
    assert_eq!(lost(&mut home), 50.0);
    reports(1000, 0);
    home.run_steps(1);
    reports(1000, 0);
    assert_eq!(lost(&mut home), 0.0, "the bad seconds are over");
    shared.agents.set_on(false);
    pc.afresh();
}

fn quick_taps_on_the_ipad_restart_the_stream_once(pc: &Pc) {
    pc.save(mirror());
    let shared = shared();
    live(&shared, wifi());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    ipad.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
    home.run_steps(4);
    for mode in [MODE_TABLET, MODE_MIRROR, MODE_TABLET, MODE_SECOND_SCREEN] {
        ipad.tap(SCREEN_MODE, mode);
        home.run_steps(2);
    }
    ipad.tap(SCREEN_MODE, MODE_TABLET);
    home.run_steps(4);
    assert_eq!(commands.try_iter().count(), 1, "one restart at a time");
    assert_ne!(ipad.hears().busy & 1 << SCREEN_MODE, 0);
    restarted();
    home.run_steps(4);
    assert_eq!(commands.try_iter().count(), 1, "the last tap");
    assert_eq!(ipad.hears().mode, MODE_TABLET);
    restarted();
    home.run_steps(4);
    assert_eq!(commands.try_iter().count(), 0);
    assert_eq!(ipad.hears().busy, 0);
    pc.afresh();
}

fn what_the_pc_cannot_do_stays_as_it_was(pc: &Pc) {
    pc.save(mirror());
    let shared = shared();
    live(&shared, wifi());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    // They belong to a second screen.
    ipad.tap(SCREEN_SIDE, SIDE_ABOVE);
    ipad.tap(SCREEN_TURN, TURN_UPRIGHT);
    ipad.tap(SCREEN_TEXT, TEXT_BIGGER);
    home.run_steps(4);
    let now = ipad.hears();
    assert_eq!((now.mode, now.busy, now.turn), (MODE_MIRROR, 0, 0));
    assert_eq!(commands.try_iter().count(), 0);
    assert_eq!(pc.saved().vdd_orientation, Default::default());

    // The second screen doesn't come up: the iPad gets the mirror, and hears
    // so. Asking once more tries again.
    ipad.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
    home.run_steps(4);
    restarted();
    *shared.vdd_status.lock() = VddStatus::Failed;
    home.run_steps(4);
    assert_eq!((ipad.hears().mode, ipad.hears().busy), (MODE_MIRROR, 0));
    assert_eq!(commands.try_iter().count(), 1);
    ipad.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
    home.run_steps(4);
    assert_eq!(commands.try_iter().count(), 1);
    assert_ne!(ipad.hears().busy, 0);
    restarted();

    // It comes, but not back once it is turned: nothing says upright then.
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    shared.vdd_live.lock().size = Some((2420, 1668));
    has_the_ipads_sizes(&shared);
    home.run_steps(4);
    ipad.tap(SCREEN_TURN, TURN_UPRIGHT);
    home.run_steps(4);
    assert_ne!(ipad.hears().busy & 1 << SCREEN_TURN, 0);
    *shared.vdd_status.lock() = VddStatus::Failed;
    home.run_steps(4);
    let now = ipad.hears();
    assert_eq!((now.mode, now.turn, now.busy), (MODE_MIRROR, 0, 0));

    // An iPad that may only watch isn't offered the tablet.
    let hello = hello_with(13, TOKEN, FEATURE_SCREEN_CONTROLS);
    let ControlMessage::Hello2(mut watches) = hello else {
        unreachable!()
    };
    watches.feature_caps = FEATURE_SCREEN_CONTROLS | FEATURE_TABLET;
    let hello = ControlMessage::Hello2(watches);
    let config = Fixture(&shared);
    let now = Instant::now();
    shared
        .session
        .lock()
        .handle_control(wifi(), 0, hello, &config, now);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    ipad.tap(SCREEN_MODE, MODE_TABLET);
    home.run_steps(4);
    assert_eq!(ipad.hears().modes & 1 << MODE_TABLET, 0);
    assert!(!pc.saved().tablet_mode);
    pc.afresh();
}

/// A turn asked for on the iPad, through the thread that turns the screen.
/// The iPad hears that it is on its way, and then how the screen stands: at
/// once also where Windows refused it, or it was undone for the PC's own
/// screens. Asked again, it is tried again.
fn the_ipad_hears_what_came_of_a_turn(pc: &Pc) {
    use eternal_host::capture::second_screen::fake::FakeDisplay;
    use std::sync::mpsc::channel;
    let turning = 1 << SCREEN_TURN;
    pc.save(second_screen());
    let shared = shared();
    live(&shared, cable());
    has_the_ipads_sizes(&shared);
    let menu = eternal_host::capture::vdd_resolution_menu(&shared).unwrap();
    let (sideways, upright) = (menu.current, (menu.current.1, menu.current.0));
    let display = FakeDisplay::new(Some(Duration::ZERO), Duration::from_secs(5));
    display.install(&shared, &pc.dir, std::time::SystemTime::now());
    display.stands_at(&shared, sideways);
    let (asked, asks) = channel();
    let (answer, answers) = channel::<Option<bool>>();
    display.on_settle(move |size| {
        asked.send(size).unwrap();
        // Turned, or left as it stood: refused, or undone.
        match answers.recv().unwrap() {
            None => (size, false),
            Some(undone) => ((size.1, size.0), undone),
        }
    });
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    for (tap, asks_for, comes, hears, says) in [
        (TURN_UPRIGHT, upright, Some(false), TURN_SIDEWAYS, true),
        (TURN_UPRIGHT, upright, Some(true), TURN_SIDEWAYS, true),
        (TURN_UPRIGHT, upright, None, TURN_UPRIGHT, false),
        (TURN_SIDEWAYS, sideways, None, TURN_SIDEWAYS, false),
    ] {
        ipad.tap(SCREEN_TURN, tap);
        home.run_steps(2);
        assert_eq!(asks.recv_timeout(Duration::from_secs(5)), Ok(asks_for));
        home.run_steps(2);
        assert_eq!(ipad.hears().busy, turning, "{comes:?}: Windows is at it");
        answer.send(comes).unwrap();
        let since = Instant::now();
        while ipad.hears().busy != 0 && since.elapsed() < Duration::from_secs(5) {
            home.run_steps(1);
            assert!(
                ipad.hears().busy != 0 || ipad.hears().turn == hears,
                "{comes:?}: done is said only with how it stands"
            );
        }
        let now = ipad.hears();
        assert_eq!((now.busy, now.turn), (0, hears), "{comes:?}");
        home.run_steps(2);
        let stays = "Windows didn't change the screen, so it stays as it was.";
        assert_eq!(shows(&home, stays), says, "{comes:?}");
        assert!(commands.try_recv().is_err(), "the stream goes on");
    }
    assert_eq!(display.toggles(), [], "never off");
    pc.afresh();
}

fn what_is_in_the_way_has_one_button(pc: &Pc, results: &mut SnapshotResults) {
    use eternal_host::firewall::{judge, set_test_report, Profile, Rule, PRIVATE};
    use eternal_host::startup::port;

    let mut state = |name: &str, says: &str, button: &str, code: bool| {
        let shared = shared();
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        assert!(shows(&home, says), "{name}: {says}");
        home.get_by_role_and_label(Role::Button, button);
        // A code that leads nowhere isn't shown.
        let shown = home.query_by_role_and_label(Role::Image, "QR code");
        assert_eq!(shown.is_some(), code, "{name}");
        snapshot(&mut home, name);
        results.extend_harness(&mut home);
    };

    pc.afresh();
    PIPELINE_STATS.lock().pipeline_running = false;
    let off = "Click Start streaming so your iPhone or iPad can connect.";
    state("home-off", off, "Start streaming", false);

    let holder = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    let held = holder.local_addr().unwrap().port();
    assert!(!port::check(held));
    let taken = "Another program is in the way";
    state("home-port-taken", taken, "Try again", false);
    drop(holder);
    assert!(port::check(held));

    pc.afresh();
    PIPELINE_STATS.lock().listen_addr = "unknown:9876".into();
    let offline = "This PC isn't on a network";
    state("home-offline", offline, "Open network settings", false);

    pc.afresh();
    let exe = Path::new(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe");
    let network = |block_all_inbound| Profile {
        bit: PRIVATE,
        on: true,
        block_all_inbound,
    };
    let rule = Rule::unscoped(&exe.to_string_lossy(), false, PRIVATE);
    let blocked = "Your iPhone or iPad can't reach this PC";
    set_test_report(Some(judge(
        &[network(false)],
        &[rule],
        exe,
        9876,
        true,
        |_| None,
    )));
    state("home-firewall", blocked, "Fix it", false);
    set_test_report(Some(judge(&[network(true)], &[], exe, 9876, true, |_| {
        None
    })));
    state("home-firewall-all", blocked, "Open Windows Security", false);
    set_test_report(None);

    // No network, but an iPad is on a cable that works.
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.listen_addr = "unknown:9876".into();
        (stats.usb_devices, stats.usb_ipads) = (1, 1);
    }
    let (home, _commands) = window(&shared(), OPENS, 1.0);
    assert!(shows(
        &home,
        "Your cable works without one: open EternalMonitor on your iPhone or iPad."
    ));
    pc.afresh();

    // The cable alone waits for something: Wi-Fi's code stays.
    for (name, say, says, button) in [
        (
            "home-cable-getting-ready",
            Say::GettingReady,
            "Windows is still getting ready for your iPad",
            "Use Wi-Fi",
        ),
        (
            "home-cable-unlock",
            Say::Unlock,
            "The cable is waiting for your iPad",
            "Use Wi-Fi",
        ),
        (
            "home-cable-failed",
            Say::Failed,
            "The cable didn't connect",
            "Fix it",
        ),
    ] {
        cable_says(say);
        state(name, says, button, true);
    }
    pc.afresh();
}

/// An iPad on a cable that hasn't connected, and what the PC says about it.
fn cable_says(say: Say) {
    let mut stats = PIPELINE_STATS.lock();
    stats.usb_service_reachable = false;
    (stats.usb_cabled_devices, stats.usb_ipads) = (1, 1);
    stats.cable = View {
        say,
        ..Default::default()
    };
}

/// The small window goes from the question to Apple Devices without another
/// one, and Wi-Fi is one click away the whole time.
fn the_window_of_a_cable_that_did_not_connect(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let sorry = "Sorry, the cable didn't connect";
    let not = |why| (Say::NotInstalled(why), Progress::Starting, false);
    let could_not = "Apple Devices couldn't be installed";
    let installing = "Installing Apple Devices";
    let replug = "Unplug the cable and plug it in again";
    for (name, (say, progress, installed), title, buttons) in [
        (
            "sorry",
            (Say::Sorry, Progress::Starting, false),
            sorry,
            &["Install"][..],
        ),
        (
            "sorry-installed",
            (Say::Sorry, Progress::Starting, true),
            sorry,
            &["Use Apple Devices"],
        ),
        (
            "unplug",
            (Say::Unplug, Progress::Starting, true),
            replug,
            &[],
        ),
        (
            "install-starts",
            (Say::Installing, Progress::Starting, false),
            installing,
            &[],
        ),
        (
            "install-downloads",
            (Say::Installing, Progress::Getting(0.42), false),
            installing,
            &[],
        ),
        (
            "install-ends",
            (Say::Installing, Progress::Installing, false),
            installing,
            &[],
        ),
        (
            "offline",
            not(NotInstalled::Offline),
            could_not,
            &["Try again"],
        ),
        ("blocked", not(NotInstalled::Blocked), could_not, &[]),
        ("old-windows", not(NotInstalled::OldWindows), could_not, &[]),
        (
            "no-space",
            not(NotInstalled::NoSpace),
            could_not,
            &["Try again"],
        ),
        (
            "store",
            not(NotInstalled::Other),
            could_not,
            &["Open the Microsoft Store"],
        ),
        (
            "connects",
            (Say::Starting, Progress::Starting, true),
            "Connecting with Apple Devices",
            &[],
        ),
        (
            "replug",
            (Say::Replug, Progress::Starting, true),
            replug,
            &[],
        ),
    ] {
        cable_says(say);
        {
            let mut stats = PIPELINE_STATS.lock();
            stats.cable.progress = progress;
            stats.cable.apple_devices = installed;
        }
        let (mut home, _commands) = window(&shared(), OPENS, 1.0);
        // The dialog has the name of its title.
        let open = |home: &Harness<'_, AnalyzerApp>| home.query_all_by_label(title).count();
        assert!(open(&home) > 0, "{name}");
        for button in [buttons, &["Use Wi-Fi"]].concat() {
            home.get_by_role_and_label(Role::Button, button);
        }
        // What Install agrees to stands where it is clicked.
        let terms = home.query_by_role_and_label(Role::Link, "Store License Terms");
        assert_eq!(terms.is_some(), buttons == ["Install"], "{name}");
        snapshot(&mut home, &format!("cable-window-{name}"));
        // The cable works: it closes by itself.
        pc.afresh();
        home.run_steps(8);
        assert_eq!(open(&home), 0, "{name}");
        results.extend_harness(&mut home);
    }

    // Someone opened Apple Devices while the iPad is a screen here.
    let shared = shared();
    live(&shared, cable());
    for (name, say, title, button) in [
        (
            "home-cable-held",
            Say::CantSee,
            "Apple Devices can't see your iPad",
            true,
        ),
        ("home-cable-let-go", Say::LetGo, replug, false),
    ] {
        PIPELINE_STATS.lock().cable.say = say;
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        assert!(shows(&home, title), "{name}");
        let offers = home.query_by_role_and_label(Role::Button, "Let Apple Devices use it");
        assert_eq!(offers.is_some(), button, "{name}");
        snapshot(&mut home, name);
        results.extend_harness(&mut home);
    }
    pc.afresh();
}

/// Whoever has our window open wants the iPad on the cable, on whatever page,
/// until one is connected. And "Forget" is for the cable, too.
fn the_open_window_asks_for_the_cable(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    let cable_of_the_pc = Cable::for_test();
    let wish = || cable_of_the_pc.heard().0;
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert_eq!(wish(), Wish::Person { iphone: None });
    cable_says(Say::Nothing);
    press(&mut home, "Settings");
    home.run_steps(4);
    assert_eq!(wish(), Wish::Person { iphone: None }, "on another page");
    assert!(!cable_of_the_pc.heard().1);
    press(&mut home, "Forget");
    assert!(cable_of_the_pc.heard().1);

    // A device that only shows the buttons is no iPad with a picture.
    let buttons = hello_with(13, TOKEN, FEATURE_DECK | FEATURE_ONLY_DECK);
    let ControlMessage::Hello2(iphone) = hello(14, TOKEN) else {
        unreachable!()
    };
    let iphone = ControlMessage::Hello2(Hello2 {
        device_name: "iPhone".into(),
        ..iphone
    });
    for (peer, hello, wished) in [
        (
            wifi(),
            buttons,
            Wish::Person {
                iphone: Some(false),
            },
        ),
        (wifi(), hello(12, TOKEN), Wish::Wifi { iphone: false }),
        (cable(), hello(12, TOKEN), Wish::Nobody),
        (wifi(), iphone, Wish::Wifi { iphone: true }),
    ] {
        pc.afresh();
        let shared = self::shared();
        connect_with(&shared, peer, Duration::ZERO, hello);
        let (_home, _commands) = window(&shared, OPENS, 1.0);
        assert_eq!(wish(), wished);
    }
    pc.afresh();
}

/// One more choice beside the three, for an app that can be told. An older
/// one isn't offered it.
fn a_device_becomes_a_deck_and_a_screen_again(pc: &Pc, results: &mut SnapshotResults) {
    let chosen = |home: &Harness<'_, AnalyzerApp>, card: &str| {
        let card = home.get_by_role_and_label(Role::RadioButton, card);
        card.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
    };
    pc.save(second_screen());
    let shared = shared();
    live(&shared, wifi());
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    assert!(!shows(&home, "Deck"), "it can't be told");
    shared.deck.sample_on_a_device(Some(false));
    home.run_steps(4);
    assert!(chosen(&home, "Second screen") && !chosen(&home, "Deck"));
    snapshot(&mut home, "home-second-or-deck");

    home.get_by_label("Deck").click();
    home.run_steps(4);
    assert_eq!(shared.deck.fills_the_device(), Some(true));
    assert!(chosen(&home, "Deck") && !chosen(&home, "Second screen"));
    assert!(commands.try_recv().is_err(), "the stream stays as it is");
    results.extend_harness(&mut home);

    // It is back with nothing but its buttons.
    shared.disconnect_ipad();
    let buttons = hello_with(
        13,
        TOKEN,
        FEATURE_CHECKS_UPDATES | FEATURE_DECK | FEATURE_ONLY_DECK,
    );
    connect_with(&shared, wifi(), Duration::ZERO, buttons);
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Test iPad has your buttons"));
    assert!(chosen(&home, "Deck"));
    snapshot(&mut home, "home-deck");

    // The mode it had needs no new stream, another one does.
    home.get_by_label("Second screen").click();
    home.run_steps(4);
    assert_eq!(shared.deck.fills_the_device(), Some(false));
    assert!(chosen(&home, "Second screen"));
    assert!(commands.try_recv().is_err());
    shared.deck.sample_on_a_device(Some(true));
    home.get_by_label("Graphics tablet").click();
    home.run_steps(4);
    assert_eq!(shared.deck.fills_the_device(), Some(false));
    assert!(chosen(&home, "Graphics tablet") && pc.saved().tablet_mode);
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));

    // The same from the tray: the mode it had, and another one.
    let tray = |home: &Harness<'_, AnalyzerApp>| home.state().chosen_in_tray();
    assert_eq!(tray(&home), Some(ScreenMode::Tablet));
    shared.deck.sample_on_a_device(Some(true));
    home.run_steps(4);
    assert_eq!(tray(&home), None, "it shows its buttons");
    home.state_mut().choose_in_tray(ScreenMode::Tablet);
    home.run_steps(4);
    assert_eq!(shared.deck.fills_the_device(), Some(false));
    assert_eq!(tray(&home), Some(ScreenMode::Tablet));
    assert!(commands.try_recv().is_err());
    for mode in [ScreenMode::Second, ScreenMode::Mirror] {
        shared.deck.sample_on_a_device(Some(true));
        home.state_mut().choose_in_tray(mode);
        home.run_steps(4);
        assert_eq!(shared.deck.fills_the_device(), Some(false));
        assert_eq!(tray(&home), Some(mode));
        assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    }
    // An older app has no buttons to leave.
    shared.deck.sample_on_a_device(None);
    home.state_mut().choose_in_tray(ScreenMode::Second);
    home.run_steps(4);
    assert_eq!(tray(&home), Some(ScreenMode::Second));
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// Whoever goes straight to the buttons is asked as well, once. The tour is
/// still to come, and waits for a screen.
fn a_deck_brings_the_question_about_the_next_start_too(pc: &Pc) {
    let installed = || {
        let shared = new_install(pc);
        shared.disconnect_ipad();
        shared
    };
    let buttons = |shared: &SharedControl| {
        let buttons = hello_with(
            13,
            TOKEN,
            FEATURE_CHECKS_UPDATES | FEATURE_DECK | FEATURE_ONLY_DECK,
        );
        connect_with(shared, wifi(), Duration::ZERO, buttons);
    };
    let change = |home: &Harness<'_, AnalyzerApp>| {
        home.get_by_role_and_label(Role::Button, "Change the buttons")
            .rect()
    };
    for size in [OPENS, SMALLEST] {
        let shared = installed();
        let (mut home, _commands) = window(&shared, size, 1.0);
        buttons(&shared);
        home.run_steps(2);
        assert!(shows(&home, "Test iPad has your buttons"));
        assert!(!shows(&home, START_QUESTION), "not at once");
        seconds(&mut home, 4);
        assert!(shows(&home, START_QUESTION));
        assert!(!shows(&home, TOUR_SIDE) && pc.saved().tour_due);
        home.get_by_role_and_label(Role::Button, "Disconnect");
        pictured(&mut home, &format!("home-deck-question-{}", size.x));
        // Windows refuses (always, outside Windows): it stays, and says so.
        press(&mut home, "Yes");
        home.get_by_label_contains("Windows didn't allow it.");
        assert!(pc.saved().ask_start_on_boot && !pc.saved().start_on_boot);
        // Nothing moves under the pointer that has just clicked it away.
        let before = change(&home);
        home.get_by_role_and_label(Role::Button, "Not now").click();
        home.run_steps(3);
        assert!(!shows(&home, START_QUESTION));
        assert_eq!(change(&home), before);
        assert!(!pc.saved().ask_start_on_boot && !pc.saved().start_on_boot);

        // Never again, as a screen neither. The tour comes there.
        let (mut home, _commands) = window(&shared, size, 1.0);
        seconds(&mut home, 4);
        assert!(!shows(&home, START_QUESTION));
        shared.disconnect_ipad();
        seconds(&mut home, 1);
        live(&shared, wifi());
        seconds(&mut home, 6);
        assert!(!shows(&home, START_QUESTION) && shows(&home, TOUR_SIDE));
    }

    // A Mac can't do that yet.
    let shared = installed();
    buttons(&shared);
    let (supervisor_tx, _commands) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared,
        supervisor_tx,
    };
    let mut home = Harness::builder()
        .with_size(OPENS)
        .with_step_dt(1.0 / 4.0)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Mac));
    seconds(&mut home, 5);
    assert!(shows(&home, "Test iPad has your buttons"));
    assert!(!shows(&home, START_QUESTION));
    pc.afresh();
}

fn a_second_screen_that_failed_mirrors_and_says_so(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    live(&shared, wifi());
    *shared.vdd_status.lock() = VddStatus::Failed;
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Mirroring for now"));
    assert!(shows(&home, "The second screen didn't start"));
    assert!(home.query_by_role_and_label(Role::Slider, SIDE).is_none());
    snapshot(&mut home, "home-second-failed");
    press(&mut home, "What happened");
    assert!(shows(&home, "Copy logs"));
    snapshot(&mut home, "home-second-failed-explained");
    // What it leads to is in `gui_fix.rs`.
    home.get_by_role_and_label(Role::Button, "Fix it");
    results.extend_harness(&mut home);

    // Only the installer brings back a missing task.
    *shared.vdd_status.lock() = VddStatus::TaskFailed;
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    if !shows(&home, "Download installer") {
        press(&mut home, "What happened");
    }
    home.get_by_role_and_label(Role::Link, "Download installer");

    // Windows 10: what to expect before choosing, and whom to ask after.
    std::env::set_var("ETERNAL_SIMULATE_PROBLEM", "windows-10");
    *shared.vdd_status.lock() = VddStatus::Active;
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let second = home.get_by_label("Second screen").accesskit_node();
    assert_eq!(
        second.description().as_deref(),
        Some("Works on some Windows 10 PCs")
    );
    snapshot(&mut home, "home-windows-10");
    press(&mut home, "Write to us, we'll help");
    assert!(shows(&home, "Tell us how it's going"));
    results.extend_harness(&mut home);
    pc.afresh();
}

fn a_cable_goes_unused(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let unused = "The cable is plugged in, but you're still on Wi-Fi.";
    // It works, but a phone only charges on it.
    PIPELINE_STATS.lock().usb_devices = 1;
    home.run_steps(24);
    assert!(!shows(&home, unused));
    PIPELINE_STATS.lock().usb_ipads = 1;
    home.run_steps(4);
    assert!(shows(&home, "Moving to the cable"));
    assert!(!shows(&home, unused), "it may still take over");
    home.run_steps(20);
    assert!(shows(&home, unused));
    snapshot(&mut home, "home-cable-unused");
    press(&mut home, "Use the cable");
    assert!(shows(&home, "Check again"));
    results.extend_harness(&mut home);
    pc.afresh();
}

fn a_known_ipad_is_waited_for_by_name(pc: &Pc, results: &mut SnapshotResults) {
    pc.save(known_ipad(second_screen()));
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Ready when you are"));
    let code = |home: &Harness<'_, AnalyzerApp>| {
        home.query_by_role_and_label(Role::Image, "QR code")
            .is_some()
    };
    assert!(!code(&home));
    snapshot(&mut home, "home-back");
    press(&mut home, "Connect another device");
    assert!(code(&home));
    press(&mut home, "Back to Test iPad");
    assert!(!code(&home));

    // Forgotten with the others.
    press(&mut home, "Settings");
    home.get_by_role_and_label(Role::Button, "Forget")
        .scroll_to_me();
    home.run_steps(4);
    press(&mut home, "Forget");
    press(&mut home, "Back");
    assert!(code(&home));
    assert_eq!(pc.saved().last_ipad, None);
    results.extend_harness(&mut home);

    // One that can't be known by name has been here: not as on the first day.
    pc.save(SettingsFile {
        feedback_sessions: 1,
        ..second_screen()
    });
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Ready when you are"));
    assert!(shows(
        &home,
        "Open EternalMonitor on your iPhone or iPad. Tap this PC there if it doesn't connect by itself."
    ));
    assert!(code(&home));
    results.extend_harness(&mut home);
    pc.afresh();
}

fn a_code_nobody_here_asked_for_is_replaced(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    ask(&shared);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let before = shared.pairing.lock().code();
    press(&mut home, "That's not my iPad");
    assert_ne!(shared.pairing.lock().code(), before);
    home.get_by_role_and_label(Role::Image, "QR code");
}

/// A device tells its user to look here for the code, whatever this window
/// shows. Whoever doesn't know it goes on where they were.
fn a_device_that_asks_is_seen_on_every_page(pc: &Pc, results: &mut SnapshotResults) {
    let pages: [(&[&str], &str); 7] = [
        (&["Settings"], "Ask new devices for a code"),
        (&["Settings", "Advanced", "Performance"], "Connected iPad"),
        (&["Settings", "Open"], "Use with your AI agent"),
        (&["iPad settings"], "Not connected"),
        (&["Help", "Fix a problem"], "What's going wrong?"),
        (&["Help", "What's new"], "What's new in EternalMonitor"),
        (&["Help", "What's new", "All changes"], "All changes"),
    ];
    let open = |home: &mut Harness<'_, AnalyzerApp>, button: &str| {
        home.get_by_role_and_label(Role::Button, button)
            .scroll_to_me();
        home.run_steps(4);
        press(home, button);
    };
    let shows = |home: &Harness<'_, AnalyzerApp>, text: &str| {
        home.query_all_by_label(text).next().is_some()
    };
    for (way, says) in pages {
        pc.save(known_ipad(second_screen()));
        let shared = shared();
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        for button in way {
            open(&mut home, button);
        }
        assert!(shows(&home, says), "{says}");
        ask(&shared);
        home.run_steps(4);
        assert!(shows(&home, "Type this code on Test iPad"), "{says}");
        press(&mut home, "That's not my iPad");
        assert!(shows(&home, says), "back to {says}");
        // That was the answer.
        home.run_steps(4);
        assert!(shows(&home, says), "still {says}");
        results.extend_harness(&mut home);
    }

    pc.afresh();
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    open(&mut home, "Help");
    open(&mut home, "Check connection");
    assert!(shows(&home, "Check again"));
    ask(&shared);
    home.run_steps(4);
    assert!(shows(&home, "Type this code on Test iPad") && !shows(&home, "Check again"));
    results.extend_harness(&mut home);

    // Fix it goes on by itself once the device is in.
    pc.afresh();
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    open(&mut home, "Help");
    open(&mut home, "Fix a problem");
    ask(&shared);
    home.run_steps(4);
    assert!(shows(&home, "Type this code on Test iPad"));
    connect(&shared, wifi(), Duration::ZERO);
    home.run_steps(4);
    assert!(shows(&home, "What's going wrong?"));
    results.extend_harness(&mut home);
}

/// An iPad from before the private connection, at a PC that turns such away:
/// one card says so, with a way out.
fn an_older_app_is_let_in_with_a_click(pc: &Pc, results: &mut SnapshotResults) {
    const WANTS: &str = "A device with an older app wants to connect";
    let turns_away = || {
        pc.afresh();
        let shared = shared();
        shared.session.lock().set_connections(Connections::V3);
        shared
    };
    let takes = |shared: &SharedControl| shared.session.lock().connections() == Connections::Both;

    let shared = turns_away();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(!shows(&home, WANTS));
    ask(&shared);
    home.run_steps(4);
    assert!(shows(&home, WANTS));
    // The app that goes with this one, and never the other. The picture is of
    // the finished one.
    let private = "You can let older apps in for 30 days, but that isn't private.";
    for (version, says, get, page) in [
        (
            "0.4.0-beta.20261224.1",
            "The Beta app is.",
            "Get the Beta app",
            "https://eternalmonitor.dev/download.html?channel=beta",
        ),
        (
            "0.4.0",
            "The new app is.",
            "Get the app",
            "https://apps.apple.com/app/id6774838098",
        ),
    ] {
        home.state_mut().as_version(version);
        home.run_steps(4);
        assert!(shows(&home, &format!("{private} {says}")), "{version}");
        home.get_by_role_and_label(Role::Button, get).click();
        assert_eq!(opened(&mut home).as_deref(), Some(page));
        home.run_steps(4);
    }
    // What the page has below stays in sight.
    let last = home.get_by_role_and_label(Role::Button, "My iPhone or iPad can't find this PC");
    assert!(last.rect().bottom() < OPENS.y - 8.0, "{:?}", last.rect());
    snapshot(&mut home, "home-older-app");
    assert!(!takes(&shared), "only a click lets it in");
    press(&mut home, "Let it connect");
    assert!(takes(&shared) && !shows(&home, WANTS));
    assert!(shows(&home, "Now connect again on that device."));
    snapshot(&mut home, "home-older-app-let-in");
    // Not once Settings has turned them away again.
    eternal_host::transport::v3::take_older(&shared, false);
    home.run_steps(4);
    assert!(!shows(&home, "Now connect again on that device."));
    ask(&shared);
    home.run_steps(4);
    press(&mut home, "Let it connect");
    assert!(takes(&shared) && shows(&home, "Now connect again on that device."));
    // It does, and types the code as every new one.
    let mut again = hello(13, [0; 16]);
    if let ControlMessage::Hello2(hello) = &mut again {
        hello.client_nonce = 13;
    }
    let now = Instant::now();
    let mut session = shared.session.lock();
    session.handle_control(wifi(), 0, again, &Fixture(&shared), now);
    drop(session);
    home.run_steps(4);
    assert!(shows(&home, "Type this code on Test iPad"));
    assert!(!shows(&home, "Now connect again on that device."));
    results.extend_harness(&mut home);

    let shared = turns_away();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    ask(&shared);
    home.run_steps(4);
    press(&mut home, "Not now");
    ask(&shared);
    home.run_steps(4);
    assert!(!shows(&home, WANTS), "not again today");
    assert!(!takes(&shared));
}

/// A second iPad asks for the code while the first one shows the screen.
fn another_ipad_gets_the_code_after_disconnect(pc: &Pc, results: &mut SnapshotResults) {
    const WANTS: &str = "Another device wants to connect";
    let other = PeerId::udp(SocketAddr::from(([192, 0, 2, 78], 50000)));
    for (lets_it, elsewhere) in [(false, false), (false, true), (true, true)] {
        pc.afresh();
        let shared = shared();
        connect(&shared, wifi(), Duration::from_secs(9));
        picture(&shared, wifi());
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        eternal_host::capture::second_screen::set_test_second_screen(&shared);
        home.run_steps(4);
        assert!(!shows(&home, WANTS));
        let asks = || {
            let beside = shared.session.lock().someone_asks(other, Instant::now());
            let ipads = &mut shared.pairing.lock().ipads;
            ipads.asks_beside(beside.unwrap(), eternal_host::ipads::now_s());
        };
        // The other one's user looks here, whatever this window shows.
        if elsewhere {
            press(&mut home, "Settings");
        }
        asks();
        home.run_steps(4);
        assert!(shows(&home, WANTS));
        if !lets_it {
            if !elsewhere {
                snapshot(&mut home, "home-another-ipad");
            }
            press(&mut home, "Not now");
            asks();
            home.run_steps(4);
            assert!(!shows(&home, WANTS));
            // Back on Settings, or still here.
            assert_eq!(shows(&home, "Disconnect"), !elsewhere);
            assert!(shared.session.lock().session_id().is_some());
        } else {
            let buttons = home.get_all_by_role_and_label(Role::Button, "Disconnect");
            let first = buttons.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
            first.unwrap().click();
            home.run_steps(4);
            assert!(shared.session.lock().session_id().is_none());
            assert!(shows(&home, "Type this code on your iPhone or iPad"));
        }
        results.extend_harness(&mut home);
    }
}

/// Each device that paired is named, and can be removed by itself. One click
/// says what it removes, and Dismiss removes nothing.
fn several_new_pairings_are_one_notice(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let news = || shared.pairing.lock().news().len();
    let pairs = |name: &str, slot: u8| {
        shared.pairing.lock().paired(NewPairing {
            name: name.into(),
            slot: Some([slot; 16]),
        });
    };
    shared.pairing.lock().turn_private();
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    let removes = |home: &Harness<'_, AnalyzerApp>| {
        let buttons = home.query_all_by_role(Role::Button);
        let names = buttons.filter_map(|button| button.accesskit_node().label());
        names.filter(|name| name.starts_with("Remove")).count()
    };

    pairs("iPhone", 1);
    home.run_steps(20);
    assert!(shows(&home, "Paired with an iPhone"));
    assert!(shows(&home, "Not yours? Remove it."));
    assert_eq!(removes(&home), 1);

    pairs("iPhone", 2);
    pairs("Kitchen iPad", 3);
    home.run_steps(20);
    assert!(shows(&home, "3 devices were paired"));
    let which = "Kitchen iPad, iPhone (2). Not all yours? Show them and remove the one that isn't.";
    assert!(shows(&home, which));
    assert!(!shows(&home, "Paired with an iPhone"));
    assert_eq!(removes(&home), 0);
    snapshot(&mut home, "home-several-paired");

    // Without a mouse the focus goes on to what is left.
    let show = home.get_by_role_and_label(Role::Button, "Show");
    show.focus();
    home.run_steps(2);
    home.key_press(Key::Enter);
    home.run_steps(20);
    let dismiss = home.get_by_role_and_label(Role::Button, "Dismiss");
    assert!(dismiss.accesskit_node().is_focused());
    assert_eq!(removes(&home), 3);
    home.run_steps(4);
    home.snapshot("home-several-paired-open");
    press(&mut home, "Remove, Kitchen iPad");
    assert!(shows(&home, "Remove Kitchen iPad?"));
    // Another one pairs during the question, which stays.
    pairs("Desk iPad", 4);
    home.run_steps(4);
    assert!(shows(&home, "4 devices were paired") && shows(&home, "Remove Kitchen iPad?"));
    press(&mut home, "Cancel");
    assert_eq!((news(), removes(&home)), (4, 4));
    press(&mut home, "Remove, Kitchen iPad");
    press(&mut home, "Remove");
    assert_eq!((news(), removes(&home)), (3, 3));
    assert!(!shows(&home, "Remove, Kitchen iPad"));
    assert!(shows(&home, "Remove, Desk iPad"));

    let token = shared.pairing.lock().token();
    press(&mut home, "Dismiss");
    home.run_steps(20);
    assert_eq!((news(), removes(&home)), (0, 0));
    assert_eq!(shared.pairing.lock().token(), token, "nobody is removed");

    // The next ones start closed again, and one that is left is as ever.
    pairs("iPhone", 5);
    pairs("iPhone", 6);
    home.run_steps(20);
    assert!(shows(&home, "2 devices were paired") && removes(&home) == 0);
    press(&mut home, "Show");
    home.run_steps(20);
    let first = home.get_all_by_role_and_label(Role::Button, "Remove, iPhone");
    first
        .min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    home.run_steps(4);
    press(&mut home, "Remove");
    home.run_steps(20);
    assert!(shows(&home, "Paired with an iPhone"));
    assert_eq!(shared.pairing.lock().news()[0].slot, Some([5; 16]));
    results.extend_harness(&mut home);
}

/// A program that takes pictures of 1280 by 720 all the time, and while it is
/// told so another one with it.
#[derive(Clone, Default)]
struct Taking {
    is_shared: Arc<AtomicBool>,
}

impl Programs for Taking {
    fn wanted(&mut self) -> Option<Taken> {
        let program = |name: &str, file: &str| Program {
            id: file.into(),
            name: Some(name.into()),
            file: Some(file.into()),
        };
        let mut programs = vec![program("Video Call", "VideoCall.exe")];
        if self.is_shared.load(Ordering::Relaxed) {
            programs.push(program("Recorder", "Recorder.exe"));
        }
        Some(Taken {
            size: 1,
            at: Instant::now(),
            programs,
        })
    }
    fn show(&mut self, _: usize, _: &mut dyn FnMut(&mut [u8])) {}
    fn say(&mut self, _: usize, _: &'static str) {}
    fn clear(&mut self) {}
}

/// Draws until the page says it: the camera has a thread of its own.
fn comes(harness: &mut Harness<'_, AnalyzerApp>, text: &str) {
    let until = Instant::now() + Duration::from_secs(20);
    while !shows(harness, text) {
        assert!(Instant::now() < until, "never said: {text}");
        std::thread::sleep(Duration::from_millis(10));
        harness.run_steps(1);
    }
}

fn a_program_wants_the_camera(pc: &Pc, results: &mut SnapshotResults) {
    const WANTS: &str = "“Video Call” wants the camera";
    pc.afresh();
    let shared = shared();
    live(&shared, wifi());
    let (mut harness, _commands) = window(&shared, OPENS, 1.0);
    assert!(!shows(&harness, WANTS), "nobody runs the camera");

    let programs = Taking::default();
    let theirs = programs.clone();
    let camera = Camera::start(true, move |on| Ok(on.then(|| theirs.clone()))).unwrap();
    assert!(shared.camera.set(camera.clone()).is_ok());
    comes(
        &mut harness,
        "Open EternalMonitor on your iPad and choose a camera there.",
    );
    let (tell, told) = std::sync::mpsc::channel();
    camera.came(
        IPAD_ID,
        IPAD.into(),
        Box::new(move |kind, body| {
            if kind == wire::WANTED {
                let _ = tell.send(Wanted::read(body).unwrap());
            }
        }),
    );
    comes(
        &mut harness,
        "Choose a camera on your iPad. It stays off until then.",
    );
    snapshot(&mut harness, "home-camera-asks");

    let answer = |doing| {
        let wanted = told.try_iter().last().unwrap();
        let state = State {
            wish: wanted.wish,
            doing,
            side: wire::Side::Front,
            epoch: 1,
            // The person says no to every other program.
            other: wanted.other.map(|other| (other.question, false)),
        };
        camera.heard(IPAD_ID, wire::STATE, &state.write());
    };
    answer(Doing::On);
    comes(&mut harness, "The camera of Test iPad is on");
    // Another program takes the same pictures.
    programs.is_shared.store(true, Ordering::Relaxed);
    comes(&mut harness, "“Recorder” wants the camera");
    assert!(shows(&harness, "Recorder.exe"));
    answer(Doing::On);
    comes(
        &mut harness,
        "No program sees it until you close “Recorder”.",
    );
    assert!(shows(&harness, "The camera of Test iPad is on"));
    programs.is_shared.store(false, Ordering::Relaxed);
    comes(
        &mut harness,
        "Programs on this PC see it as EternalMonitor.",
    );
    press(&mut harness, "Stop the camera");
    comes(&mut harness, "The camera is off");
    press(&mut harness, "Ask again");
    comes(&mut harness, WANTS);
    // It is given up after a while, as no picture comes from it: one snapshot
    // each time it is on.
    answer(Doing::On);
    comes(&mut harness, "The camera of Test iPad is on");
    snapshot(&mut harness, "home-camera-on");
    comes(&mut harness, "No picture from Test iPad");
    press(&mut harness, "Ask again");
    comes(&mut harness, WANTS);
    answer(Doing::On);
    programs.is_shared.store(true, Ordering::Relaxed);
    comes(&mut harness, "“Recorder” wants the camera");
    snapshot(&mut harness, "home-camera-another-asks");
    programs.is_shared.store(false, Ordering::Relaxed);
    comes(&mut harness, "No picture from Test iPad");
    press(&mut harness, "Ask again");
    comes(&mut harness, WANTS);
    answer(Doing::NotAllowed);
    comes(&mut harness, "Test iPad can't use its camera");
    press(&mut harness, "Ask again");
    comes(&mut harness, WANTS);
    answer(Doing::NoPicture);
    comes(&mut harness, "No picture from Test iPad");
    press(&mut harness, "Ask again");
    comes(&mut harness, WANTS);
    answer(Doing::SwitchedOff);
    comes(&mut harness, "The camera of Test iPad is switched off");

    // Switched off in Settings, no program sees it any more.
    press(&mut harness, "Settings");
    harness
        .get_by_role_and_label(Role::CheckBox, "Camera for video calls")
        .click();
    harness.run_steps(4);
    assert!(!pc.saved().camera_for_calls);
    let until = Instant::now() + Duration::from_secs(20);
    while camera.shown().status != Status::Idle {
        assert!(Instant::now() < until, "a program still has the camera");
        std::thread::sleep(Duration::from_millis(10));
    }
    results.extend_harness(&mut harness);

    // Another start, with camera access off in Windows.
    let shared = self::shared();
    let camera = Camera::start(true, |_| Err::<Option<Taking>, _>(Problem::AccessOff)).unwrap();
    assert!(shared.camera.set(camera).is_ok());
    let (mut harness, _commands) = window(&shared, OPENS, 1.0);
    comes(&mut harness, "Camera access is turned off in Windows.");
    snapshot(&mut harness, "home-camera-access-off");
    results.extend_harness(&mut harness);
}

/// "Use with your AI agent" at every step, for review.
/// `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test gui_home review_agents -- --ignored`
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_agents() {
    use serde_json::json;
    let out = PathBuf::from(
        std::env::var("EM_UI_REVIEW_DIR").unwrap_or_else(|_| "/tmp/eternal-ui-review".into()),
    );
    std::fs::create_dir_all(&out).unwrap();
    let pc = Pc::new();
    for agent in [".codex", ".cursor"] {
        std::fs::create_dir_all(pc.dir.join(agent)).unwrap();
    }
    for (name, size, language) in [
        ("", OPENS, "en"),
        ("-smallest", SMALLEST, "en"),
        ("-de", OPENS, "de"),
        ("-ar", OPENS, "ar"),
        ("-ja", OPENS, "ja"),
    ] {
        pc.save(SettingsFile {
            language: Some(language.into()),
            ..mirror()
        });
        let mut shared = shared();
        shared.deck = Arc::new(eternal_host::deck::Deck::sample());
        live(&shared, wifi());
        let (mut home, _commands) = window(&shared, size, 2.0);
        let _ = std::fs::remove_file(pc.dir.join(eternal_host::agents::RECORD));
        shared.agents.open(&pc.dir, "review".into());
        let picture = |home: &mut Harness<'_, AnalyzerApp>, step: &str| {
            home.run_steps(6);
            let image = home.render().unwrap();
            image
                .save(out.join(format!("agents-{step}{name}.png")))
                .unwrap();
        };
        let tr = |text| {
            let shown = eternal_host::i18n::tr(text);
            eternal_host::i18n::logical(shown).unwrap_or(shown)
        };
        home.get_by_role_and_label(Role::Button, tr("Settings"))
            .click();
        picture(&mut home, "0-settings");
        home.get_by_role_and_label(Role::Button, tr("Open")).click();
        picture(&mut home, "1-off");
        shared.agents.attach(|| {});
        assert!(shared.agents.set_on(true));
        picture(&mut home, "2-on");
        let more = tr("More agents");
        home.get_by_role_and_label(Role::Button, more).click();
        home.run_steps(6);
        home.get_by_label(tr("Another agent")).scroll_to_me();
        picture(&mut home, "2-more");
        home.get_by_role_and_label(Role::Button, more).click();
        home.run_steps(6);
        shared.agents.connected(Agent::Claude, "key");
        picture(&mut home, "3-connected");
        for fit in ["whole_picture", "fill"] {
            let mut asked = Asked::new(&shared, "change_screen", json!({"picture_fit": fit}));
            home.run_steps(6);
            asked.answer().unwrap().unwrap();
        }
        let mut found = Asked::new(&shared, "get_buttons", json!({}));
        let page = loop {
            home.run_steps(1);
            if let Some(answer) = found.answer() {
                break answer.unwrap()["pages"][0].clone();
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let buttons = page["buttons"].as_array().unwrap();
        let button = |at: usize| buttons[at]["id"].clone();
        let done = |home: &mut Harness<'_, AnalyzerApp>, tool: &str, wanted| {
            let mut asked = Asked::new(&shared, tool, wanted);
            for _ in 0..400 {
                home.run_steps(1);
                std::thread::sleep(Duration::from_millis(5));
                if let Some(answer) = asked.answer() {
                    answer.unwrap();
                    break;
                }
            }
        };
        for (tool, wanted) in [
            (
                "move_button",
                json!({"buttons": [button(3), button(4)], "page": page["page"], "position": 1}),
            ),
            (
                "change_button",
                json!({"button": button(3), "name": "Research"}),
            ),
            ("remove_button", json!({"buttons": [button(2)]})),
        ] {
            done(&mut home, tool, wanted);
        }
        home.get_by_label(tr("What they changed")).scroll_to_me();
        picture(&mut home, "4-changed");
        // Set but not showing, one the person changed, and one undone.
        let mut asked = Asked::new(&shared, "undo_change", json!({}));
        home.run_steps(6);
        asked.answer().unwrap().unwrap();
        for mode in ["graphics_tablet", "second_screen"] {
            let _asked = Asked::new(&shared, "change_screen", json!({"mode": mode}));
            home.run_steps(4);
            restarted();
            *shared.vdd_status.lock() = VddStatus::Failed;
            home.run_steps(4);
        }
        home.get_by_label(tr("What they changed")).scroll_to_me();
        picture(&mut home, "5-not-showing");
        // More changes than fit, and one agent without its entry.
        for name in ["Music", "Radio", "Songs", "Quiet", "Loud"] {
            let wanted = json!({"button": button(3), "name": name});
            done(&mut home, "change_button", wanted);
        }
        shared.agents.connected(Agent::Cursor, "another key");
        home.get_by_role_and_label(Role::Button, tr("Back")).click();
        home.run_steps(6);
        home.get_by_role_and_label(Role::Button, tr("Open")).click();
        for _ in 0..40 {
            home.run_steps(1);
            std::thread::sleep(Duration::from_millis(5));
        }
        home.get_by_label("Cursor").scroll_to_me();
        picture(&mut home, "6-entry-gone");
        let show_more = tr("Show more");
        home.get_by_role_and_label(Role::Button, show_more)
            .scroll_to_me();
        home.run_steps(6);
        home.get_by_role_and_label(Role::Button, show_more).click();
        home.run_steps(20);
        home.get_by_label(tr("Older changes")).scroll_to_me();
        picture(&mut home, "7-older");
        shared.agents.set_on(false);
        pc.afresh();
    }
    std::fs::remove_dir_all(&pc.dir).unwrap();
}

/// Every state at the default size, the smallest and twice the scale, and
/// the two movements frame by frame, for review.
/// `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test gui_home -- --ignored`
const TOUR_SIDE: &str = "Drag the iPad to the side it sits on";
const TOUR_WINDOW: &str = "Now drag this window onto your iPad";
const TOUR_THERE: &str = "There it is. Any window can do that";
const TOUR_HELP: &str = "Something wrong one day? Click Help";
const TOUR_FIXES: &str = "\"Fix a problem\" looks for the cause and repairs what it can";
const TOUR_OFFER: &str = "Two things to try on this PC?";

/// A new install, with an iPad right of its screen.
fn new_install(pc: &Pc) -> SharedControl {
    pc.save(SettingsFile {
        ask_start_on_boot: true,
        tour_due: true,
        ..second_screen()
    });
    let shared = shared();
    let mut ipad = pc_screen(1920, 1210, 834);
    ipad.ipad = true;
    let screens = vec![pc_screen(0, 1920, 1080), ipad];
    shared.desk.seen(0, screens, Some(IPAD_ID));
    live(&shared, wifi());
    shared
}

/// The window's corner is there on the desktop.
fn stands_at(home: &mut Harness<'_, AnalyzerApp>, left: f32) {
    let root = home
        .input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default();
    root.outer_rect = Some(egui::Rect::from_min_size(egui::pos2(left, 80.0), OPENS));
    home.run_steps(2);
}

fn seconds(home: &mut Harness<'_, AnalyzerApp>, seconds: usize) {
    home.run_steps(seconds * 4);
}

/// Where "Next" sends the window.
fn sent_by_next(home: &mut Harness<'_, AnalyzerApp>) -> Option<egui::Pos2> {
    home.get_by_role_and_label(Role::Button, "Next").click();
    let mut to = None;
    for _ in 0..4 {
        home.run_steps(1);
        let output = &home.output().viewport_output[&egui::ViewportId::ROOT];
        to = to.or(output.commands.iter().find_map(|command| match command {
            egui::ViewportCommand::OuterPosition(at) => Some(*at),
            _ => None,
        }));
    }
    to
}

fn the_short_tour_is_done_in_the_window(pc: &Pc, results: &mut SnapshotResults) {
    let shared = new_install(pc);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    home.run_steps(2);
    assert!(!shows(&home, TOUR_SIDE), "the iPad may have one of its own");
    seconds(&mut home, 4);
    assert!(shows(&home, TOUR_SIDE) && shows(&home, "1 of 3"));
    assert!(!shows(&home, START_QUESTION), "one thing at a time");
    assert!(!pc.saved().tour_due, "it comes once");
    snapshot(&mut home, "home-tour-side");

    home.get_by_role_and_label(Role::Slider, SIDE).focus();
    // Then the arrow keys are its own.
    home.run_steps(2);
    home.key_press(Key::ArrowLeft);
    home.run_steps(1);
    assert!(shows(&home, TOUR_SIDE), "the iPad gets there first");
    home.run_steps(4);
    assert_eq!(shared.desk.side(IPAD_ID), Side::Left);

    stands_at(&mut home, 300.0);
    assert!(shows(&home, TOUR_WINDOW) && shows(&home, "2 of 3"));
    snapshot(&mut home, "home-tour-window");
    // A little of it isn't there yet.
    stands_at(&mut home, 1300.0);
    assert!(shows(&home, TOUR_WINDOW));
    stands_at(&mut home, 1700.0);
    assert!(shows(&home, TOUR_THERE));
    snapshot(&mut home, "home-tour-there");
    let to = sent_by_next(&mut home);
    assert_eq!(to, Some(egui::pos2(300.0, 80.0)), "back to its place");

    assert!(shows(&home, TOUR_HELP) && shows(&home, "3 of 3"));
    snapshot(&mut home, "home-tour-help");
    press(&mut home, "Help");
    assert!(shows(&home, TOUR_FIXES));
    snapshot(&mut home, "home-tour-help-open");
    press(&mut home, "Done");
    assert!(shows(&home, "That's all. Help can show you this again"));
    seconds(&mut home, 5);
    assert!(!shows(&home, "That's all. Help can show you this again"));
    assert!(shows(&home, START_QUESTION));

    // Again from Help. Escape skips it.
    press(&mut home, "Help");
    press(&mut home, "Show the short tour");
    assert!(shows(&home, TOUR_SIDE));
    home.key_press(Key::Escape);
    home.run_steps(4);
    assert!(!shows(&home, TOUR_SIDE));
    assert!(shows(&home, "OK. It stays in Help if you want it later"));
    results.extend_harness(&mut home);

    // Mirror has nothing to drag.
    pc.save(SettingsFile {
        tour_due: true,
        ..mirror()
    });
    let shared = self::shared();
    live(&shared, wifi());
    let (mut home, _commands) = window(&shared, SMALLEST, 1.0);
    seconds(&mut home, 5);
    assert!(shows(&home, TOUR_HELP) && shows(&home, "1 of 1"));
    press(&mut home, "Skip");
    assert!(!shows(&home, TOUR_HELP));
    results.extend_harness(&mut home);

    // Asked for before an iPad is there, it comes with the picture.
    pc.afresh();
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    press(&mut home, "Help");
    press(&mut home, "Show the short tour");
    assert!(shows(
        &home,
        "It comes once your iPhone or iPad shows a picture"
    ));
    live(&shared, wifi());
    seconds(&mut home, 6);
    assert!(shows(&home, TOUR_SIDE));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// Never two at once: the iPad's goes first, and this one is only offered.
fn the_tour_waits_for_the_ipads_own(pc: &Pc, results: &mut SnapshotResults) {
    let shared = new_install(pc);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    ipad.tap(SCREEN_TOUR, TOUR_ON);
    seconds(&mut home, 12);
    assert_eq!(ipad.hears().busy, 0);
    for hidden in [TOUR_SIDE, TOUR_OFFER, START_QUESTION] {
        assert!(!shows(&home, hidden), "{hidden}");
    }
    ipad.tap(SCREEN_TOUR, TOUR_DONE);
    home.run_steps(2);
    assert!(!shows(&home, TOUR_OFFER), "a moment to look up");
    seconds(&mut home, 2);
    assert!(shows(&home, TOUR_OFFER));
    snapshot(&mut home, "home-tour-offer");
    press(&mut home, "Show me");
    assert!(shows(&home, TOUR_WINDOW) && shows(&home, "1 of 2"));
    // Asked for again on the iPad, that one is on.
    ipad.tap(SCREEN_TOUR, TOUR_ON);
    seconds(&mut home, 1);
    assert!(!shows(&home, TOUR_WINDOW));
    ipad.tap(SCREEN_TOUR, TOUR_DONE);
    seconds(&mut home, 6);
    assert!(!shows(&home, TOUR_OFFER), "it is offered once");
    results.extend_harness(&mut home);

    // The iPad's begins late, when this one is on by itself already.
    let shared = new_install(pc);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    seconds(&mut home, 6);
    assert!(shows(&home, TOUR_SIDE));
    ipad.tap(SCREEN_TOUR, TOUR_ON);
    seconds(&mut home, 1);
    assert!(!shows(&home, TOUR_SIDE));
    ipad.tap(SCREEN_TOUR, TOUR_DONE);
    seconds(&mut home, 3);
    assert!(shows(&home, TOUR_OFFER), "the rest of it isn't lost");
    results.extend_harness(&mut home);

    let shared = new_install(pc);
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    ipad.tap(SCREEN_TOUR, TOUR_DONE);
    seconds(&mut home, 3);
    press(&mut home, "No thanks");
    assert!(shows(&home, "OK. It stays in Help if you want it later"));
    seconds(&mut home, 6);
    assert!(!shows(&home, TOUR_OFFER) && !shows(&home, TOUR_SIDE));
    assert!(shows(&home, START_QUESTION));
    results.extend_harness(&mut home);
    pc.afresh();
}

/// Nothing glides there, so its words are never cut off at the window's edge
/// on the way.
fn with_less_motion_the_tour_is_in_place_at_once(pc: &Pc) {
    std::env::set_var("ETERNAL_REDUCED_MOTION", "1");
    let shared = new_install(pc);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    std::env::remove_var("ETERNAL_REDUCED_MOTION");
    seconds(&mut home, 5);
    press(&mut home, "Already correct");
    stands_at(&mut home, 300.0);
    stands_at(&mut home, 1700.0);
    home.get_by_role_and_label(Role::Button, "Next").click();
    let mut seen = 0;
    for _ in 0..4 {
        home.run_steps(1);
        if shows(&home, TOUR_HELP) {
            let skip = home.get_by_role_and_label(Role::Button, "Skip").rect();
            assert!(skip.right() < OPENS.x - 12.0, "{skip:?}");
            seen += 1;
        }
    }
    assert!(seen > 0);
    pc.afresh();
}

/// It goes away without a word, and doesn't come back by itself.
fn what_comes_in_between_ends_the_tour(pc: &Pc) {
    type Comes = fn(&SharedControl, &mut Harness<'_, AnalyzerApp>);
    let between: [(&str, Comes); 4] = [
        ("the connection goes", |shared, home| {
            shared.disconnect_ipad();
            seconds(home, 1);
            live(shared, wifi());
        }),
        ("another mode", |_, home| {
            home.get_by_label("Mirror").click();
            seconds(home, 1);
            home.get_by_label("Second screen").click();
        }),
        ("the second screen fails", |shared, home| {
            *shared.vdd_status.lock() = VddStatus::Failed;
            seconds(home, 1);
            *shared.vdd_status.lock() = VddStatus::Active;
        }),
        ("another window of the app", |_, home| {
            press(home, "Help");
            press(home, "Send feedback");
            home.key_press(Key::Escape);
        }),
    ];
    for (what, comes) in between {
        let shared = new_install(pc);
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        seconds(&mut home, 5);
        assert!(shows(&home, TOUR_SIDE), "{what}");
        comes(&shared, &mut home);
        for _ in 0..8 {
            seconds(&mut home, 1);
            for gone in [
                TOUR_SIDE,
                TOUR_OFFER,
                "That's all. Help can show you this again",
            ] {
                assert!(!shows(&home, gone), "{what}: {gone}");
            }
        }
        restarted();
    }
    pc.afresh();
}

/// The iPad goes back to its side, and the tour goes on.
fn escape_lets_go_before_it_skips_the_tour(pc: &Pc) {
    let shared = new_install(pc);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    seconds(&mut home, 5);
    let from = home
        .get_by_role_and_label(Role::Slider, SIDE)
        .rect()
        .center();
    let left = egui::pos2(OPENS.x - from.x, from.y);
    home.drag_at(from);
    home.run_steps(1);
    for at in [from - vec2(40.0, 0.0), left] {
        home.hover_at(at);
        home.run_steps(1);
    }
    home.key_press(Key::Escape);
    home.run_steps(2);
    home.drop_at(left);
    home.run_steps(4);
    assert_eq!(shared.desk.side(IPAD_ID), Side::Right);
    assert!(shows(&home, TOUR_SIDE), "the drag ends, not the tour");
    // Whoever types a name on this page leaves the field with it.
    // Meanwhile the tour is out of its way.
    type_name(&mut home, "DESK-PC", "Main PC");
    assert!(!shows(&home, TOUR_SIDE));
    home.key_press(Key::Escape);
    home.run_steps(4);
    assert!(!shows(&home, NAME));
    assert!(shows(&home, TOUR_SIDE), "the field is left, not the tour");
    home.key_press(Key::Escape);
    home.run_steps(2);
    assert!(!shows(&home, TOUR_SIDE));
    pc.afresh();
}

/// Never both, also when Help asks for this one.
fn help_brings_the_tour_after_the_ipads(pc: &Pc) {
    let after = "It comes after the tour on your iPad";
    for end in [TOUR_DONE, TOUR_BROKEN_OFF] {
        let shared = new_install(pc);
        let mut ipad = Tapper::new(&shared, IPAD_ID);
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        ipad.tap(SCREEN_TOUR, TOUR_ON);
        seconds(&mut home, 2);
        press(&mut home, "Help");
        press(&mut home, "Show the short tour");
        assert!(shows(&home, after));
        seconds(&mut home, 8);
        assert!(!shows(&home, after) && !shows(&home, TOUR_SIDE));
        ipad.tap(SCREEN_TOUR, end);
        seconds(&mut home, 1);
        assert!(shows(&home, TOUR_SIDE) && shows(&home, "1 of 3"));
        // Said late or twice, it is about the one that is over.
        ipad.tap(SCREEN_TOUR, end);
        seconds(&mut home, 1);
        assert!(shows(&home, TOUR_SIDE));
    }
    // The iPad has shown its own before, and shows it again.
    pc.save(SettingsFile {
        tour_due: false,
        ..pc.saved()
    });
    let shared = shared();
    live(&shared, wifi());
    let mut ipad = Tapper::new(&shared, IPAD_ID);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    ipad.tap(SCREEN_TOUR, TOUR_ON);
    seconds(&mut home, 1);
    press(&mut home, "Help");
    press(&mut home, "Show the short tour");
    assert!(shows(&home, after) && !shows(&home, TOUR_SIDE));
    pc.afresh();
}

/// One that shows only its buttons has no side, and no window goes there.
fn the_tour_waits_for_a_device_with_a_screen(pc: &Pc) {
    let shared = new_install(pc);
    shared.disconnect_ipad();
    let buttons = hello_with(13, TOKEN, FEATURE_DECK | FEATURE_ONLY_DECK);
    connect_with(&shared, wifi(), Duration::ZERO, buttons);
    picture(&shared, wifi());
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    seconds(&mut home, 12);
    assert!(!shows(&home, TOUR_SIDE));
    press(&mut home, "Help");
    press(&mut home, "Show the short tour");
    seconds(&mut home, 5);
    assert!(!shows(&home, TOUR_SIDE));
    assert!(pc.saved().tour_due, "it is still to come");

    shared.disconnect_ipad();
    seconds(&mut home, 1);
    live(&shared, wifi());
    seconds(&mut home, 6);
    assert!(shows(&home, TOUR_SIDE));
    pc.afresh();
}

/// Its last word can be lost with the connection. The same iPad is back in a
/// new one at once, and no pass sees it gone.
fn the_ipads_tour_ends_with_its_connection(pc: &Pc) {
    for asked in [false, true] {
        let shared = new_install(pc);
        let mut ipad = Tapper::new(&shared, IPAD_ID);
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        ipad.tap(SCREEN_TOUR, TOUR_ON);
        seconds(&mut home, 2);
        if asked {
            press(&mut home, "Help");
            press(&mut home, "Show the short tour");
        }
        let again = shared.session.lock().handle_control(
            wifi(),
            0,
            hello(77, TOKEN),
            &Fixture(&shared),
            Instant::now(),
        );
        assert!(again.new_target.is_some());
        picture(&shared, wifi());
        seconds(&mut home, 8);
        assert_eq!(shows(&home, START_QUESTION), !asked);
        assert_eq!(shows(&home, TOUR_SIDE), asked);
    }
    pc.afresh();
}

/// The monitor it came from was switched off, and the iPad moved up.
fn the_window_stays_when_its_place_is_gone(pc: &Pc) {
    let shared = new_install(pc);
    let ipad = |left| {
        let mut screen = pc_screen(left, 1210, 834);
        screen.ipad = true;
        screen
    };
    let main = pc_screen(0, 1920, 1080);
    let two = vec![main, pc_screen(1920, 1920, 1080), ipad(3840)];
    shared.desk.seen(0, two, Some(IPAD_ID));
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    seconds(&mut home, 5);
    press(&mut home, "Already correct");
    stands_at(&mut home, 2500.0);
    stands_at(&mut home, 4000.0);
    shared.desk.seen(0, vec![main, ipad(1920)], Some(IPAD_ID));
    stands_at(&mut home, 2100.0);
    assert!(shows(&home, TOUR_THERE));
    assert_eq!(sent_by_next(&mut home), None);
    assert!(shows(&home, TOUR_HELP), "and the tour goes on there");
    pc.afresh();
}

/// "Disconnect" is below the cards. It doesn't move up under a pointer that
/// has just clicked one away.
fn an_answered_card_leaves_nothing_under_the_pointer(pc: &Pc) {
    let disconnect = |home: &Harness<'_, AnalyzerApp>| {
        home.get_by_role_and_label(Role::Button, "Disconnect")
            .rect()
    };
    for size in [OPENS, SMALLEST] {
        for (answer, moves) in [
            ("Show me", true),
            ("Show me", false),
            ("No thanks", true),
            ("Not now", true),
            ("Not now", false),
        ] {
            let what = format!("{answer} at {size:?}, the pointer moves: {moves}");
            let shared = new_install(pc);
            if answer == "Not now" {
                pc.save(SettingsFile {
                    tour_due: false,
                    ..pc.saved()
                });
            }
            let (mut home, _commands) = window(&shared, size, 1.0);
            Tapper::new(&shared, IPAD_ID).tap(SCREEN_TOUR, TOUR_DONE);
            seconds(&mut home, 4);
            let before = disconnect(&home);
            let at = home.get_by_role_and_label(Role::Button, answer).rect();
            home.get_by_role_and_label(Role::Button, answer).click();
            home.run_steps(3);
            assert!(home.query_by_label(answer).is_none(), "{what}");
            assert_eq!(disconnect(&home), before, "{what}: it stays");
            if moves {
                home.hover_at(at.center() - vec2(30.0, 0.0));
                home.run_steps(3);
            } else {
                seconds(&mut home, 2);
            }
            assert!(disconnect(&home).top() < before.top() - 40.0, "{what}");
        }
    }
    // Nothing is under the pointer where a key did it.
    let shared = new_install(pc);
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    Tapper::new(&shared, IPAD_ID).tap(SCREEN_TOUR, TOUR_DONE);
    seconds(&mut home, 4);
    let before = disconnect(&home);
    home.get_by_role_and_label(Role::Button, "Show me").focus();
    home.run_steps(1);
    home.key_press(Key::Enter);
    home.run_steps(2);
    assert!(disconnect(&home).top() < before.top() - 40.0);
    pc.afresh();
}

#[test]
#[ignore = "writes review images; run explicitly"]
fn review_home() {
    let out = PathBuf::from(
        std::env::var("EM_UI_REVIEW_DIR").unwrap_or_else(|_| "/tmp/eternal-ui-review".into()),
    );
    let pc = Pc::new();
    type State = (&'static str, fn() -> SettingsFile, fn(&SharedControl));
    let known: fn() -> SettingsFile = || known_ipad(second_screen());
    let states: [State; 9] = [
        ("first", second_screen, |_| {}),
        ("pairing", second_screen, |shared| ask(shared)),
        ("starting", second_screen, |shared| {
            connect(shared, wifi(), Duration::ZERO)
        }),
        ("second", known, |shared| live(shared, wifi())),
        (
            "question",
            || SettingsFile {
                ask_start_on_boot: true,
                ..second_screen()
            },
            |shared| live(shared, wifi()),
        ),
        ("mirror", mirror, |shared| live(shared, cable())),
        (
            "tablet",
            || SettingsFile {
                tablet_mode: true,
                ..mirror()
            },
            |shared| live(shared, cable()),
        ),
        ("second-failed", second_screen, |shared| {
            live(shared, wifi());
            *shared.vdd_status.lock() = VddStatus::Failed;
        }),
        ("back", known, |_| {}),
    ];
    for (folder, size, scale) in [
        ("default", OPENS, 1.0),
        ("smallest", SMALLEST, 1.0),
        ("default-2x", OPENS, 2.0),
    ] {
        std::fs::create_dir_all(out.join(folder)).unwrap();
        for (name, settings, arrive) in states {
            pc.save(settings());
            let shared = shared();
            shared
                .tablet_requested
                .store(settings().tablet_mode, std::sync::atomic::Ordering::SeqCst);
            let (mut home, _commands) = window(&shared, size, scale);
            arrive(&shared);
            home.run_steps(12);
            save(&mut home, &out.join(folder).join(format!("{name}.png")));
        }
    }

    // The code turns into the iPad, at 30 frames a second.
    let mut film = Film::new(out.join("frames-connect"));
    pc.save(second_screen());
    let shared = shared();
    let (mut home, _commands) = window_at(&shared, OPENS, 1.0, 1.0 / 30.0);
    home.run_steps(20);
    film.shoot(&mut home, 15);
    connect(&shared, wifi(), Duration::ZERO);
    film.shoot(&mut home, 24);
    picture(&shared, wifi());
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    film.shoot(&mut home, 30);

    let mut film = Film::new(out.join("frames-drag"));
    film.shoot(&mut home, 8);
    let from = home
        .get_by_role_and_label(Role::Slider, SIDE)
        .rect()
        .center();
    let to = egui::pos2(OPENS.x - from.x, from.y);
    home.drag_at(from);
    for step in 0..=24 {
        let part = step as f32 / 24.0;
        let eased = part * part * (3.0 - 2.0 * part);
        home.hover_at(from.lerp(to, eased));
        film.shoot(&mut home, 1);
    }
    home.drop_at(to);
    film.shoot(&mut home, 16);
    std::fs::remove_dir_all(&pc.dir).unwrap();
}

/// Connected, or waited for after it left.
fn an_iphone_is_never_called_an_ipad(pc: &Pc) {
    pc.save(known_ipad(mirror()));
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Connect another device"));
    let ControlMessage::Hello2(ipad) = hello(13, TOKEN) else {
        unreachable!()
    };
    let iphone = ControlMessage::Hello2(Hello2 {
        device_name: "iPhone".into(),
        device_id: 8,
        ..ipad
    });
    let actions =
        shared
            .session
            .lock()
            .handle_control(wifi(), 0, iphone, &Fixture(&shared), Instant::now());
    assert!(actions.new_target.is_some());
    picture(&shared, wifi());
    home.run_steps(4);
    assert!(shows(&home, "Sound on iPhone"));

    shared.disconnect_ipad();
    drop(home);
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Connect another device"));
    press(&mut home, "Settings");
    assert!(shows(&home, "Your devices"));
    // Only the way to the Beta app names both.
    let mut named = home.query_all_by_label_contains("iPad");
    assert!(named.all(|node| {
        let node = node.accesskit_node();
        let name = node.label().or_else(|| node.value());
        name.as_deref() == Some("On your iPhone or iPad")
    }));
    pc.afresh();
}

/// The page the window opened with the last click.
fn opened(home: &mut Harness<'_, AnalyzerApp>) -> Option<String> {
    (0..4).find_map(|_| {
        home.step();
        let commands = &home.output().platform_output.commands;
        commands.iter().find_map(|command| match command {
            egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
            _ => None,
        })
    })
}

/// Until it knows which one it is.
fn the_window_waits_for_an_iphone_or_an_ipad(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Your iPhone or iPad goes here"));
    assert!(shows(&home, "Ready for your iPhone or iPad"));
    snapshot(&mut home, "home-either");
    press(&mut home, "Settings");
    assert!(shows(&home, "Your devices"));
    press(&mut home, "Back");
    live(&shared, wifi());
    home.run_steps(4);
    assert!(shows(&home, "Sound on iPad") && shows(&home, "iPad settings"));
    results.extend_harness(&mut home);

    // A name of its own says neither, but the screen does. It is still known
    // while the device is away.
    for (nonce, (width, height), sound, settings) in [
        (14, (1210, 834), "Sound on iPad", "iPad settings"),
        (15, (402, 874), "Sound on iPhone", "iPhone settings"),
    ] {
        pc.save(mirror());
        let shared = self::shared();
        let ControlMessage::Hello2(ipad) = hello(nonce, TOKEN) else {
            unreachable!()
        };
        let named = ControlMessage::Hello2(Hello2 {
            device_name: "Sketchpad".into(),
            screen_pt_w: width,
            screen_pt_h: height,
            ..ipad
        });
        let actions = shared.session.lock().handle_control(
            wifi(),
            0,
            named,
            &Fixture(&shared),
            Instant::now(),
        );
        assert!(actions.new_target.is_some());
        picture(&shared, wifi());
        let (home, _commands) = window(&shared, OPENS, 1.0);
        assert!(shows(&home, sound) && shows(&home, settings));
        let mut either = home.query_all_by_label_contains("iPhone or iPad");
        assert!(either.next().is_none());
        drop(either);
        drop(home);

        let (home, _commands) = window(&self::shared(), OPENS, 1.0);
        assert!(shows(&home, settings));
        assert!(!shows(&home, "iPhone or iPad settings"));
    }
    pc.afresh();
}

fn known_ipad(settings: SettingsFile) -> SettingsFile {
    SettingsFile {
        last_ipad: Some(KnownIpad {
            id: 7,
            name: IPAD.into(),
            ..Default::default()
        }),
        ..settings
    }
}

fn save(home: &mut Harness<'_, AnalyzerApp>, path: &Path) {
    home.render().expect("render").save(path).unwrap();
}

struct Film {
    folder: PathBuf,
    frame: usize,
}

impl Film {
    fn new(folder: PathBuf) -> Self {
        std::fs::create_dir_all(&folder).unwrap();
        Self { folder, frame: 0 }
    }

    fn shoot(&mut self, home: &mut Harness<'_, AnalyzerApp>, frames: usize) {
        for _ in 0..frames {
            home.run_steps(1);
            save(home, &self.folder.join(format!("{:03}.png", self.frame)));
            self.frame += 1;
        }
    }
}

const RENAME: &str = "Rename this PC";
const NAME: &str = "Name of this PC";

/// A picture for whoever asks for one with `EM_PICTURES`, a folder.
fn pictured(home: &mut Harness<'_, AnalyzerApp>, name: &str) {
    if let Some(folder) = std::env::var_os("EM_PICTURES") {
        save(home, &PathBuf::from(folder).join(format!("{name}.png")));
    }
}

/// The pencil is there, and says which name it changes.
fn pencil(home: &Harness<'_, AnalyzerApp>, name: &str) {
    let pencil = home.get_by_role_and_label(Role::Button, RENAME);
    let said = pencil.accesskit_node().data().description();
    assert_eq!(said, Some(name));
}

fn tap_this_pc(home: &Harness<'_, AnalyzerApp>) -> String {
    let card = home.get_by_label("Tap this PC");
    card.accesskit_node().data().description().unwrap().into()
}

/// The box with this PC's name is open, and `typed` replaces it.
fn type_name(home: &mut Harness<'_, AnalyzerApp>, was: &str, typed: &str) {
    pencil(home, was);
    press(home, RENAME);
    let field = home.get_by_role_and_label(Role::TextInput, NAME);
    assert!(field.is_focused(), "ready to type");
    field.type_text(typed);
    home.run_steps(4);
}

/// The pencil at the PC's name, also the first time, and nothing to answer
/// in between.
fn the_pc_gets_the_name_its_user_gives_it(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    pencil(&home, "DESK-PC");
    assert_eq!(tap_this_pc(&home), "Tap DESK-PC on your iPhone or iPad.");
    press(&mut home, RENAME);
    assert!(shows(
        &home,
        "Devices on your network can see this name. Windows keeps its own."
    ));
    snapshot(&mut home, "home-name-box");

    // The first key replaces what was there; Escape leaves it alone.
    home.get_by_role_and_label(Role::TextInput, NAME)
        .type_text("Oops");
    home.run_steps(2);
    home.key_press(Key::Escape);
    home.run_steps(4);
    assert!(!shows(&home, NAME));
    assert_eq!(shared.computer.shown(), "DESK-PC");
    let back = home.get_by_role_and_label(Role::Button, RENAME);
    assert!(back.is_focused(), "the pencil has the keyboard again");

    // Another PC has that name already.
    shared.computer.set_test_nearby(&["Main PC"]);
    type_name(&mut home, "DESK-PC", "main pc");
    let warning = "Another PC near you has this name too. A different one is easier to tell apart.";
    assert!(shows(&home, warning));
    snapshot(&mut home, "home-name-twin");
    home.key_press(Key::Escape);
    home.run_steps(4);

    // At the longest it can be, the field takes no more and says so.
    let long = "The big gaming PC in the room up the stairs";
    type_name(&mut home, "DESK-PC", long);
    assert!(shows(&home, "It can't be longer than this."));
    let field = home.get_by_role_and_label(Role::TextInput, NAME);
    assert_eq!(field.value().as_deref(), Some(&long[..40]));
    snapshot(&mut home, "home-name-full");
    home.key_press(Key::Escape);
    home.run_steps(4);

    type_name(&mut home, "DESK-PC", "main pc");
    home.key_press(Key::Enter);
    home.run_steps(4);
    assert_eq!(
        shared.computer.shown(),
        "main pc",
        "still the user's choice"
    );
    assert_eq!(pc.saved().computer_name.as_deref(), Some("main pc"));

    type_name(&mut home, "main pc", "  Brother's   PC ");
    press(&mut home, "Save");
    assert_eq!(shared.computer.shown(), "Brother's PC");
    assert_eq!(pc.saved().computer_name.as_deref(), Some("Brother's PC"));
    assert_eq!(
        tap_this_pc(&home),
        "Tap Brother's PC on your iPhone or iPad."
    );
    snapshot(&mut home, "home-named");
    results.extend_harness(&mut home);

    // A name that can't be saved says so and stays in the box. It goes there
    // as soon as it can.
    let folder = pc.dir.join("EternalMonitor");
    let writes = |mode| {
        let mode = std::os::unix::fs::PermissionsExt::from_mode(mode);
        std::fs::set_permissions(&folder, mode).unwrap();
    };
    let lost = "This change couldn't be saved. It is gone when EternalMonitor starts again.";
    writes(0o500);
    type_name(&mut home, "Brother's PC", "Studio");
    press(&mut home, "Save");
    let box_is_open = |home: &Harness<'_, AnalyzerApp>| {
        let field = home.query_by_role_and_label(Role::TextInput, NAME);
        field.is_some()
    };
    let (said, field) = (shows(&home, lost), box_is_open(&home));
    writes(0o700);
    assert!(said && field);
    let saved = pc.saved().computer_name;
    assert_eq!(saved.as_deref(), Some("Brother's PC"), "not yet");
    pictured(&mut home, "home-name-not-saved");
    press(&mut home, "Save");
    assert!(!shows(&home, lost) && !box_is_open(&home));
    assert_eq!(pc.saved().computer_name.as_deref(), Some("Studio"));
    type_name(&mut home, "Studio", "Brother's PC");
    press(&mut home, "Save");
    home.run_steps(20);

    // The next launch knows it, and an empty one goes back.
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, SMALLEST, 1.0);
    pencil(&home, "Brother's PC");
    press(&mut home, RENAME);
    home.key_press(Key::Backspace);
    home.run_steps(4);
    assert!(shows(&home, "Leave it empty to use the suggested name."));
    press(&mut home, "Save");
    assert_eq!(shared.computer.shown(), "DESK-PC");
    assert_eq!(pc.saved().computer_name, None);
    results.extend_harness(&mut home);
    pc.afresh();
}

/// Arabic, an emoji, and a name too long for its place.
fn a_name_in_another_script_is_drawn(pc: &Pc, results: &mut SnapshotResults) {
    for (name, picture) in [
        ("حاسوب سامي 2 \u{1F5A5}", "home-name-arabic"),
        ("The big gaming PC in the room upstairs", "home-name-long"),
    ] {
        pc.afresh();
        pc.save(SettingsFile {
            computer_name: Some(name.into()),
            last_ipad: Some(KnownIpad {
                id: IPAD_ID,
                name: IPAD.into(),
                ..Default::default()
            }),
            ..second_screen()
        });
        let shared = shared();
        let (mut home, _commands) = window(&shared, OPENS, 1.0);
        // The whole name, in reading order, for whoever listens.
        pencil(&home, name);
        snapshot(&mut home, picture);
        results.extend_harness(&mut home);
    }
    pc.afresh();
}

/// Whether the switch for streaming is on, and whether it can be used.
fn streaming(home: &Harness<'_, AnalyzerApp>) -> Option<(bool, bool)> {
    let switch = home.query_by_role_and_label(Role::CheckBox, "Streaming")?;
    let node = switch.accesskit_node();
    let on = node.toggled() == Some(egui::accesskit::Toggled::True);
    Some((on, !node.is_disabled()))
}

/// What Stop and Start do in Settings, from the first page. It stands where
/// the stream stands, not where it was clicked.
fn the_switch_stops_and_starts_streaming(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let (mut home, commands) = window(&shared, OPENS, 1.0);
    assert_eq!(streaming(&home), None, "nobody has been here");

    // An iPad connects, and from then on there is something to stop.
    live(&shared, cable());
    home.run_steps(4);
    let click = |home: &mut Harness<'_, AnalyzerApp>| {
        home.get_by_role_and_label(Role::CheckBox, "Streaming")
            .click();
        home.run_steps(1);
    };
    let is = |home: &mut Harness<'_, AnalyzerApp>, status| {
        PIPELINE_STATS.lock().stream_status = Some(status);
        home.run_steps(4);
        streaming(home)
    };
    assert_eq!(streaming(&home), Some((true, true)));
    click(&mut home);
    assert_eq!(commands.try_recv(), Ok(SupervisorCommand::Stop));
    assert_eq!(streaming(&home), Some((true, true)), "it isn't off yet");
    assert_eq!(
        is(&mut home, StreamStatus::Recovering),
        Some((true, true)),
        "it can be stopped while it tries again"
    );
    assert_eq!(
        is(&mut home, StreamStatus::ShuttingDown),
        Some((false, false))
    );

    shared.disconnect_ipad();
    assert_eq!(is(&mut home, StreamStatus::Stopped), Some((false, true)));
    // The way it has always been is still there.
    home.get_by_role_and_label(Role::Button, "Start streaming");
    snapshot(&mut home, "home-switched-off");
    assert!(commands.try_recv().is_err());
    // With the keyboard, as any other.
    home.get_by_role_and_label(Role::CheckBox, "Streaming")
        .focus();
    home.run_steps(1);
    home.key_press(Key::Space);
    home.run_steps(1);
    assert_eq!(
        commands.try_recv(),
        Ok(SupervisorCommand::StartFromHeader {
            restart: false,
            attempt: 0
        })
    );
    assert_eq!(streaming(&home), Some((false, true)), "it isn't on yet");
    assert_eq!(is(&mut home, StreamStatus::Starting), Some((true, false)));
    click(&mut home);
    assert!(commands.try_recv().is_err(), "nothing to ask for meanwhile");
    assert_eq!(is(&mut home, StreamStatus::Running), Some((true, true)));
    results.extend_harness(&mut home);

    // No room for its word: the status keeps its own, and it keeps its name.
    let (home, _commands) = window(&shared, vec2(300.0, 640.0), 1.0);
    assert_eq!(streaming(&home), Some((true, true)));
    assert!(home
        .query_by_role_and_label(Role::Label, "Streaming")
        .is_none());

    // Who used a version that kept no name of the iPad had a stream to stop.
    pc.afresh();
    pc.save(SettingsFile {
        feedback_sessions: 1,
        ..second_screen()
    });
    let (mut home, _commands) = window(&self::shared(), OPENS, 1.0);
    assert_eq!(streaming(&home), Some((true, true)));
    results.extend_harness(&mut home);

    // The first start is about one thing at a time.
    pc.save(first_start());
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert_eq!(streaming(&home), None);
    connect(&shared, cable(), Duration::ZERO);
    home.run_steps(4);
    assert_eq!(streaming(&home), None);
    results.extend_harness(&mut home);
    pc.afresh();
}

fn first_start() -> SettingsFile {
    let mut settings = second_screen();
    settings.start_new_install(true);
    settings
}

fn shows_image(home: &Harness<'_, AnalyzerApp>, name: &str) -> bool {
    home.query_by_role_and_label(Role::Image, name).is_some()
}

fn the_first_start_ends_with_the_first_picture(pc: &Pc, results: &mut SnapshotResults) {
    pc.save(first_start());
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(shows_image(&home, "Code for the app"));
    assert!(
        !shows_image(&home, "QR code"),
        "the two codes never stand together"
    );
    snapshot(&mut home, "home-first-app");
    for (tab, title) in [
        ("Deck", "Your shortcuts, one tap away"),
        ("Draw", "Draw on the iPad and watch this screen."),
        ("Screen", "Turn your iPhone or iPad into a second screen"),
    ] {
        home.get_by_label(tab).click();
        home.run_steps(6);
        assert!(shows(&home, title), "{tab}");
        assert!(shows_image(&home, "Code for the app"));
        assert_eq!(pc.saved().welcome, Welcome::GetApp);
    }
    press(&mut home, "I have it already");
    assert!(shows_image(&home, "QR code"));
    assert!(!shows_image(&home, "Code for the app"));
    assert!(shows(&home, "Now scan this code"));
    assert_eq!(pc.saved().welcome, Welcome::Connect);
    snapshot(&mut home, "home-first-connect");

    assert!(!shows(&home, "Nothing yet?"));
    seconds(&mut home, 46);
    assert!(shows(&home, "Nothing yet?"));
    assert!(shows(&home, "It can't find this PC"));
    shared.ipad_looks.store(true, Ordering::SeqCst);
    home.run_steps(4);
    assert!(shows(&home, "Your iPhone or iPad is looking for this PC"));
    assert!(!shows(&home, "Nothing yet?"), "that is news");

    live(&shared, wifi());
    home.run_steps(4);
    assert!(shows(&home, "You're connected"));
    assert!(!shows(&home, "Skip"), "nothing is left to skip");
    assert_eq!(pc.saved().welcome, Welcome::Over);
    snapshot(&mut home, "home-first-done");
    seconds(&mut home, 7);
    assert!(!shows(&home, "You're connected"));
    assert!(!shows(&home, "Get the app"), "the path is gone");
    results.extend_harness(&mut home);
    pc.afresh();
}

/// Each page that is over by itself has its check mark first.
fn the_first_start_goes_on_by_itself(pc: &Pc) {
    let leaves_the_app = |home: &mut Harness<'_, AnalyzerApp>| {
        home.run_steps(1);
        assert!(shows_image(home, "Code for the app"));
        seconds(home, 2);
        assert!(!shows_image(home, "Code for the app"));
        assert!(shows_image(home, "QR code"));
    };
    pc.save(first_start());
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    shared.ipad_looks.store(true, Ordering::SeqCst);
    leaves_the_app(&mut home);
    assert!(shows(&home, "Your iPhone or iPad is looking for this PC"));
    // Whoever goes back stays there.
    home.get_by_label("Get the app").click();
    seconds(&mut home, 3);
    assert!(shows_image(&home, "Code for the app"));
    // A code to type is there at once.
    ask(&shared);
    home.run_steps(2);
    assert!(!shows_image(&home, "Code for the app"));

    pc.afresh();
    pc.save(first_start());
    let shared = self::shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    PIPELINE_STATS.lock().usb_ipads = 1;
    leaves_the_app(&mut home);
    assert!(shows(&home, "Your iPhone or iPad is plugged in"));

    // Cancelled before the first picture: no code, but a way back.
    shared.cables.plug_in_for_test(7);
    connect(&shared, cable(), Duration::ZERO);
    seconds(&mut home, 1);
    shared.disconnect_ipad();
    seconds(&mut home, 1);
    assert!(!shows_image(&home, "QR code"));
    assert!(!shows(&home, "Now scan this code"));
    press(&mut home, "Connect again");
    seconds(&mut home, 1);
    assert!(shows(&home, "Ready when you are"));
    assert!(!shows(&home, "Now scan this code"));
    assert!(shows(&home, "Skip"));
    // Another one gets the code.
    press(&mut home, "Connect another device");
    assert!(shows_image(&home, "QR code"));
    assert!(
        shows(&home, "Now scan this code") || shows(&home, "Your iPhone or iPad is plugged in")
    );
    pc.afresh();
}

fn the_first_start_can_be_skipped_and_shown_again(pc: &Pc) {
    // Somebody who has used the app before never sees it.
    let shared = shared();
    let (mut home, _commands) = window(&shared, OPENS, 1.0);
    assert!(!shows(&home, "Skip"));
    assert!(shows_image(&home, "QR code"));
    drop(home);

    pc.save(first_start());
    let shared = self::shared();
    (home, _) = window(&shared, OPENS, 1.0);
    press(&mut home, "Skip");
    assert!(!shows(&home, "Skip"));
    assert!(shows_image(&home, "QR code"));
    assert_eq!(pc.saved().welcome, Welcome::Over);

    press(&mut home, "Help");
    press(&mut home, "Show the first start again");
    assert!(shows_image(&home, "Code for the app"));
    assert_eq!(pc.saved().welcome, Welcome::Over, "only for now");
    press(&mut home, "Skip");
    assert!(shows_image(&home, "QR code"));

    live(&shared, wifi());
    home.run_steps(4);
    press(&mut home, "Help");
    assert!(!shows(&home, "Show the first start again"));
    pc.afresh();
}

/// What a camera reads in the window.
fn codes(home: &mut Harness<'_, AnalyzerApp>) -> Vec<String> {
    let picture = home.render().unwrap();
    let (width, height) = picture.dimensions();
    let gray = |x: usize, y: usize| {
        let [r, g, b, _] = picture.get_pixel(x as u32, y as u32).0;
        ((u32::from(r) + u32::from(g) + u32::from(b)) / 3) as u8
    };
    let (width, height) = (width as usize, height as usize);
    rqrr::PreparedImage::prepare_from_greyscale(width, height, gray)
        .detect_grids()
        .iter()
        .map(|code| code.decode().unwrap().1)
        .collect()
}

/// The logo in its middle leaves enough of it, at every scale.
fn a_camera_reads_the_code_for_the_app(pc: &Pc) {
    // The PC's own version decides which one is there first.
    let mut stores = [
        ("App Store", "https://apps.apple.com/app/id6774838098"),
        ("Beta", "https://testflight.apple.com/join/ppc9QfXc"),
    ];
    if env!("CARGO_PKG_VERSION").contains("-beta.") {
        stores.reverse();
    }
    pc.save(first_start());
    for scale in [1.0, 1.5, 2.0] {
        let shared = shared();
        let (mut home, _commands) = window(&shared, OPENS, scale);
        home.run_steps(4);
        assert_eq!(codes(&mut home), [stores[0].1], "at {scale}");
        // Nothing but the code and its words changes.
        let stands = |home: &Harness<'_, AnalyzerApp>| {
            ["Code for the app", "I have it already", "Skip"]
                .map(|name| home.get_by_label(name).rect())
        };
        let before = stands(&home);
        home.get_by_label(&format!("Get the app: {}", stores[1].0))
            .click();
        home.run_steps(4);
        assert_eq!(codes(&mut home), [stores[1].1], "at {scale}");
        assert_eq!(stands(&home), before);
    }
    pc.afresh();
}

/// The first start, to look at: `EM_UI_REVIEW_DIR` says where to.
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_first_start() {
    let folder = std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR");
    let folder = Path::new(&folder);
    let pc = Pc::new();
    for (size, scale, name) in [
        (OPENS, 1.0, ""),
        (SMALLEST, 1.0, "-smallest"),
        (vec2(1280.0, 800.0), 1.0, "-large"),
    ] {
        let at = |step: &str| folder.join(format!("first-{step}{name}.png"));
        pc.save(first_start());
        let shared = shared();
        let (mut home, _commands) = window(&shared, size, scale);
        home.run_steps(4);
        save(&mut home, &at("1-app"));
        home.get_by_label("Get the app: Beta").click();
        home.run_steps(4);
        save(&mut home, &at("1-beta"));
        press(&mut home, "I have it already");
        save(&mut home, &at("2-connect"));
        seconds(&mut home, 46);
        save(&mut home, &at("3-help"));
        shared.ipad_looks.store(true, Ordering::SeqCst);
        home.run_steps(4);
        save(&mut home, &at("4-looks"));
        ask(&shared);
        home.run_steps(8);
        save(&mut home, &at("5-code"));
        connect(&shared, wifi(), Duration::ZERO);
        home.run_steps(4);
        save(&mut home, &at("6-starting"));
        picture(&shared, wifi());
        eternal_host::capture::second_screen::set_test_second_screen(&shared);
        home.run_steps(8);
        save(&mut home, &at("7-done"));
        seconds(&mut home, 7);
        save(&mut home, &at("8-after"));
        pc.afresh();
    }
}

/// The first start as it moves, at 30 frames a second.
#[test]
#[ignore = "writes review images; run explicitly"]
fn film_first_start() {
    let out = std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR");
    let pc = Pc::new();
    let mut film = Film::new(Path::new(&out).join("film-pc"));
    pc.save(first_start());
    let shared = shared();
    let (mut home, _commands) = window_at(&shared, vec2(854.0, 640.0), 1.5, 1.0 / 30.0);
    home.run_steps(20);
    film.shoot(&mut home, 45);
    home.get_by_label("Get the app: Beta").click();
    film.shoot(&mut home, 60);
    shared.ipad_looks.store(true, Ordering::SeqCst);
    film.shoot(&mut home, 105);
    connect(&shared, wifi(), Duration::ZERO);
    film.shoot(&mut home, 24);
    picture(&shared, wifi());
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    film.shoot(&mut home, 225);
    std::fs::remove_dir_all(&pc.dir).unwrap();
}
