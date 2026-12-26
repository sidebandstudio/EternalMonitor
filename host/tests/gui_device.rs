#![cfg(target_os = "macos")]
//! The connected iPad's page, driven through AccessKit, with a picture of
//! every state in `snapshots/device-*.png`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit::Role, vec2, Key, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::arrangement::Screen;
use eternal_host::control::{
    CaptureTarget, GuiControl, SharedControl, VddStatus, CAPTURE_VIRTUAL_SENTINEL,
};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::input::{InputThread, Touch};
use eternal_host::pairing::Pairing;
use eternal_host::picture::Picture;
use eternal_host::screen_controls::Asker;
use eternal_host::settings::{KnownIpad, SettingsFile};
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::*;

#[path = "support/window.rs"]
mod support;
use support::nothing_is_covered;

#[path = "support/rows.rs"]
mod rows;
use rows::{missing, Rows};

const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
const IPAD: &str = "Test iPad";
const TOUCH: &str = "Touch controls this PC";
const CHANGED: &str = "Changed since last time, not on this PC";
const FAILED: &str = "That change didn't work";
const FEATURES: u16 =
    FEATURE_CHECKS_UPDATES | FEATURE_TABLET | FEATURE_SCREEN_CONTROLS | FEATURE_DEVICE_SETTINGS;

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
        let dir = std::env::temp_dir().join(format!("eternal-gui-device-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
        // This test never touches the user's real settings.
        std::env::set_var("APPDATA", &dir);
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

/// A PC as it is when the app starts: its settings are read already.
fn shared() -> SharedControl {
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    let saved = SettingsFile::load();
    *shared.capture_target.lock() = CaptureTarget::from_setting(saved.capture_display.as_deref());
    shared.vdd_resolutions.lock().normal_text = saved.new_ipads_normal_text;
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

fn window(shared: &SharedControl, size: Vec2, scale: f32) -> Harness<'static, AnalyzerApp> {
    let (supervisor_tx, _) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(scale)
        .with_step_dt(1.0 / 4.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    harness.run_steps(4);
    harness
}

fn wifi() -> PeerId {
    PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)))
}

/// An iPad with its second screen up, and the session it has.
fn connect(shared: &SharedControl, features: u16) -> u32 {
    connect_as(shared, features, 7, IPAD)
}

fn connect_as(shared: &SharedControl, features: u16, device_id: u64, name: &str) -> u32 {
    let mut session = shared.session.lock();
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 12,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: 3 | features,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: name.into(),
        device_id,
        preferred_fps: 120,
        auth_token: TOKEN,
        pairing_code: 0,
    });
    let actions = session.handle_control(wifi(), 0, hello, &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, Some(wifi()));
    let id = session.session_id().unwrap();
    session.handle_control(
        wifi(),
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
    drop(session);
    eternal_host::capture::second_screen::set_test_second_screen(shared);
    id
}

/// An iPad's side of its settings: it answers what it is asked.
struct Ipad {
    shared: SharedControl,
    id: u64,
    session: u32,
    said: DeviceState,
}

impl Ipad {
    fn new(shared: &SharedControl) -> Self {
        Self::named(shared, 7, IPAD)
    }

    fn named(shared: &SharedControl, id: u64, name: &str) -> Self {
        let settings = [
            (DEVICE_TOUCH, DEVICE_OFF),
            (DEVICE_SCREEN_ON, DEVICE_ON),
            (DEVICE_DRAW_WITH, DRAW_PENCIL),
            (DEVICE_DRAWING_AREA, 100),
            (DEVICE_FRAME_RATE, 0),
            (DEVICE_LIVE_NUMBERS, DEVICE_OFF),
            (DEVICE_COMMAND_KEY, COMMAND_CONTROL),
            (DEVICE_DRAWING_MODE, DEVICE_OFF),
            (DEVICE_FINGERS, FINGERS_MOUSE),
        ]
        .map(|(kind, value)| (kind, vec![value]));
        let session = connect_as(shared, FEATURES, id, name);
        let name = (DEVICE_NAME, name.as_bytes().to_vec());
        let ipad = Self {
            shared: shared.clone(),
            id,
            session,
            said: DeviceState {
                version: DEVICE_SETTINGS_VERSION,
                flags: DEVICE_ALLOWS,
                preferred_fps: 120,
                handled: 0,
                revision: 0,
                settings: settings
                    .into_iter()
                    .chain([name])
                    .map(|(kind, value)| DeviceSetting {
                        kind,
                        can: true,
                        value,
                    })
                    .collect(),
            },
        };
        ipad.say();
        ipad
    }

    fn asker(&self) -> Asker {
        Asker {
            session: self.session,
            device: self.id,
            after: None,
        }
    }

    fn say(&self) {
        // The session takes the name from it, and passes it on.
        let said = ControlMessage::DeviceState(self.said.clone());
        let now = Instant::now();
        let mut session = self.shared.session.lock();
        session.handle_control(wifi(), self.session, said, &Fixture(&self.shared), now);
        drop(session);
        self.shared
            .device_settings
            .hear(self.asker(), self.said.clone());
    }

    /// Reads what this PC asks for, and does it.
    fn answer(&mut self) -> Vec<(u8, Vec<u8>)> {
        let ask = self.shared.device_settings.ask(Some(self.asker()));
        let wishes = ask.map_or(Vec::new(), |ask| ask.wishes);
        for wish in &wishes {
            self.said.handled = wish.number;
            self.set(wish.kind, wish.value.clone());
        }
        self.say();
        let wishes = wishes.into_iter();
        wishes.map(|wish| (wish.kind, wish.value)).collect()
    }

    /// Someone changes a setting on the iPad.
    fn set(&mut self, kind: u8, value: Vec<u8>) {
        let setting = self.said.settings.iter_mut().find(|s| s.kind == kind);
        setting.unwrap().value = value;
        self.said.revision += 1;
    }

    /// The answer to what this PC asked is lost, and a new session starts.
    fn is_back(&mut self) {
        self.session = connect(&self.shared, FEATURES);
        self.said.handled = 0;
        self.said.revision = 0;
        self.say();
    }

    fn leave(&self) {
        self.shared.session.lock().disconnect(Instant::now());
        self.shared.device_settings.ask(None);
    }
}

fn snapshot(harness: &mut Harness<'_, AnalyzerApp>, name: &str) {
    harness.run_steps(4);
    harness.snapshot(name);
}

fn shows(harness: &Harness<'_, AnalyzerApp>, text: &str) -> bool {
    // The iPad's name is on its tab as well.
    harness.query_all_by_label(text).next().is_some()
}

fn press(harness: &mut Harness<'_, AnalyzerApp>, button: &str) {
    harness.get_by_role_and_label(Role::Button, button).click();
    harness.run_steps(4);
}

fn switch(harness: &Harness<'_, AnalyzerApp>, name: &str) -> bool {
    use egui::accesskit::Toggled;
    let node = harness.get_by_role_and_label(Role::CheckBox, name);
    node.accesskit_node().toggled() == Some(Toggled::True)
}

fn disabled(harness: &Harness<'_, AnalyzerApp>, role: Role, name: &str) -> bool {
    let node = harness.get_by_role_and_label(role, name);
    node.accesskit_node().is_disabled()
}

fn known(app: &Pc, kind: u8) -> Option<Vec<u8>> {
    let settings = app.saved().last_ipad?.settings;
    let setting = settings.into_iter().find(|setting| setting.kind == kind);
    setting.map(|setting| setting.value)
}

/// `seconds` go by while the window is open.
fn wait(app: &mut Harness<'_, AnalyzerApp>, seconds: f32) {
    let started = Instant::now();
    while started.elapsed().as_secs_f32() < seconds {
        std::thread::sleep(Duration::from_millis(100));
        app.run_steps(1);
    }
}

fn click(harness: &mut Harness<'_, AnalyzerApp>, role: Role, name: &str) {
    harness.get_by_role_and_label(role, name).click();
    harness.run_steps(4);
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn the_ipads_settings_from_the_home_page() {
    let pc = Pc::new();
    let mut results = SnapshotResults::new();
    a_change_shows_at_once_and_the_ipad_has_the_last_word(&pc, &mut results);
    without_a_pencil_there_is_no_tool_to_choose(&pc);
    fingers_are_a_mouse_or_a_touchscreen(&pc, &mut results);
    an_iphone_has_the_same_page(&pc);
    a_name_is_typed_here(&pc, &mut results);
    an_ipad_that_is_away_can_only_be_read(&pc, &mut results);
    what_changed_meanwhile_is_marked(&pc, &mut results);
    an_ipad_that_leaves_halfway_is_shown_as_it_last_was(&pc);
    an_answer_that_got_lost_is_no_failure(&pc);
    another_ipad_starts_afresh(&pc);
    an_empty_name_is_the_first_one(&pc);
    a_name_is_never_cut_without_a_word(&pc);
    the_way_to_the_page_is_always_there(&pc);
    an_ipad_without_settings_still_has_its_picture(&pc, &mut results);
    an_older_app_has_its_own_settings(&pc, &mut results);
    one_that_shows_only_buttons_is_no_older_app(&pc, &mut results);
    an_ipad_that_is_not_paired_keeps_its_settings(&pc, &mut results);
    what_counts_for_every_ipad_says_so_once_there_are_two(&pc, &mut results);
    the_page_fits_in_every_language(&pc);
    every_row_there_was_is_still_there(&pc);
    std::fs::remove_dir_all(&pc.dir).unwrap();
}

fn a_change_shows_at_once_and_the_ipad_has_the_last_word(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    snapshot(&mut app, "device-home");
    press(&mut app, "iPad settings");
    assert!(shows(&app, "Connected over Wi-Fi"));
    snapshot(&mut app, "device-page");

    assert!(!switch(&app, TOUCH));
    click(&mut app, Role::CheckBox, TOUCH);
    assert!(switch(&app, TOUCH), "it is on its way");
    wait(&mut app, 1.5);
    let touch = known(pc, DEVICE_TOUCH);
    assert_eq!(touch, Some(vec![DEVICE_OFF]), "saved as the iPad said it");
    assert_eq!(ipad.answer(), [(DEVICE_TOUCH, vec![DEVICE_ON])]);
    app.run_steps(2);
    assert!(switch(&app, TOUCH));
    assert!(ipad.answer().is_empty(), "asked for once");

    // Taken back on the iPad.
    ipad.set(DEVICE_TOUCH, vec![DEVICE_OFF]);
    ipad.say();
    app.run_steps(2);
    assert!(!switch(&app, TOUCH));

    // The iPad keeps its own: the switch goes back, and why is said.
    click(&mut app, Role::CheckBox, "Keep the screen on");
    assert!(!switch(&app, "Keep the screen on"));
    let ask = shared.device_settings.ask(Some(ipad.asker())).unwrap();
    ipad.said.handled = ask.wishes[0].number;
    ipad.say();
    app.run_steps(2);
    assert!(switch(&app, "Keep the screen on"));
    assert!(shows(&app, FAILED));
    assert!(shows(&app, "Test iPad stays as it was."));
    // Unless it does it after all.
    ipad.set(DEVICE_SCREEN_ON, vec![DEVICE_OFF]);
    ipad.say();
    app.run_steps(2);
    assert!(!shows(&app, FAILED));

    // Everything under More.
    app.get_by_role_and_label(Role::Button, "More")
        .scroll_to_me();
    app.run_steps(4);
    app.get_by_role_and_label(Role::Button, "More").click();
    app.run_steps(4);
    app.get_by_label("Win").scroll_to_me();
    app.run_steps(4);
    snapshot(&mut app, "device-more");
    app.get_by_label("Win").click();
    app.run_steps(4);
    app.get_by_label("60").click();
    app.run_steps(4);
    let mut asked = ipad.answer();
    asked.sort();
    assert_eq!(
        asked,
        [
            (DEVICE_FRAME_RATE, vec![60]),
            (DEVICE_COMMAND_KEY, vec![COMMAND_WINDOWS])
        ]
    );

    // Drawing mode is made of touch, so that waits.
    ipad.set(DEVICE_DRAWING_MODE, vec![DEVICE_ON]);
    ipad.say();
    app.run_steps(4);
    assert!(app
        .get_by_role_and_label(Role::CheckBox, TOUCH)
        .accesskit_node()
        .is_disabled());
    results.extend_harness(&mut app);
}

fn without_a_pencil_there_is_no_tool_to_choose(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    let rows = ["Draw with", "Drawing mode", "Drawing area"];
    let shown = |app: &Harness<'_, AnalyzerApp>| {
        rows.map(|row| app.query_all_by_label(row).next().is_some())
    };
    assert_eq!(shown(&app), [true; 3]);
    let settings = &mut ipad.said.settings;
    settings.retain(|s| ![DEVICE_DRAW_WITH, DEVICE_DRAWING_MODE].contains(&s.kind));
    ipad.said.revision += 1;
    ipad.say();
    app.run_steps(4);
    assert_eq!(shown(&app), [false, false, true]);
}

fn fingers_are_a_mouse_or_a_touchscreen(pc: &Pc, results: &mut SnapshotResults) {
    const MOUSE: &str = "Tap to click, drag to move, two fingers to scroll.";
    const TOUCHSCREEN: &str =
        "Scroll and pinch as on a tablet, and tap the small bar for the controls.";
    const REFUSED: &str = "Windows didn't allow a touchscreen, so your fingers work as a mouse.";
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    ipad.set(DEVICE_TOUCH, vec![DEVICE_ON]);
    ipad.say();
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    let waits = |app: &Harness<'_, _>| disabled(app, Role::Button, "Touchscreen");
    assert!(shows(&app, "Fingers work as") && shows(&app, MOUSE));
    assert!(!waits(&app));
    press(&mut app, "Touchscreen");
    assert!(shows(&app, TOUCHSCREEN) && !shows(&app, MOUSE));
    assert_eq!(ipad.answer(), [(DEVICE_FINGERS, vec![FINGERS_TOUCHSCREEN])]);
    app.run_steps(4);
    snapshot(&mut app, "device-touchscreen");

    ipad.set(DEVICE_TOUCH, vec![DEVICE_OFF]);
    ipad.say();
    app.run_steps(4);
    assert!(waits(&app), "touch is off");
    ipad.set(DEVICE_TOUCH, vec![DEVICE_ON]);
    // Drawing mode keeps the fingers off the picture.
    ipad.set(DEVICE_DRAWING_MODE, vec![DEVICE_ON]);
    ipad.say();
    app.run_steps(4);
    assert!(waits(&app));

    // The graphics tablet has only the Pencil.
    shared.tablet_requested.store(true, Ordering::SeqCst);
    app.run_steps(4);
    assert!(!shows(&app, "Fingers work as") && shows(&app, "Graphics tablet needs it."));
    results.extend_harness(&mut app);

    // Windows gave no touch device.
    let mut shared = self::shared();
    shared.input = Arc::new(InputThread::recording_with(Touch::Refused).0);
    let mut ipad = Ipad::new(&shared);
    ipad.set(DEVICE_TOUCH, vec![DEVICE_ON]);
    ipad.set(DEVICE_FINGERS, vec![FINGERS_TOUCHSCREEN]);
    ipad.say();
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    let started = Instant::now();
    while !shows(&app, REFUSED) {
        assert!(started.elapsed() < Duration::from_secs(20), "never said");
        std::thread::sleep(Duration::from_millis(20));
        app.run_steps(1);
    }
    snapshot(&mut app, "device-touchscreen-refused");
    press(&mut app, "Mouse");
    assert!(!shows(&app, REFUSED));
    assert_eq!(ipad.answer(), [(DEVICE_FINGERS, vec![FINGERS_MOUSE])]);

    // An app from before the choice.
    ipad.said.settings.retain(|s| s.kind != DEVICE_FINGERS);
    ipad.said.revision += 1;
    ipad.say();
    app.run_steps(4);
    assert!(!shows(&app, "Fingers work as") && shows(&app, MOUSE));
    results.extend_harness(&mut app);
}

fn an_iphone_has_the_same_page(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    let mut iphone = Ipad::named(&shared, 8, "iPhone");
    iphone.set(DEVICE_TOUCH, vec![DEVICE_ON]);
    iphone.say();
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPhone settings");
    press(&mut app, "Touchscreen");
    assert_eq!(
        iphone.answer(),
        [(DEVICE_FINGERS, vec![FINGERS_TOUCHSCREEN])]
    );
    app.run_steps(4);
    assert!(app.query_by_label_contains("small bar").is_some());
    assert!(app.query_by_label_contains("iPad").is_none());
}

fn a_name_is_typed_here(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    press(&mut app, "Rename");
    let field = app.get_by_role_and_label(Role::TextInput, "Name of this iPad");
    assert!(field.accesskit_node().is_focused());
    // The first key replaces what was there.
    app.event(egui::Event::Text("  Studio  iPad ".into()));
    snapshot(&mut app, "device-rename");
    app.key_press(Key::Enter);
    app.run_steps(4);
    assert!(shows(&app, "Studio iPad"));
    assert_eq!(ipad.answer(), [(DEVICE_NAME, b"Studio iPad".to_vec())]);
    app.run_steps(2);
    assert!(shows(&app, "Studio iPad"));
    let pencil = |app: &Harness<'_, AnalyzerApp>| {
        let pencil = app.get_by_role_and_label(Role::Button, "Rename");
        pencil.accesskit_node().is_focused()
    };
    assert!(pencil(&app), "it has the keyboard again");

    press(&mut app, "Rename");
    app.event(egui::Event::Text("x".into()));
    app.key_press(Key::Escape);
    app.run_steps(4);
    assert!(shows(&app, "Studio iPad"));
    assert!(pencil(&app));
    assert!(ipad.answer().is_empty());

    // A screen reader puts a name in Arabic in order itself.
    let arabic = "\u{645}\u{643}\u{62a}\u{628} 2";
    ipad.set(DEVICE_NAME, arabic.into());
    ipad.say();
    app.run_steps(4);
    assert!(shows(&app, arabic));
    results.extend_harness(&mut app);
}

fn an_ipad_that_is_away_can_only_be_read(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    ipad.leave();
    // They are saved a moment after the last change.
    let started = Instant::now();
    let kept = |saved: &SettingsFile| {
        let known = saved.last_ipad.as_ref();
        known.is_some_and(|known| known.settings.len() == 10 && known.last_seen.is_some())
    };
    while !kept(&pc.saved()) {
        assert!(started.elapsed() < Duration::from_secs(20), "never saved");
        std::thread::sleep(Duration::from_millis(50));
        app.run_steps(1);
    }
    drop(app);
    let mut saved = pc.saved();
    let known = saved.last_ipad.as_mut().unwrap();
    // The time would be another in every picture.
    assert!(known.last_seen.take().is_some());
    pc.save(saved);

    let shared = self::shared();
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    assert!(shows(&app, "Not connected"));
    assert!(disabled(&app, Role::CheckBox, TOUCH));
    // This PC's own.
    assert!(!disabled(&app, Role::Button, "Sharper"));
    assert!(app
        .query_by_role_and_label(Role::Button, "Rename")
        .is_none());
    snapshot(&mut app, "device-away");
    results.extend_harness(&mut app);
}

/// Goes on from the iPad that was away.
fn what_changed_meanwhile_is_marked(pc: &Pc, results: &mut SnapshotResults) {
    assert!(!pc.saved().last_ipad.unwrap().settings.is_empty());
    let shared = shared();
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    let mut ipad = Ipad::new(&shared);
    ipad.set(DEVICE_TOUCH, vec![DEVICE_ON]);
    ipad.say();
    app.run_steps(4);
    assert!(shows(&app, "Connected over Wi-Fi"));
    assert!(switch(&app, TOUCH));
    assert!(shows(&app, CHANGED));
    snapshot(&mut app, "device-changed");
    // Once seen, it is no news.
    press(&mut app, "Back");
    press(&mut app, "iPad settings");
    assert!(!shows(&app, CHANGED));
    results.extend_harness(&mut app);
}

fn an_ipad_that_leaves_halfway_is_shown_as_it_last_was(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    let ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    click(&mut app, Role::CheckBox, TOUCH);
    assert!(switch(&app, TOUCH));
    ipad.leave();
    app.run_steps(4);
    // Nobody here knows whether it still did it.
    assert!(!switch(&app, TOUCH));
    assert!(!shows(&app, "Touch was not turned on"));
    // In the seconds in which it may come back there is nobody to ask either.
    assert!(disabled(&app, Role::CheckBox, TOUCH));
    assert!(!shows(&app, "Connected over Wi-Fi"));
    click(&mut app, Role::CheckBox, TOUCH);
    assert!(!switch(&app, TOUCH));
    wait(&mut app, 5.0);
    assert!(app
        .query_by_label_contains("This is how they were last time.")
        .is_some());
    assert!(!switch(&app, TOUCH));
    assert_eq!(known(pc, DEVICE_TOUCH), Some(vec![DEVICE_OFF]));
}

/// Drawing mode ends the session at once, and the one answer can be lost.
fn an_answer_that_got_lost_is_no_failure(pc: &Pc) {
    for (is, shown) in [(DEVICE_ON, true), (DEVICE_OFF, false)] {
        pc.afresh();
        let shared = shared();
        let mut ipad = Ipad::new(&shared);
        let mut app = window(&shared, vec2(820.0, 1100.0), 1.0);
        press(&mut app, "iPad settings");
        click(&mut app, Role::CheckBox, "Drawing mode");
        assert!(shared.device_settings.ask(Some(ipad.asker())).is_some());
        ipad.leave();
        app.run_steps(2);
        assert!(!shows(&app, FAILED));
        ipad.set(DEVICE_DRAWING_MODE, vec![is]);
        ipad.is_back();
        app.run_steps(4);
        assert_eq!(switch(&app, "Drawing mode"), shown);
        assert!(!shows(&app, FAILED));
        assert!(!shows(&app, CHANGED), "it was chosen here");
        assert!(ipad.answer().is_empty(), "nothing waits for the iPad");
    }
}

/// What was begun for one iPad is not done to the next.
fn another_ipad_starts_afresh(pc: &Pc) {
    const REFUSED: &str = "Touch was not turned on";
    const OTHER: &str = "Kitchen iPad";
    pc.afresh();
    let shared = shared();
    let mut first = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    click(&mut app, Role::CheckBox, TOUCH);
    let ask = shared.device_settings.ask(Some(first.asker())).unwrap();
    first.said.handled = ask.wishes[0].number;
    first.say();
    app.run_steps(2);
    assert!(shows(&app, REFUSED));
    press(&mut app, "Rename");
    app.event(egui::Event::Text("Living room".into()));
    app.run_steps(2);
    let field = |app: &Harness<'_, AnalyzerApp>| {
        let field = app.query_by_role_and_label(Role::TextInput, "Name of this iPad");
        field.and_then(|field| field.accesskit_node().value())
    };
    assert_eq!(field(&app).as_deref(), Some("Living room"));

    // The same one is back in a moment: it all waits.
    first.leave();
    app.run_steps(2);
    first.is_back();
    app.run_steps(4);
    assert_eq!(field(&app).as_deref(), Some("Living room"));
    assert!(shows(&app, REFUSED));

    first.leave();
    app.run_steps(2);
    let mut second = Ipad::named(&shared, 8, OTHER);
    app.run_steps(4);
    assert!(shows(&app, OTHER));
    assert_eq!(field(&app), None);
    assert!(!shows(&app, REFUSED));
    assert!(!shows(&app, CHANGED), "it was never here");
    app.key_press(Key::Enter);
    app.run_steps(4);
    assert!(second.answer().is_empty());
}

fn an_empty_name_is_the_first_one(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    press(&mut app, "Rename");
    app.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.key_press(Key::Enter);
    app.run_steps(4);
    assert!(shows(&app, IPAD), "until the iPad says its name");
    let ask = shared.device_settings.ask(Some(ipad.asker())).unwrap();
    assert_eq!(
        (ask.wishes[0].kind, &ask.wishes[0].value[..]),
        (DEVICE_NAME, &b""[..])
    );
    ipad.said.handled = ask.wishes[0].number;
    ipad.set(DEVICE_NAME, b"iPad".to_vec());
    ipad.say();
    app.run_steps(4);
    assert!(shows(&app, "iPad"));
    assert!(!shows(&app, FAILED));
}

fn a_name_is_never_cut_without_a_word(pc: &Pc) {
    const FULL: &str = "It can't be longer than this.";
    for letter in ["a", "\u{645}", "\u{1f3a8}"] {
        pc.afresh();
        let shared = shared();
        let mut ipad = Ipad::new(&shared);
        let mut app = window(&shared, OPENS, 1.0);
        press(&mut app, "iPad settings");
        press(&mut app, "Rename");
        app.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
        for _ in 0..50 {
            app.event(egui::Event::Text(letter.into()));
            app.run_steps(1);
        }
        app.run_steps(1);
        assert!(shows(&app, FULL), "{letter}");
        let field = app.get_by_role_and_label(Role::TextInput, "Name of this iPad");
        let typed = field.accesskit_node().value().unwrap();
        app.key_press(Key::Enter);
        app.run_steps(4);
        // What stood in the field is what the iPad is asked for.
        assert_eq!(ipad.answer(), [(DEVICE_NAME, typed.into_bytes())]);
        app.run_steps(4);
        assert!(!shows(&app, FULL));
    }
}

fn the_way_to_the_page_is_always_there(pc: &Pc) {
    let way = |app: &mut Harness<'_, AnalyzerApp>, when: &str| {
        let button = app.query_by_role_and_label(Role::Button, "iPad settings");
        assert!(button.is_some(), "{when}");
        press(app, "iPad settings");
        assert!(shows(app, "Sharper"), "{when}");
        press(app, "Back");
    };
    pc.afresh();
    let shared = shared();
    let mut app = window(&shared, OPENS, 1.0);
    let button = app.query_by_role_and_label(Role::Button, "iPad settings");
    assert!(button.is_none(), "no iPad was ever here");
    let ipad = Ipad::new(&shared);
    app.run_steps(4);
    way(&mut app, "connected");

    *shared.vdd_status.lock() = VddStatus::Failed;
    app.run_steps(4);
    assert!(shows(&app, "The second screen didn't start"));
    way(&mut app, "under the card about the second screen");

    ipad.leave();
    app.run_steps(4);
    way(&mut app, "away");
    PIPELINE_STATS.lock().pipeline_running = false;
    app.run_steps(4);
    way(&mut app, "under the card about the stream");
    PIPELINE_STATS.lock().pipeline_running = true;
    app.run_steps(4);
    press(&mut app, "Connect another iPad");
    way(&mut app, "while another iPad is awaited");
}

/// From before an update of this app: only its name is known.
fn an_ipad_without_settings_still_has_its_picture(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    pc.save(SettingsFile {
        last_ipad: Some(KnownIpad {
            id: 7,
            name: IPAD.into(),
            ..Default::default()
        }),
        ..second_screen()
    });
    let mut app = window(&shared(), SMALLEST, 1.0);
    press(&mut app, "iPad settings");
    assert!(shows(
        &app,
        "Open EternalMonitor on your iPad to see its settings here"
    ));
    assert!(!shows(&app, TOUCH));
    app.get_by_role_and_label(Role::Button, "Smoother").click();
    app.run_steps(4);
    assert_eq!(pc.saved().picture, Some(Picture::Smoother));
    snapshot(&mut app, "device-unknown");
    results.extend_harness(&mut app);
}

fn an_older_app_has_its_own_settings(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    connect(&shared, FEATURES & !FEATURE_DEVICE_SETTINGS);
    let mut app = window(&shared, SMALLEST, 1.0);
    press(&mut app, "iPad settings");
    assert!(shows(
        &app,
        "Update EternalMonitor on your iPad to change more here"
    ));
    assert!(!shows(&app, TOUCH));
    app.get_by_label("Sharper");
    snapshot(&mut app, "device-older");
    results.extend_harness(&mut app);
}

fn one_that_shows_only_buttons_is_no_older_app(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    assert!(shows(&app, "Text size"));
    ipad.leave();
    connect(&shared, FEATURE_DECK | FEATURE_ONLY_DECK);
    app.run_steps(4);
    assert!(shows(&app, "Connected over Wi-Fi"));
    assert!(shows(&app, "Test iPad has your buttons"));
    assert!(!shows(
        &app,
        "Update EternalMonitor on your iPad to change more here"
    ));
    // As they were last, and nothing about a picture it doesn't show.
    assert!(disabled(&app, Role::CheckBox, TOUCH));
    assert!(!shows(&app, "Text size"));
    snapshot(&mut app, "device-buttons");
    results.extend_harness(&mut app);

    // The way here is beside the buttons as well.
    press(&mut app, "Back");
    assert!(shows(&app, "Change the buttons"));
    press(&mut app, "iPad settings");

    // It shows the screen again.
    let mut ipad = Ipad::new(&shared);
    app.run_steps(4);
    click(&mut app, Role::CheckBox, TOUCH);
    assert_eq!(ipad.answer(), [(DEVICE_TOUCH, vec![DEVICE_ON])]);
}

fn an_ipad_that_is_not_paired_keeps_its_settings(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    shared.pairing.lock().configure(false, TOKEN);
    let mut ipad = Ipad::new(&shared);
    ipad.said.flags = 0;
    ipad.said.preferred_fps = 60;
    ipad.said.settings.clear();
    ipad.say();
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    assert!(shows(
        &app,
        "Touch and drawing are in this iPad's own Settings"
    ));
    assert!(!shows(&app, TOUCH));
    // The hint leads to where the setting is.
    app.get_by_role_and_label(Role::Button, "Smoother").click();
    app.run_steps(4);
    let on_the_ipad =
        "On your iPad, open EternalMonitor's Settings and set Frame rate to Automatic or 120.";
    assert!(shows(&app, on_the_ipad));
    snapshot(&mut app, "device-not-paired");
    results.extend_harness(&mut app);

    // With the iPad's frame rate on the page, it is under More.
    ipad.leave();
    let mut ipad = Ipad::new(&shared);
    ipad.said.preferred_fps = 60;
    ipad.set(DEVICE_FRAME_RATE, vec![60]);
    ipad.say();
    app.run_steps(4);
    let here = "Under More, set Frame rate on this iPad to Automatic or 120.";
    assert!(shows(&app, here));
}

fn what_counts_for_every_ipad_says_so_once_there_are_two(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let _ipad = Ipad::new(&shared);
    let mut app = window(&shared, vec2(820.0, 1300.0), 1.0);
    press(&mut app, "iPad settings");
    press(&mut app, "More");
    app.run_steps(8);
    let marked = |app: &Harness<'_, AnalyzerApp>| -> Vec<&'static str> {
        let marks: Vec<_> = app.query_all_by_label("All iPads").collect();
        let rows = [
            "Picture",
            "Text size",
            "Mirror this monitor",
            "Second screen size",
            "Orientation",
            "Frame rate limit",
            "Frame rate on this iPad",
            "Quality limit",
            "Show live numbers",
        ];
        let is_marked = |row: &&str| {
            app.query_all_by_label(row).any(|title| {
                let (title, near) = (title.rect(), 24.0);
                let beside = |mark: egui::Rect| {
                    (mark.center().y - title.center().y).abs() < 4.0
                        && (0.0..near).contains(&(mark.left() - title.right()))
                };
                marks.iter().any(|mark| beside(mark.rect()))
            })
        };
        assert_eq!(
            rows.iter().filter(|row| is_marked(row)).count(),
            marks.len()
        );
        rows.into_iter().filter(is_marked).collect()
    };
    let foot =
        |app: &Harness<'_, AnalyzerApp>, text: &str| app.query_by_label_contains(text).is_some();
    let one = "This PC keeps the picture, the second screen and both limits.";
    let several = "Marked rows are the same for every device that uses this PC.";
    assert_eq!(marked(&app), [""; 0]);
    assert!(foot(&app, one) && !foot(&app, several));
    let windows = "\"Let Windows choose\" counts for every iPad.";
    assert!(!foot(&app, windows));

    another_one_too(&shared, 8);
    app.run_steps(4);
    assert_eq!(
        marked(&app),
        [
            "Picture",
            "Mirror this monitor",
            "Orientation",
            "Frame rate limit",
            "Quality limit",
        ]
    );
    assert!(foot(&app, several) && !foot(&app, one));
    assert!(foot(&app, windows));
    snapshot(&mut app, "device-of-two");
    // Forgotten, there is only the one that comes back.
    shared.pairing.lock().ipads.forget();
    app.run_steps(4);
    assert_eq!(marked(&app), [""; 0]);
    assert!(!foot(&app, windows));
    results.extend_harness(&mut app);
}

fn the_page_fits_in_every_language(pc: &Pc) {
    use eternal_host::i18n::{self, Lang};
    let written = |text| i18n::logical(i18n::tr(text)).unwrap_or(i18n::tr(text));
    pc.afresh();
    let shared = shared();
    let ipad = Ipad::new(&shared);
    another_one_too(&shared, 8);
    for lang in Lang::ALL {
        pc.save(SettingsFile {
            language: Some(lang.code().into()),
            ..second_screen()
        });
        i18n::activate(lang);
        let mut app = window(&shared, vec2(SMALLEST.x, 2200.0), 1.0);
        ipad.say();
        app.run_steps(4);
        press(&mut app, written("iPad settings"));
        press(&mut app, written("More"));
        app.run_steps(8);
        nothing_is_covered(&app, SMALLEST.x, &format!("{}, the iPad", lang.code()));
    }
    i18n::activate(Lang::En);
}

/// Everything the two pages had before they were one, by its AutomationId:
/// first what is about the iPad, then what is about this app. What was moved
/// is in the first part; nothing else changed its side, and one row its name.
fn every_row_there_was_is_still_there(pc: &Pc) {
    use Role::{Button, CheckBox, ComboBox, Label, Link, RadioButton, Slider};
    const IPAD_HAD: &Rows = &[
        (
            Button,
            &[
                "Rename",
                "Mouse",
                "Touchscreen",
                "Automatic",
                "Sharper",
                "Smoother",
                "Apple Pencil",
                "Finger",
                "30",
                "60",
                "120",
                "Ctrl",
                "Win",
            ],
        ),
        (
            CheckBox,
            &[
                "Touch controls this PC",
                "Keep the screen on",
                "Drawing mode",
                "Show live numbers",
            ],
        ),
        (Slider, &["Drawing area"]),
        (RadioButton, &["More room", "Normal", "Bigger text"]),
        (
            Label,
            &[
                "Fingers work as",
                "Picture",
                "Text size",
                "Draw with",
                // It was "Frame rate".
                "Frame rate on this iPad",
                "⌘ key acts as",
            ],
        ),
    ];
    const MOVED: &Rows = &[
        (
            ComboBox,
            &[
                "Frame rate limit",
                "Quality limit",
                "Second screen size",
                "Mirror this monitor",
            ],
        ),
        (Button, &["Landscape", "Portrait", "Refresh displays"]),
        (Label, &["Orientation"]),
    ];
    const APP_HAD: &Rows = &[
        (
            Button,
            &[
                "Open",
                "Forget",
                "On your iPhone or iPad",
                "Fix a problem",
                "Show",
                "Write to us",
                "See what is shared",
                "Performance",
                "Copy address",
                "New code",
                "Restart",
                "Stop",
                "Check now",
                "Reset",
                "Enjoying EternalMonitor?",
            ],
        ),
        (
            CheckBox,
            &[
                "Check for updates automatically",
                "Ask new iPads for a code",
                "Get Beta updates",
                "Share technical details",
                "PC audio",
                "Use the normal window bar",
            ],
        ),
        (
            ComboBox,
            &[
                "Language",
                "Video format",
                "Video encoder",
                "Encoder input",
                "Packet size",
                "Listen on",
                "Window drawing",
            ],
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
                "Tell us what you find",
                "Something not working?",
                "What's new",
                "Send feedback",
                "Frame rate",
                "Delay",
                "Lost data",
                "Data rate",
                "More numbers",
                "Graphics card",
                "Address",
                "Pairing code",
                "USB connection",
                "Streaming",
                "PC audio",
                "Set everything to Automatic",
            ],
        ),
    ];
    pc.afresh();
    let shared = shared();
    let _ipad = Ipad::new(&shared);
    let mut app = window(&shared, vec2(820.0, 3000.0), 1.0);
    press(&mut app, "iPad settings");
    press(&mut app, "More");
    app.run_steps(12);
    assert_eq!(missing(&app, IPAD_HAD), [""; 0]);
    assert_eq!(missing(&app, MOVED), [""; 0]);
    app.get_by_role_and_label(Role::Tab, "This app").click();
    app.run_steps(4);
    press(&mut app, "Advanced");
    app.run_steps(12);
    assert_eq!(missing(&app, APP_HAD), [""; 0]);
    // Each has one place.
    let moved: usize = MOVED.iter().map(|(_, names)| names.len()).sum();
    assert_eq!(missing(&app, MOVED).len(), moved);
}

/// The iPad `id` has used this PC as well as the one that is connected.
fn another_one_too(shared: &SharedControl, id: u64) {
    let connected = shared.session.lock().client_info().unwrap().device_id;
    let now = eternal_host::ipads::now_s();
    let mut pairing = shared.pairing.lock();
    for ipad in [id, connected] {
        pairing.ipads.seen(ipad, false, now);
    }
}

/// Both pages of settings in every state, to look at: `EM_UI_REVIEW_DIR` says
/// where to.
#[test]
#[ignore = "writes review images; run explicitly"]
fn review_settings() {
    use egui_kittest::kittest::By;
    use eternal_host::i18n::{self, Lang};
    let folder = PathBuf::from(std::env::var("EM_UI_REVIEW_DIR").expect("EM_UI_REVIEW_DIR"));
    let pc = Pc::new();
    let save = |page: &mut Harness<'_, AnalyzerApp>, name: &str| {
        page.run_steps(12);
        let path = folder.join(format!("{name}.png"));
        page.render().unwrap().save(path).unwrap();
    };
    // By its name in English, whatever the language.
    let go = |page: &mut Harness<'_, AnalyzerApp>, id: &str| {
        let wanted = id.to_owned();
        let by = By::new().predicate(move |node| {
            node.author_id() == Some(&wanted)
                && matches!(node.role(), Role::Button | Role::Tab | Role::ComboBox)
        });
        page.get(by).click();
        page.run_steps(12);
    };
    let one = |lang: Option<Lang>| SettingsFile {
        language: lang.map(|lang| lang.code().into()),
        last_ipad: Some(KnownIpad {
            id: 7,
            name: IPAD.into(),
            ..Default::default()
        }),
        ..second_screen()
    };
    const TALL: Vec2 = vec2(820.0, 1720.0);
    for lang in [None, Some(Lang::De), Some(Lang::Ar)] {
        let code = lang.map_or("en", |lang| lang.code());
        pc.save(one(lang));
        let shared = shared();
        let ipad = Ipad::new(&shared);
        for (size, name) in [(OPENS, "normal"), (SMALLEST, "smallest"), (TALL, "tall")] {
            let mut page = window(&shared, size, 1.0);
            ipad.say();
            go(&mut page, "iPad settings");
            if size == TALL {
                go(&mut page, "More");
            }
            save(&mut page, &format!("{code}-device-{name}"));
            go(&mut page, "This app");
            if size == TALL {
                go(&mut page, "Advanced");
            }
            save(&mut page, &format!("{code}-app-{name}"));
        }
        ipad.leave();
    }
    i18n::activate(Lang::En);

    // It is away, and none has ever been here.
    pc.save(one(None));
    let shared = shared();
    let ipad = Ipad::new(&shared);
    let mut page = window(&shared, OPENS, 1.0);
    ipad.leave();
    go(&mut page, "iPad settings");
    save(&mut page, "en-device-away");
    // Two use this PC.
    let second = Ipad::named(&shared, 8, "Living room iPad");
    another_one_too(&shared, 7);
    save(&mut page, "en-device-two");
    let mut page = window(&shared, vec2(820.0, 1300.0), 1.0);
    go(&mut page, "iPad settings");
    go(&mut page, "More");
    save(&mut page, "en-device-two-tall");
    // A name with no room beside the rest, and while it is typed.
    second.leave();
    let long = "The big iPad on the drawing table in the studio upstairs";
    let named = Ipad::named(&shared, 9, long);
    let mut page = window(&shared, SMALLEST, 1.0);
    go(&mut page, "iPad settings");
    save(&mut page, "en-device-long-name");
    press(&mut page, "Rename");
    save(&mut page, "en-device-typing");
    named.leave();
    let mut page = window(&shared, SMALLEST, 1.0);
    go(&mut page, "iPad settings");
    save(&mut page, "en-device-long-name-away");
    pc.afresh();
    let shared = self::shared();
    let mut page = window(&shared, OPENS, 1.0);
    go(&mut page, "Settings");
    save(&mut page, "en-app-none");
    go(&mut page, "iPad tab");
    save(&mut page, "en-device-none");
}
