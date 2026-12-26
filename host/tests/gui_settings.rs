#![cfg(target_os = "macos")]
//! Settings: the plain choices and Advanced opening under them, and Picture
//! on the iPad's page, driven through AccessKit.

#[path = "support/keyboard.rs"]
mod keyboard;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use eframe::egui::{self, accesskit::Role, vec2, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use eternal_host::control::{
    CaptureTarget, GuiControl, SharedControl, SupervisorCommand, VddStatus,
    CAPTURE_VIRTUAL_SENTINEL, DEFAULT_TARGET_FPS,
};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::pairing::Pairing;
use eternal_host::picture::{Instead, Picture};
use eternal_host::settings::{KnownIpad, SettingsFile};
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{ControlMessage, Hello2, ReceiverReport, StreamConfig};

/// The window as it first opens, and the smallest it gets.
const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];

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

/// Settings of this test's own, and a PC with a stream and no iPad.
fn pc() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("eternal-gui-settings-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("COMPUTERNAME", "DESK-PC");
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.pipeline_running = true;
    stats.capture_resolution = (1920, 1080);
    stats.usb_service_reachable = true;
    *PIPELINE_STATS.lock() = stats;
    dir
}

fn quiet() -> SettingsFile {
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
}

/// The app started with `settings`, at Settings.
fn settings(saved: SettingsFile, size: Vec2) -> (SharedControl, Harness<'static, AnalyzerApp>) {
    settings_at(saved, size, 1.0, 1.0 / 4.0)
}

/// The app started with `settings`, at the page of an iPad that is away.
fn ipad_page(saved: SettingsFile) -> (SharedControl, Harness<'static, AnalyzerApp>) {
    let known = KnownIpad {
        id: 7,
        name: "Test iPad".into(),
        ..Default::default()
    };
    let saved = SettingsFile {
        last_ipad: Some(known),
        ..saved
    };
    let (shared, mut window) = settings(saved, vec2(820.0, 3000.0));
    to_the_ipad(&mut window);
    (shared, window)
}

fn to_the_ipad(window: &mut Harness<'_, AnalyzerApp>) {
    press(window, "Back");
    press(window, "iPad settings");
}

/// As [`settings`], `scale` times as large, each step `dt` seconds after the
/// one before.
fn settings_at(
    saved: SettingsFile,
    size: Vec2,
    scale: f32,
    dt: f32,
) -> (SharedControl, Harness<'static, AnalyzerApp>) {
    saved.save().unwrap();
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    *shared.capture_target.lock() = CaptureTarget::from_setting(saved.capture_display.as_deref());
    let window = window(&shared, size, scale, dt);
    (shared, window)
}

fn window(
    shared: &SharedControl,
    size: Vec2,
    scale: f32,
    dt: f32,
) -> Harness<'static, AnalyzerApp> {
    window_and_commands(shared, size, scale, dt).0
}

/// The window, and what it asks of the stream.
fn window_and_commands(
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
    let mut window = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(scale)
        .with_step_dt(dt)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    window.run_steps(4);
    press(&mut window, "Settings");
    window.run_steps(20);
    (window, commands)
}

/// An iPad with a screen of `refresh_hz` connects by cable, asking for
/// `preferred_fps`.
fn connect(shared: &SharedControl, refresh_hz: u8, preferred_fps: u8) {
    let mut session = shared.session.lock();
    let peer = PeerId::usb(7);
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 12,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: 3,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz,
        device_name: "Test iPad".into(),
        device_id: 7,
        preferred_fps,
        auth_token: TOKEN,
        pairing_code: 0,
    });
    session.handle_control(peer, 0, hello, &Fixture(shared), Instant::now());
    let id = session.session_id().unwrap();
    session.handle_control(
        peer,
        id,
        ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: 1,
            frames_complete: 40,
            frags_received: 990,
            frags_lost: 10,
            decode_fps_x10: 599,
            e2e_latency_ms_x10: 184,
            rtt_ms_x10: 32,
            ..Default::default()
        }),
        &Fixture(shared),
        Instant::now(),
    );
}

fn press(window: &mut Harness<'_, AnalyzerApp>, button: &str) {
    window.get_by_role_and_label(Role::Button, button).click();
    window.run_steps(4);
}

fn fold(window: &mut Harness<'_, AnalyzerApp>) {
    window
        .get_by_role_and_label(Role::Button, "Advanced")
        .click();
    window.run_steps(20);
}

/// The iPad's part of what [`fold`] opens on the other tab.
fn more(window: &mut Harness<'_, AnalyzerApp>) {
    window.get_by_role_and_label(Role::Button, "More").click();
    window.run_steps(20);
}

/// From one page of settings to the other.
fn tab(window: &mut Harness<'_, AnalyzerApp>, name: &str) {
    window.get_by_role_and_label(Role::Tab, name).click();
    window.run_steps(4);
}

/// The names of the tabs, and whether each is the one that shows.
fn tabs(window: &Harness<'_, AnalyzerApp>) -> Vec<(String, bool)> {
    let tabs = window.get_all_by_role(Role::Tab);
    tabs.map(|tab| {
        let node = tab.accesskit_node();
        (node.label().unwrap(), node.is_selected() == Some(true))
    })
    .collect()
}

fn menu(row: &str) -> egui_kittest::kittest::By<'_> {
    egui_kittest::kittest::by().role(Role::ComboBox).label(row)
}

fn pick(window: &mut Harness<'_, AnalyzerApp>, row: &str, option: &str) {
    window.get(menu(row)).scroll_to_me();
    window.run_steps(4);
    window.get(menu(row)).click();
    window.run_steps(4);
    window.get_by_label(option).click();
    window.run_steps(4);
}

fn choose(window: &mut Harness<'_, AnalyzerApp>, picture: &str) {
    window.get_by_role_and_label(Role::Button, picture).click();
    window.run_steps(4);
}

/// The chosen Picture, by its name.
fn chosen(window: &Harness<'_, AnalyzerApp>) -> Vec<&'static str> {
    ["Automatic", "Sharper", "Smoother"]
        .into_iter()
        .filter(|name| {
            let choice = window.get_by_role_and_label(Role::Button, name);
            choice.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        })
        .collect()
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn settings_say_and_do_what_they_are_for() {
    let dir = pc();
    escape_goes_back_one_step_at_a_time();
    each_button_leads_to_what_it_names();
    the_tabs_work_with_the_keyboard();
    every_page_works_without_a_mouse();
    the_plain_choices_come_first_and_the_numbers_stay_folded();
    a_picture_sets_its_two_numbers();
    numbers_of_your_own_are_kept_until_a_picture_is_chosen();
    a_picture_says_what_keeps_the_ipad_from_showing_it();
    the_monitor_to_mirror_can_be_chosen_while_it_is_a_second_screen();
    the_monitor_to_mirror_changes_at_once_while_mirroring();
    advanced_opens_without_moving_the_rows_above();
    a_stream_restart_is_offered_at_the_foot_of_the_window();
    std::fs::remove_dir_all(dir).unwrap();
}

const ON_THE_IPADS: [&str; 5] = [
    "Frame rate limit",
    "Quality limit",
    "Second screen size",
    "Orientation",
    "Mirror this monitor",
];

/// "Settings" is the app's page and "iPad settings" the iPad's, whichever was
/// open last.
fn each_button_leads_to_what_it_names() {
    let of = |ipad: &str, app: bool| vec![(ipad.to_owned(), !app), ("This app".to_owned(), app)];
    let (_, mut window) = ipad_page(quiet());
    assert_eq!(tabs(&window), of("Test iPad", false));
    press(&mut window, "Back");
    press(&mut window, "Settings");
    assert_eq!(tabs(&window), of("Test iPad", true));
    tab(&mut window, "Test iPad");
    assert_eq!(tabs(&window), of("Test iPad", false));
    window.get_by_label("Sharper");
    press(&mut window, "Back");
    press(&mut window, "Settings");
    assert_eq!(tabs(&window), of("Test iPad", true));
    window.get(menu("Language"));
    press(&mut window, "Back");
    press(&mut window, "iPad settings");
    assert_eq!(tabs(&window), of("Test iPad", false));
    // From the pages behind it, back is the app's own again.
    tab(&mut window, "This app");
    press(&mut window, "Open");
    press(&mut window, "Back");
    assert_eq!(tabs(&window), of("Test iPad", true));

    // No iPad was ever here, and what this PC keeps can be chosen.
    let (shared, mut window) = settings(quiet(), vec2(820.0, 3000.0));
    assert_eq!(tabs(&window), of("Your iPad", true));
    tab(&mut window, "Your iPad");
    window.get_by_label("Open EternalMonitor on your iPad to see its settings here");
    more(&mut window);
    pick(&mut window, "Frame rate limit", "90 fps");
    assert_eq!(shared.target_fps.load(Ordering::SeqCst), 90);
}

fn the_tabs_work_with_the_keyboard() {
    use egui::accesskit::Role::{Tab, TabList};
    let (_, mut window) = ipad_page(quiet());
    let chosen = |window: &Harness<'_, AnalyzerApp>| {
        let tabs = tabs(window).into_iter().filter(|(_, chosen)| *chosen);
        tabs.map(|(name, _)| name).collect::<Vec<_>>()
    };
    let has_keyboard = |window: &Harness<'_, AnalyzerApp>, name: &str| {
        let tab = window.get_by_role_and_label(Tab, name);
        tab.accesskit_node().is_focused()
    };
    // What a screen reader is told: two tabs of one list, and which is
    // chosen. A tab is no switch.
    let list = window.get_by_role(TabList);
    let told: Vec<_> = list
        .children_recursive()
        .map(|tab| tab.accesskit_node())
        .filter(|tab| tab.role() == Tab)
        .map(|tab| (tab.position_in_set(), tab.is_selected(), tab.toggled()))
        .collect();
    assert_eq!(
        told,
        [(Some(0), Some(true), None), (Some(1), Some(false), None)]
    );
    assert_eq!(list.accesskit_node().size_of_set(), Some(2));

    window.get_by_role_and_label(Tab, "Test iPad").focus();
    window.run_steps(4);
    for (go, name) in [
        (egui::Key::ArrowRight, "This app"),
        (egui::Key::ArrowLeft, "Test iPad"),
        (egui::Key::Tab, "This app"),
    ] {
        let before = chosen(&window);
        window.key_press(go);
        window.run_steps(4);
        assert!(has_keyboard(&window, name), "{go:?}");
        assert_eq!(chosen(&window), before, "looking at a tab opens nothing");
        window.key_press(egui::Key::Enter);
        window.run_steps(4);
        assert_eq!(chosen(&window), [name]);
        assert!(has_keyboard(&window, name), "it stays on the tab");
    }
    window.get(menu("Language"));
    window.key_press(egui::Key::ArrowLeft);
    window.run_steps(4);
    window.key_press(egui::Key::Space);
    window.run_steps(4);
    assert_eq!(chosen(&window), ["Test iPad"]);
}

/// Tab comes to everything, and shows where it is.
fn every_page_works_without_a_mouse() {
    let saved = SettingsFile {
        last_ipad: Some(KnownIpad {
            id: 7,
            name: "Test iPad".into(),
            ..Default::default()
        }),
        ..quiet()
    };
    let (shared, mut window) = settings(saved, OPENS);
    connect(&shared, 120, 60);
    fold(&mut window);
    let nothing_is_missed = |window: &mut Harness<'_, AnalyzerApp>, page: &str| {
        let missed = keyboard::missed_without_a_mouse(window);
        assert!(missed.is_empty(), "{page}: {missed:#?}");
    };
    nothing_is_missed(&mut window, "Settings");
    press(&mut window, "Back");
    nothing_is_missed(&mut window, "Home");
    press(&mut window, "Help");
    nothing_is_missed(&mut window, "Help");
    press(&mut window, "What's new");
    window.run_steps(20);
    nothing_is_missed(&mut window, "What's new");
    press(&mut window, "Done");
    press(&mut window, "iPad settings");
    more(&mut window);
    nothing_is_missed(&mut window, "iPad settings");
    press(&mut window, "Back");
    press(&mut window, "Help");
    press(&mut window, "Fix a problem");
    window.run_steps(20);
    nothing_is_missed(&mut window, "Fix a problem");
}

fn escape_goes_back_one_step_at_a_time() {
    let (_shared, mut window) = settings(quiet(), OPENS);
    let escape = |window: &mut Harness<'_, AnalyzerApp>| {
        window.key_press(egui::Key::Escape);
        window.run_steps(4);
    };
    let shows = |window: &Harness<'_, AnalyzerApp>, text: &str| {
        window.query_all_by_label(text).next().is_some()
    };
    window.get(menu("Language")).click();
    window.run_steps(4);
    assert!(shows(&window, "Deutsch"));
    escape(&mut window);
    assert!(!shows(&window, "Deutsch") && shows(&window, "Language"));
    press(&mut window, "Open");
    assert!(shows(&window, "Let AI agents use EternalMonitor"));
    escape(&mut window);
    assert!(shows(&window, "Language"));
    escape(&mut window);
    assert!(!shows(&window, "Language") && shows(&window, "Help"));
    // There is nowhere to go back to.
    escape(&mut window);
    assert!(shows(&window, "Help"));
}

fn the_plain_choices_come_first_and_the_numbers_stay_folded() {
    let (_, mut window) = settings(quiet(), vec2(820.0, 3000.0));
    let top = |window: &Harness<'_, AnalyzerApp>, label: &str| {
        window
            .query_all_by_label(label)
            .next()
            .map(|node| node.rect().top())
    };
    let order: Vec<f32> = ["Everyday", "Your iPads", "Help", "Advanced"]
        .into_iter()
        .map(|heading| top(&window, heading).unwrap_or_else(|| panic!("no {heading}")))
        .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
    // It is on the iPad's page, and only there.
    assert!(top(&window, "Sharper").is_none());

    // Everything there was before has a place, most of it under Advanced.
    let advanced = [
        "Video format",
        "Video encoder",
        "Encoder input",
        "Graphics card",
        "Packet size",
        "Listen on",
        "Address",
        "Pairing code",
        "USB connection",
        "Streaming",
        "Restart",
        "Stop",
        "PC audio",
        "Window drawing",
        "Use the normal window bar",
        "Check now",
        "Set everything to Automatic",
        "Performance",
    ];
    for row in advanced {
        assert!(
            top(&window, row).is_none(),
            "{row} shows before Advanced opens"
        );
    }
    fold(&mut window);
    for row in advanced {
        let row_top = top(&window, row).unwrap_or_else(|| panic!("no {row} under Advanced"));
        assert!(row_top > order[3], "{row}");
    }
    window.get_by_label("192.0.2.10:9876");
    window.get_by_label(&format!("Version {}", env!("CARGO_PKG_VERSION")));
    for row in [
        "Check for updates automatically",
        "Ask new iPads for a code",
        "Forget all iPads",
        "Send feedback",
        "Share technical details",
    ] {
        assert!(top(&window, row).unwrap_or_else(|| panic!("no {row}")) < order[3]);
    }
    // What the iPad shows is on its own tab, seldom needed or not.
    for row in ON_THE_IPADS {
        assert!(top(&window, row).is_none(), "{row}");
    }
    tab(&mut window, "Your iPad");
    let (seen, folded): (Vec<_>, Vec<_>) = ON_THE_IPADS
        .into_iter()
        .partition(|row| top(&window, row).is_some());
    assert_eq!(seen, ["Mirror this monitor"]);
    more(&mut window);
    for row in folded {
        assert!(top(&window, row).is_some(), "no {row} under More");
    }
    more(&mut window);
    assert!(top(&window, "Quality limit").is_none());
    // Closed again, it is out of a screen reader's way too.
    tab(&mut window, "This app");
    fold(&mut window);
    assert!(top(&window, "Packet size").is_none());
}

fn a_picture_sets_its_two_numbers() {
    // This PC's own, so the iPad needn't be there.
    let (shared, mut window) = ipad_page(quiet());
    assert_eq!(chosen(&window), ["Automatic"]);
    for (name, picture, fps, limit) in [
        ("Sharper", Picture::Sharper, 60, 30),
        ("Smoother", Picture::Smoother, 120, 15),
        ("Automatic", Picture::Automatic, DEFAULT_TARGET_FPS, 15),
    ] {
        choose(&mut window, name);
        assert_eq!(chosen(&window), [name]);
        assert_eq!(shared.target_fps.load(Ordering::SeqCst), fps, "{name}");
        assert_eq!(
            shared.bitrate_bps.load(Ordering::SeqCst),
            limit * 1_000_000,
            "{name}"
        );
        let saved = SettingsFile::load();
        // Automatic is what no choice means.
        let choice = Some(picture).filter(|&picture| picture != Picture::Automatic);
        assert_eq!(saved.picture, choice);
        assert_eq!((saved.target_fps, saved.bitrate_mbps), (fps, limit as f32));
    }
    // It is still there at the next start.
    choose(&mut window, "Smoother");
    let (_, window) = ipad_page(SettingsFile::load());
    assert_eq!(chosen(&window), ["Smoother"]);
}

fn numbers_of_your_own_are_kept_until_a_picture_is_chosen() {
    let own = "Your own limits, from More. Choosing one here replaces them.";
    // As saved by a version without Picture.
    let (shared, mut window) = ipad_page(SettingsFile {
        target_fps: 90,
        bitrate_mbps: 42.0,
        ..quiet()
    });
    assert_eq!(chosen(&window), [""; 0]);
    window.get_by_label(own);
    assert_eq!(shared.target_fps.load(Ordering::SeqCst), 90);
    more(&mut window);
    window.get(menu("Frame rate limit").value("90 fps"));
    window.get(menu("Quality limit").value("42 Mbps"));
    let saved = SettingsFile::load();
    assert_eq!((saved.target_fps, saved.bitrate_mbps), (90, 42.0));

    choose(&mut window, "Sharper");
    assert_eq!(chosen(&window), ["Sharper"]);
    window.get(menu("Frame rate limit").value("Automatic (60 fps)"));
    window.get(menu("Quality limit").value("30 Mbps"));
    // One number changed under More makes them the user's own again.
    pick(&mut window, "Quality limit", "20 Mbps");
    assert_eq!(chosen(&window), [""; 0]);
    window.get_by_label(own);
    assert_eq!(SettingsFile::load().picture, None);
    assert_eq!(SettingsFile::load().bitrate_mbps, 20.0);
    // Reset is Automatic.
    tab(&mut window, "This app");
    fold(&mut window);
    window
        .get_by_role_and_label(Role::Button, "Reset")
        .scroll_to_me();
    window.run_steps(4);
    press(&mut window, "Reset");
    tab(&mut window, "Test iPad");
    assert_eq!(chosen(&window), ["Automatic"]);
}

fn a_picture_says_what_keeps_the_ipad_from_showing_it() {
    let smoother = SettingsFile {
        picture: Some(Picture::Smoother),
        target_fps: 120,
        ..quiet()
    };
    for (hz, asks, says) in [
        (120, 120, "Steadier movement for video and games."),
        (
            60,
            60,
            "The screen of this iPad can't show it, so it looks like Automatic.",
        ),
        (
            120,
            60,
            "On your iPad, open EternalMonitor's Settings and set Frame rate to Automatic or 120.",
        ),
    ] {
        let (shared, mut window) = ipad_page(smoother.clone());
        window.get_by_label("Steadier movement for video and games.");
        connect(&shared, hz, asks);
        window.run_steps(4);
        window.get_by_label(says);
    }

    // The monitor gives less than Smoother asks for.
    let (shared, mut window) = ipad_page(quiet());
    connect(&shared, 120, 120);
    shared.picture.lock().screen_shows(60);
    choose(&mut window, "Smoother");
    window.get_by_label("Your monitor shows 60 pictures a second, so your iPad can't show more.");
    assert_eq!(shared.host_fps(), 60);
    // The iPad's own screen isn't a monitor.
    *shared.vdd_status.lock() = VddStatus::Active;
    window.run_steps(4);
    window.get_by_label(
        "Your second screen shows 60 pictures a second, so your iPad can't show more.",
    );
    *shared.vdd_status.lock() = VddStatus::Inactive;
    shared.picture.lock().screen_shows(144);
    window.run_steps(4);
    window.get_by_label("Steadier movement for video and games.");
    assert_eq!(shared.host_fps(), 120);

    // A choice from before the app's start holds too.
    let (shared, _window) = settings(smoother, OPENS);
    shared.picture.lock().screen_shows(60);
    let instead = shared.picture.lock().instead();
    assert_eq!(instead, Some(Instead::Screen(60)));
}

fn the_monitor_to_mirror_can_be_chosen_while_it_is_a_second_screen() {
    let second = r"\\.\DISPLAY2";
    let (shared, mut window) = settings(
        SettingsFile {
            capture_display: Some(CAPTURE_VIRTUAL_SENTINEL.into()),
            mirror_display: Some(second.into()),
            ..quiet()
        },
        vec2(820.0, 3000.0),
    );
    tab(&mut window, "Your iPad");
    window.get(menu("Mirror this monitor").value("DISPLAY2 (not connected)"));
    pick(&mut window, "Mirror this monitor", "Main display");
    // The second screen stays.
    assert_eq!(
        *shared.capture_target.lock(),
        CaptureTarget::VirtualExtended
    );
    let saved = SettingsFile::load();
    assert_eq!(
        saved.capture_display.as_deref(),
        Some(CAPTURE_VIRTUAL_SENTINEL)
    );
    assert_eq!(saved.mirror_display, None);

    // And Mirror shows the monitor chosen here, also after a new start.
    let (shared, mut window) = settings(
        SettingsFile {
            mirror_display: Some(second.into()),
            ..saved
        },
        OPENS,
    );
    connect(&shared, 120, 60);
    eternal_host::capture::second_screen::set_test_second_screen(&shared);
    press(&mut window, "Back");
    window.run_steps(8);
    window.get_by_label("Mirror").click();
    window.run_steps(4);
    assert_eq!(
        *shared.capture_target.lock(),
        CaptureTarget::Output(second.into())
    );
}

fn the_monitor_to_mirror_changes_at_once_while_mirroring() {
    let second = r"\\.\DISPLAY2";
    let pick_main = |capture: &str| {
        SettingsFile {
            capture_display: Some(capture.into()),
            mirror_display: Some(second.into()),
            ..quiet()
        }
        .save()
        .unwrap();
        let shared = SharedControl::new(9876, 15_000_000);
        *shared.capture_target.lock() = CaptureTarget::from_setting(Some(capture));
        let (mut window, commands) =
            window_and_commands(&shared, vec2(820.0, 3000.0), 1.0, 1.0 / 4.0);
        tab(&mut window, "Your iPad");
        pick(&mut window, "Mirror this monitor", "Main display");
        assert!(window
            .query_by_label("Restart the stream to use your changes")
            .is_none());
        let shown = shared.capture_target.lock().clone();
        (shown, commands.try_recv().ok())
    };
    assert_eq!(
        pick_main(second),
        (
            CaptureTarget::PrimaryAuto,
            Some(SupervisorCommand::RestartIfOn)
        )
    );
    // It is for later while the iPad is a second screen: the stream goes on.
    assert_eq!(
        pick_main(CAPTURE_VIRTUAL_SENTINEL),
        (CaptureTarget::VirtualExtended, None)
    );
}

fn advanced_opens_without_moving_the_rows_above() {
    let (_, mut window) = settings_at(quiet(), vec2(820.0, 900.0), 1.0, 1.0 / 60.0);
    let above = [
        "Everyday",
        "Your iPads",
        "Forget all iPads",
        "Something not working?",
        "Share technical details",
        "Advanced",
    ];
    window
        .get_by_role_and_label(Role::Button, "Advanced")
        .scroll_to_me();
    window.run_steps(30);
    let places = |window: &Harness<'_, AnalyzerApp>| {
        above.map(|row| window.get_all_by_label(row).next().unwrap().rect().min)
    };
    let before = places(&window);
    // What a screen reader is told. With `expanded` set, Windows offers it no
    // way to press the row.
    let told = |window: &Harness<'_, AnalyzerApp>| {
        let row = window.get_by_role_and_label(Role::Button, "Advanced");
        let node = row.accesskit_node();
        assert!(!node.supports_expand_collapse());
        node.toggled()
    };
    assert_eq!(told(&window), Some(egui::accesskit::Toggled::False));
    // Opened, closed on its way, and opened again.
    for frames in [8, 4, 40] {
        window
            .get_by_role_and_label(Role::Button, "Advanced")
            .click();
        for frame in 0..frames {
            window.step();
            assert_eq!(places(&window), before, "frame {frame} of {frames}");
        }
    }
    window.get(menu("Packet size"));
    assert_eq!(told(&window), Some(egui::accesskit::Toggled::True));
}

fn a_stream_restart_is_offered_at_the_foot_of_the_window() {
    let (_, mut window) = settings(quiet(), OPENS);
    window
        .get_by_role_and_label(Role::Button, "Advanced")
        .scroll_to_me();
    window.run_steps(4);
    fold(&mut window);
    window.get(menu("Encoder input")).scroll_to_me();
    window.run_steps(4);
    let row = window.get(menu("Encoder input")).rect();
    pick(&mut window, "Encoder input", "BGRA");
    let bar = window
        .get_by_label("Restart the stream to use your changes")
        .rect();
    assert!(
        bar.top() > OPENS.y - 90.0 && bar.bottom() < OPENS.y,
        "{bar:?}"
    );
    let after = window.get(menu("Encoder input")).rect();
    assert_eq!(after.top(), row.top(), "the row stays under the pointer");
    press(&mut window, "Restart now");
    assert!(window
        .query_by_label("Restart the stream to use your changes")
        .is_none());
}

/// Settings and Advanced at three sizes, and Advanced opening and one tab
/// after the other, turned around on their way and with reduced motion, frame
/// by frame, for review.
/// `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test gui_settings -- --ignored`
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_settings() {
    let out = PathBuf::from(
        std::env::var("EM_UI_REVIEW_DIR").unwrap_or_else(|_| "/tmp/eternal-ui-review".into()),
    );
    let dir = pc();
    for (folder, size, scale) in [
        ("settings-default", OPENS, 1.0),
        ("settings-smallest", SMALLEST, 1.0),
        ("settings-default-2x", OPENS, 2.0),
    ] {
        let out = out.join(folder);
        std::fs::create_dir_all(&out).unwrap();
        let (shared, mut window) = settings_at(quiet(), size, scale, 1.0 / 4.0);
        connect(&shared, 120, 60);
        window.run_steps(4);
        save(&mut window, &out.join("1-top.png"));
        window
            .get_by_role_and_label(Role::Button, "Advanced")
            .scroll_to_me();
        window.run_steps(8);
        save(&mut window, &out.join("2-foot.png"));
        fold(&mut window);
        for (n, row) in (3..).zip([
            "Video encoder",
            "Address",
            "PC audio",
            "Set everything to Automatic",
        ]) {
            // The title, not the menu or button of the same name.
            window.get_all_by_label(row).next().unwrap().scroll_to_me();
            window.run_steps(8);
            save(&mut window, &out.join(format!("{n}-advanced.png")));
        }
    }
    // The whole page at once, closed and open.
    let (shared, mut window) = settings_at(quiet(), vec2(820.0, 2400.0), 2.0, 1.0 / 4.0);
    connect(&shared, 120, 60);
    window.run_steps(4);
    save(&mut window, &out.join("settings-page.png"));
    fold(&mut window);
    save(&mut window, &out.join("settings-page-open.png"));

    let still = "ETERNAL_REDUCED_MOTION";
    for (name, reduced) in [("frames-advanced", false), ("frames-advanced-still", true)] {
        if reduced {
            std::env::set_var(still, "1");
        }
        let folder = out.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let (_, mut window) = settings_at(quiet(), OPENS, 1.0, 1.0 / 60.0);
        window
            .get_by_role_and_label(Role::Button, "Advanced")
            .scroll_to_me();
        window.run_steps(30);
        let mut shot = 0;
        // Open, close, then open and turn around twice on the way.
        for (click, frames) in [
            (false, 30),
            (true, 60),
            (true, 60),
            (true, 6),
            (true, 5),
            (true, 60),
        ] {
            if click {
                window
                    .get_by_role_and_label(Role::Button, "Advanced")
                    .click();
            }
            for _ in 0..frames {
                window.step();
                save(&mut window, &folder.join(format!("{shot:03}.png")));
                shot += 1;
            }
        }
        let folder = out.join(name.replace("advanced", "tabs"));
        std::fs::create_dir_all(&folder).unwrap();
        let (_, mut window) = settings_at(quiet(), OPENS, 1.0, 1.0 / 60.0);
        window.run_steps(30);
        let mut shot = 0;
        for (name, frames) in [("Your iPad", 14), ("This app", 4), ("Your iPad", 14)] {
            window.get_by_role_and_label(Role::Tab, name).click();
            for _ in 0..frames {
                window.step();
                save(&mut window, &folder.join(format!("{shot:03}.png")));
                shot += 1;
            }
        }
        std::env::remove_var(still);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

fn save(window: &mut Harness<'_, AnalyzerApp>, path: &Path) {
    window.render().expect("render").save(path).unwrap();
}
