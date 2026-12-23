#![cfg(target_os = "macos")]
//! The connected iPad's page, driven through AccessKit, with a picture of
//! every state in `snapshots/device-*.png`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit::Role, vec2, Key, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::arrangement::Screen;
use eternal_host::control::{CaptureTarget, GuiControl, SharedControl, CAPTURE_VIRTUAL_SENTINEL};
use eternal_host::gui::AnalyzerApp;
use eternal_host::pairing::Pairing;
use eternal_host::screen_controls::Asker;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::*;

const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
const IPAD: &str = "Test iPad";
const TOUCH: &str = "Touch controls this PC";
const CHANGED: &str = "Changed since last time, not on this PC";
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
        .build_eframe(|cc| AnalyzerApp::new(cc, control));
    harness.run_steps(4);
    harness
}

fn wifi() -> PeerId {
    PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)))
}

/// An iPad with its second screen up, and the session it has.
fn connect(shared: &SharedControl, features: u16) -> u32 {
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
        device_name: IPAD.into(),
        device_id: 7,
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
    session: u32,
    said: DeviceState,
}

impl Ipad {
    fn new(shared: &SharedControl) -> Self {
        let settings = [
            (DEVICE_TOUCH, DEVICE_OFF),
            (DEVICE_SCREEN_ON, DEVICE_ON),
            (DEVICE_DRAW_WITH, DRAW_PENCIL),
            (DEVICE_DRAWING_AREA, 100),
            (DEVICE_FRAME_RATE, 0),
            (DEVICE_LIVE_NUMBERS, DEVICE_OFF),
            (DEVICE_COMMAND_KEY, COMMAND_CONTROL),
            (DEVICE_DRAWING_MODE, DEVICE_OFF),
        ]
        .map(|(kind, value)| (kind, vec![value]));
        let name = (DEVICE_NAME, IPAD.as_bytes().to_vec());
        let ipad = Self {
            shared: shared.clone(),
            session: connect(shared, FEATURES),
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
            device: 7,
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
    harness.query_by_label(text).is_some()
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
    a_name_is_typed_here(&pc, &mut results);
    an_ipad_that_is_away_can_only_be_read(&pc, &mut results);
    what_changed_meanwhile_is_marked(&pc, &mut results);
    an_ipad_that_leaves_halfway_changed_nothing(&pc, &mut results);
    an_older_app_has_its_own_settings(&pc, &mut results);
    an_ipad_that_is_not_paired_has_no_page(&pc);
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
    assert!(switch(&app, TOUCH), "before the iPad answers");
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
    assert!(shows(&app, "That change didn't work"));
    assert!(shows(&app, "Test iPad stays as it was."));

    // Everything under Advanced.
    app.get_by_role_and_label(Role::Button, "Advanced")
        .scroll_to_me();
    app.run_steps(4);
    app.get_by_role_and_label(Role::Button, "Advanced").click();
    app.run_steps(4);
    app.get_by_label("Win").scroll_to_me();
    app.run_steps(4);
    snapshot(&mut app, "device-advanced");
    // The first press takes the note above away, which moves the page.
    app.get_by_label("Win").click();
    app.run_steps(8);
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

fn a_name_is_typed_here(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    press(&mut app, "Rename");
    let field = app.get_by_role_and_label(Role::TextInput, "Name of this iPad");
    assert!(field.accesskit_node().is_focused());
    app.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    app.event(egui::Event::Text("  Studio iPad ".into()));
    snapshot(&mut app, "device-rename");
    app.key_press(Key::Enter);
    app.run_steps(4);
    assert!(shows(&app, "Studio iPad"));
    assert_eq!(ipad.answer(), [(DEVICE_NAME, b"Studio iPad".to_vec())]);
    app.run_steps(2);
    assert!(shows(&app, "Studio iPad"));

    press(&mut app, "Rename");
    app.event(egui::Event::Text("x".into()));
    app.key_press(Key::Escape);
    app.run_steps(4);
    assert!(shows(&app, "Studio iPad"));
    assert!(ipad.answer().is_empty());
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
        known.is_some_and(|known| known.settings.len() == 9 && known.last_seen.is_some())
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
    let touch = app.get_by_role_and_label(Role::CheckBox, TOUCH);
    assert!(touch.accesskit_node().is_disabled());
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

fn an_ipad_that_leaves_halfway_changed_nothing(pc: &Pc, results: &mut SnapshotResults) {
    pc.afresh();
    let shared = shared();
    let ipad = Ipad::new(&shared);
    let mut app = window(&shared, OPENS, 1.0);
    press(&mut app, "iPad settings");
    click(&mut app, Role::CheckBox, TOUCH);
    ipad.leave();
    app.run_steps(4);
    assert!(shows(&app, "Touch was not turned on"));
    assert!(shows(
        &app,
        "Test iPad went away first. Nothing changed on it."
    ));
    assert!(!switch(&app, TOUCH));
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

fn an_ipad_that_is_not_paired_has_no_page(pc: &Pc) {
    pc.afresh();
    let shared = shared();
    let mut ipad = Ipad::new(&shared);
    ipad.said.flags = 0;
    ipad.said.settings.clear();
    ipad.say();
    let app = window(&shared, OPENS, 1.0);
    assert!(app
        .query_by_role_and_label(Role::Button, "iPad settings")
        .is_none());
}
