#![cfg(target_os = "macos")]
//! "Fix it" from the button to the report, driven through AccessKit on a PC
//! in memory, with a picture of every state in `snapshots/fix-*.png`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit::Live, accesskit::Role, vec2, Key, Vec2};
use egui_kittest::kittest::{AccessKitNode, By, NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::control::{
    CaptureTarget, GuiControl, SharedControl, SupervisorCommand, VddStatus,
    CAPTURE_VIRTUAL_SENTINEL,
};
use eternal_host::fix::stand_in::{healthy, StandIn, World};
use eternal_host::fix::{Before, Card, Facts, Firewall, Problem, Resume, ResumeStage, Setting};
use eternal_host::gpu_preference::{refuse_test_changes, set_test_value, Preference};
use eternal_host::gui::{set_fix_pc, AnalyzerApp, Platform};
use eternal_host::i18n::Lang;
use eternal_host::pairing::Pairing;
use eternal_host::picture::Picture;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{
    ControlMessage, Hello2, ReceiverReport, StreamConfig, FEATURE_CHECKS_UPDATES,
};

/// The window as it first opens, and the smallest it gets.
const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
const LOOKING: &str = "Looking for the problem";
const TRYING: &str = "Trying to fix it";
const SCREEN_BACK: &str = "Fixed. Your second screen is back";
const SMOOTH: &str = "Fixed. The picture is smooth again";
const RIGHT_NOW: &str = "Is the picture right now?";
const NOT_FIXED: &str = "We couldn't fix this one";
const ALL_BACK: &str = "Everything is back how it was. Send it to us and a person will look.";
const STILL: &str = "It's still not right";

type Window = Harness<'static, AnalyzerApp>;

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

// ── The PC and its iPad ─────────────────────────────────────────────────────

fn settings() -> SettingsFile {
    SettingsFile {
        check_for_updates: false,
        capture_display: Some(CAPTURE_VIRTUAL_SENTINEL.into()),
        new_ipads_normal_text: true,
        bitrate_mbps: 20.0,
        ..Default::default()
    }
}

/// A new launch of the app, with a second screen chosen.
fn afresh() -> SharedControl {
    settings().save().unwrap();
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.pipeline_running = true;
    stats.capture_resolution = (1920, 1080);
    stats.usb_service_reachable = true;
    *PIPELINE_STATS.lock() = stats;
    eternal_host::firewall::set_test_report(None);
    set_fix_pc(None);
    set_test_value(None);
    refuse_test_changes(false);
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    shared.pairing.lock().set_test_qr_key([0x11; 16]);
    *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
    shared.vdd_resolutions.lock().normal_text = true;
    shared
}

fn wifi() -> PeerId {
    PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)))
}

/// An iPad with its second screen up.
fn live(shared: &SharedControl) {
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 12,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: 3 | FEATURE_CHECKS_UPDATES,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: "Test iPad".into(),
        device_id: 7,
        preferred_fps: 60,
        auth_token: TOKEN,
        pairing_code: 0,
    });
    let actions =
        shared
            .session
            .lock()
            .handle_control(wifi(), 0, hello, &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, Some(wifi()));
    shows_pictures(shared, 40);
    eternal_host::capture::second_screen::set_test_second_screen(shared);
}

/// The iPad says that `pictures` reached it, and that it shows them.
fn shows_pictures(shared: &SharedControl, pictures: u32) {
    let mut session = shared.session.lock();
    let id = session.session_id().unwrap();
    session.handle_control(
        wifi(),
        id,
        ControlMessage::ReceiverReport(ReceiverReport {
            stream_epoch: 1,
            frames_complete: pictures,
            frags_received: 900,
            rtt_ms_x10: 32,
            decode_fps_x10: 600,
            ..Default::default()
        }),
        &Fixture(shared),
        Instant::now(),
    );
}

/// The PC a repair sees, instead of the one the test runs on.
fn stand_in(facts: Facts) -> StandIn {
    let pc = StandIn::new(facts);
    set_fix_pc(Some(pc.clone()));
    pc
}

/// A second screen that only starts at the smaller size.
fn too_large(facts: &mut Facts) {
    facts.second.status = VddStatus::Failed;
    facts.second.proven = None;
}

fn other_card() -> Option<Card> {
    Some(Card {
        preference: Preference::PowerSaving,
        name: "AMD Radeon Graphics".into(),
    })
}

/// What the app leaves for its next start when it changes the graphics card.
fn resumed(stage: ResumeStage) -> SettingsFile {
    let text = |key: &str| serde_json::json!({ "key": key, "values": [] });
    let lines = serde_json::json!([
        {
            "step": "Restart",
            "title": text("Restarting the picture"),
            "result": ["Bad", text("Froze again")],
        },
        {
            "step": "OtherCard",
            "title": text("The other graphics card"),
            "note": text("This PC has two"),
        },
    ]);
    SettingsFile {
        fix_resume: Some(Resume {
            problem: Problem::Picture,
            lines: serde_json::from_value(lines).unwrap(),
            card: "AMD Radeon Graphics".into(),
            froze: true,
            before: Before {
                wrote: Some("GpuPreference=1;".into()),
                ..Default::default()
            },
            stage,
        }),
        ..settings()
    }
}

// ── The window ──────────────────────────────────────────────────────────────

fn window(shared: &SharedControl, size: Vec2, dt: f32) -> (Window, Receiver<SupervisorCommand>) {
    let (supervisor_tx, commands) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.0)
        .with_step_dt(dt)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    harness.run_steps(4);
    (harness, commands)
}

fn open(shared: &SharedControl) -> Window {
    window(shared, OPENS, 1.0 / 4.0).0
}

/// What a script finds by its English name, in every language.
fn id(name: &str) -> By<'_> {
    By::new().predicate(move |node| match node.author_id() {
        Some(id) => id == name,
        None => name_of(node).as_deref() == Some(name),
    })
}

fn name_of(node: &AccessKitNode<'_>) -> Option<String> {
    if node.role() == Role::Label {
        node.value()
    } else {
        node.label()
    }
}

fn shows(h: &Window, text: &str) -> bool {
    h.query_all(id(text)).next().is_some()
}

/// The repair runs on its own thread: waits until the window shows `text`.
fn until(h: &mut Window, text: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while !shows(h, text) {
        assert!(Instant::now() < end, "{text:?} never came: {:?}", texts(h));
        std::thread::sleep(Duration::from_millis(3));
        h.run_steps(1);
    }
    h.run_steps(4);
}

/// Whether a screen reader says it by itself once it shows.
fn is_read_out(h: &Window, text: &str) -> bool {
    h.get(id(text)).accesskit_node().live() != Live::Off
}

fn texts(h: &Window) -> Vec<String> {
    h.root()
        .children_recursive()
        .filter_map(|node| name_of(&node.accesskit_node()))
        .collect()
}

fn click(h: &mut Window, name: &str) {
    h.get(id(name).role(Role::Button)).click();
    h.run_steps(4);
}

fn help(h: &mut Window) {
    click(h, "Help");
    click(h, "Fix a problem");
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(3));
    }
}

/// Lets a held PC's time go on until `there`, where it stands still again.
fn passes_until(pc: &StandIn, what: &str, there: impl Fn(&World) -> bool) {
    wait_for(what, || {
        if there(&pc.0.lock()) {
            return true;
        }
        pc.pass(Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(12));
        false
    });
}

fn snapshot(h: &mut Window, results: &mut SnapshotResults, name: &str) {
    // A repair takes as many frames as its thread needs. What turns or
    // breathes stands at the same place in every picture.
    static TAKEN: AtomicU32 = AtomicU32::new(0);
    let taken = TAKEN.fetch_add(1, Ordering::Relaxed) + 1;
    h.input_mut().time = Some(f64::from(taken) * 1000.0);
    // Where the last button was depends on how far the page had scrolled.
    h.event(egui::Event::PointerGone);
    h.run_steps(1);
    h.input_mut().time = None;
    h.run_steps(6);
    h.snapshot(name);
    results.extend_harness(h);
}

/// What the last frames handed to Windows: links to open and texts to copy.
fn handed_over(h: &Window) -> (Vec<String>, Vec<String>) {
    let (mut links, mut copies) = (Vec::new(), Vec::new());
    for command in &h.output().platform_output.commands {
        match command {
            egui::OutputCommand::OpenUrl(open) => links.push(open.url.clone()),
            egui::OutputCommand::CopyText(text) => copies.push(text.clone()),
            _ => {}
        }
    }
    (links, copies)
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn fix_it_from_the_button_to_the_report() {
    let dir = std::env::temp_dir().join(format!("eternal-gui-fix-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("COMPUTERNAME", "DESK-PC");
    let mut results = SnapshotResults::new();
    a_second_screen_comes_back_smaller_and_undo_takes_that_back(&mut results);
    a_second_screen_that_is_on_asks_what_the_person_sees(&mut results);
    the_firewall_is_announced_and_stays_open(&mut results);
    a_no_to_windows_leads_back(&mut results);
    the_cable_waits_for_its_app(&mut results);
    what_only_the_person_can_do_has_one_button(&mut results);
    settings_leads_here_and_back();
    a_setting_is_saved_once_it_helped();
    what_nobody_saw_is_saved_on_done(&mut results);
    a_weak_connection_is_said_first(&mut results);
    what_stays_after_stop_is_said(&mut results);
    what_could_not_go_back_is_named(&mut results);
    stop_in_the_middle_leaves_nothing_changed();
    what_did_not_help_becomes_a_report(&mut results);
    the_other_card_needs_a_restart(&mut results);
    a_start_on_the_other_card_goes_on(&mut results);
    a_start_that_never_finished_puts_the_card_back(&mut results);
    a_picture_that_keeps_freezing_offers_the_repair(&mut results);
    the_keyboard_is_enough(&mut results);
    reduced_motion_stands_still();
    it_fits_in_every_language(&mut results);
    std::fs::remove_dir_all(&dir).unwrap();
    results.unwrap();
}

fn a_second_screen_comes_back_smaller_and_undo_takes_that_back(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    *shared.vdd_status.lock() = VddStatus::Failed;
    let mut facts = healthy();
    too_large(&mut facts);
    let pc = stand_in(facts);
    {
        let mut world = pc.0.lock();
        world.starts = Box::new(|facts| facts.second.size == Some((2048, 1536)));
        world.held = true;
    }
    let mut h = open(&shared);
    click(&mut h, "Fix it");
    until(&mut h, "EternalMonitor is running");
    assert!(shows(&h, LOOKING));
    assert!(shows(&h, "Check 1 of 5. You can keep working."));
    assert!(
        shows(&h, "Starting it at a smaller size"),
        "what comes next"
    );
    // The stream runs, and the driver is there: the third check waits.
    for _ in 0..2 {
        std::thread::sleep(Duration::from_millis(30));
        pc.pass(Duration::from_millis(500));
    }
    until(&mut h, "Step 3 of 5.");
    assert!(shows(&h, TRYING), "it changes something from here on");
    assert!(shows(&h, "Installed"));
    snapshot(&mut h, results, "fix-looking");

    pc.0.lock().held = false;
    until(&mut h, SCREEN_BACK);
    assert!(
        shows(&h, "No picture"),
        "what didn't help stays in the list"
    );
    let changed = "Second screen size is now 2048 × 1536";
    assert!(shows(&h, changed));
    assert_eq!(pc.0.lock().saved, [Setting::Size((2048, 1536))]);
    *shared.vdd_status.lock() = VddStatus::Active;
    snapshot(&mut h, results, "fix-done");

    click(&mut h, "Undo");
    until(&mut h, "Everything is back how it was");
    assert!(!shows(&h, changed));
    assert_eq!(pc.0.lock().facts.second.size, Some((2732, 2048)));
    assert_eq!(pc.0.lock().saved.last(), Some(&Setting::Size((2732, 2048))));
    click(&mut h, "Done");
    assert!(shows(&h, "Test iPad is your second screen"), "home again");
    results.extend_harness(&mut h);
}

fn a_second_screen_that_is_on_asks_what_the_person_sees(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    let pc = stand_in(healthy());
    let mut h = open(&shared);
    let ask = |h: &mut Window| {
        help(h);
        click(h, "The second screen doesn't appear");
        until(h, "Your second screen is on");
        click(h, STILL);
        until(h, "What do you see on your iPad?");
    };
    ask(&mut h);
    assert!(is_read_out(&h, "What do you see on your iPad?"));
    snapshot(&mut h, results, "fix-sees");
    click(&mut h, "It's on the wrong side");
    until(&mut h, "Put your iPad on the other side");
    snapshot(&mut h, results, "fix-side");
    click(&mut h, "Open the home page");
    assert!(shows(&h, "Test iPad is your second screen"));

    ask(&mut h);
    click(&mut h, "Everything is too small or too large");
    until(&mut h, "Pick another text size");
    click(&mut h, "Open the home page");
    assert!(shows(&h, "Text size"), "as it says");
    assert!(pc.0.lock().acts.is_empty(), "nothing was tried for these");

    ask(&mut h);
    click(&mut h, "The picture is frozen");
    until(&mut h, RIGHT_NOW);
    assert!(shows(&h, "Restarting the picture"));
    click(&mut h, "Back");

    // With the keyboard: the first answer is where it goes on.
    help(&mut h);
    click(&mut h, "The second screen doesn't appear");
    until(&mut h, STILL);
    tab_to(&mut h, STILL);
    enter(&mut h);
    until(&mut h, "What do you see on your iPad?");
    let black = id("Nothing, it stays black").role(Role::Button);
    assert!(h.get(black).is_focused());
    enter(&mut h);
    until(&mut h, RIGHT_NOW);
    assert!(shows(&h, "Another video format"));
    results.extend_harness(&mut h);
}

fn blocked_by_the_firewall() -> SharedControl {
    use eternal_host::firewall::{judge, set_test_report, Profile, Rule, PRIVATE};
    let shared = afresh();
    let exe = std::path::Path::new(r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe");
    let network = Profile {
        bit: PRIVATE,
        on: true,
        block_all_inbound: false,
    };
    let rule = Rule::unscoped(&exe.to_string_lossy(), false, PRIVATE);
    let report = judge(&[network], &[rule], exe, 9876, true, |_| None);
    set_test_report(Some(report));
    shared
}

fn nobody_connected() -> Facts {
    Facts {
        ipad: None,
        ..healthy()
    }
}

fn the_firewall_is_announced_and_stays_open(results: &mut SnapshotResults) {
    let shared = blocked_by_the_firewall();
    let pc = stand_in(Facts {
        firewall: Firewall::BlocksApp(9876),
        ..nobody_connected()
    });
    let mut h = open(&shared);
    assert!(shows(
        &h,
        "Windows asks for your permission once. You can keep using your PC."
    ));
    click(&mut h, "Fix it");
    // The card has said it, so nothing asks again.
    until(&mut h, "Fixed. Your iPad can reach this PC");
    let allowed = "Windows Firewall now allows EternalMonitor";
    assert!(shows(&h, allowed));

    // Undo needs Windows' permission as well, and a No changes nothing.
    click(&mut h, "Undo");
    until(&mut h, "Windows will ask for your permission");
    click(&mut h, "Not now");
    until(&mut h, allowed);
    assert_eq!(pc.0.lock().facts.firewall, Firewall::Open);

    // Something else is wrong too: the repair stays, and says so.
    click(&mut h, STILL);
    until(&mut h, NOT_FIXED);
    assert!(!shows(&h, ALL_BACK), "the firewall isn't how it was");
    assert!(shows(&h, allowed));
    click(&mut h, "Undo");
    until(&mut h, "Continue");
    click(&mut h, "Continue");
    until(&mut h, NOT_FIXED);
    until(&mut h, ALL_BACK);
    assert_eq!(pc.0.lock().facts.firewall, Firewall::BlocksApp(9876));
    results.extend_harness(&mut h);
}

fn a_no_to_windows_leads_back(results: &mut SnapshotResults) {
    let shared = afresh();
    let pc = stand_in(Facts {
        firewall: Firewall::BlocksApp(9876),
        ..nobody_connected()
    });
    let mut h = open(&shared);
    // Not announced here: it asks first.
    click(&mut h, "My iPad can't find this PC");
    until(&mut h, "Windows will ask for your permission");
    assert!(shows(&h, "Needs you"));
    assert!(is_read_out(
        &h,
        "Click Yes in the window that comes up. This goes on by itself."
    ));
    snapshot(&mut h, results, "fix-permission");
    assert!(pc.0.lock().set.is_empty());
    click(&mut h, "Not now");
    until(&mut h, "Scan the code");

    pc.0.lock().refuses = Some(eternal_host::fix::Refused::Declined);
    click(&mut h, "My iPad can't find this PC");
    until(&mut h, "Continue");
    click(&mut h, "Continue");
    until(&mut h, "Scan the code");
    assert!(pc.0.lock().set.is_empty());
    results.extend_harness(&mut h);
}

fn the_cable_waits_for_its_app(results: &mut SnapshotResults) {
    let shared = afresh();
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.usb_service_reachable = false;
        (stats.usb_cabled_devices, stats.usb_ipads) = (1, 1);
    }
    let pc = stand_in(Facts {
        cabled: 1,
        ..nobody_connected()
    });
    pc.0.lock().held = true;
    let mut h = open(&shared);
    assert!(shows(
        &h,
        "The Microsoft Store opens. You can keep using your PC."
    ));
    click(&mut h, "Get Apple Devices");
    // The first two checks.
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(30));
        pc.pass(Duration::from_millis(500));
    }
    until(
        &mut h,
        "Install it from the page that opened. This goes on by itself.",
    );
    // A screen reader says what to do now, not only the title.
    assert!(is_read_out(
        &h,
        "Install it from the page that opened. This goes on by itself."
    ));
    assert!(is_read_out(&h, TRYING));
    snapshot(&mut h, results, "fix-cable");
    pc.0.lock().held = false;
    until(&mut h, "Your cable is ready");
    results.extend_harness(&mut h);
}

fn what_only_the_person_can_do_has_one_button(results: &mut SnapshotResults) {
    let shared = afresh();
    let pc = stand_in(Facts {
        online: false,
        ..nobody_connected()
    });
    let mut h = open(&shared);
    help(&mut h);
    for problem in [
        "My iPad can't find this PC",
        "The cable doesn't work",
        "The second screen doesn't appear",
        "The picture freezes, lags or looks wrong",
        "Something else",
    ] {
        h.get(id(problem).role(Role::Button));
    }
    snapshot(&mut h, results, "fix-question");
    click(&mut h, "Something else");
    until(&mut h, "This PC isn't on a network");
    assert!(shows(&h, "Open network settings"));
    snapshot(&mut h, results, "fix-needs-you");

    // Repaired meanwhile: the same check once more.
    pc.0.lock().facts.online = true;
    click(&mut h, "Check again");
    until(&mut h, "Nothing is wrong on this PC");
    click(&mut h, "Don't send");
    assert!(shows(&h, "Scan the code"));

    // Another mode is chosen here and now, and home shows how that goes.
    let shared = afresh();
    live(&shared);
    let mut facts = healthy();
    too_large(&mut facts);
    facts.second.unsupported = true;
    stand_in(facts);
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The second screen doesn't appear");
    until(&mut h, "This PC can't add a second screen");
    click(&mut h, "Use Mirror");
    assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);
    assert!(shows(&h, "Test iPad shows this screen"));
    results.extend_harness(&mut h);
}

fn settings_leads_here_and_back() {
    let shared = afresh();
    live(&shared);
    stand_in(healthy());
    let mut h = open(&shared);
    click(&mut h, "Settings");
    click(&mut h, "Fix a problem");
    assert!(shows(&h, "What's going wrong?"));
    click(&mut h, "Back");
    assert!(shows(&h, "Something not working?"));
}

fn a_setting_is_saved_once_it_helped() {
    let shared = afresh();
    SettingsFile {
        target_fps: 120,
        bitrate_mbps: 15.0,
        picture: Some(Picture::Smoother),
        ..settings()
    }
    .save()
    .unwrap();
    let saved = || {
        let saved = SettingsFile::load();
        (saved.target_fps, saved.bitrate_mbps, saved.picture)
    };
    live(&shared);
    let pc = stand_in(Facts {
        target_fps: 120,
        bitrate_bps: 15_000_000,
        ..healthy()
    });
    pc.0.lock().freezes = Box::new(|facts| facts.bitrate_bps > 12_000_000);
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, SMOOTH);
    assert!(shows(&h, "The picture quality is lower now"));
    // Smoother stands for its own numbers, so it isn't chosen any more.
    // Below 10 Mbps it is lower only for now.
    assert_eq!(pc.0.lock().facts.bitrate_bps, 7_500_000);
    assert_eq!(saved(), (60, 10.0, None));
    click(&mut h, "Undo");
    until(&mut h, "Everything is back how it was");
    assert_eq!(saved(), (120, 15.0, Some(Picture::Smoother)));
    assert!(!shows(&h, "Restart now"), "no other question");
}

/// The picture never stopped, so only the person can say whether it is right.
/// What was tried is saved when they do.
fn what_nobody_saw_is_saved_on_done(results: &mut SnapshotResults) {
    for right in [true, false] {
        let shared = afresh();
        live(&shared);
        let pc = stand_in(healthy());
        let mut h = open(&shared);
        help(&mut h);
        click(&mut h, "The picture freezes, lags or looks wrong");
        until(&mut h, RIGHT_NOW);
        assert!(!shows(&h, "Undo"), "a restart changes nothing");
        click(&mut h, STILL);
        until(&mut h, "Lowering the quality");
        until(&mut h, RIGHT_NOW);
        assert!(shows(&h, "The picture quality is lower now"));
        if right {
            snapshot(&mut h, results, "fix-right-now");
        }
        assert!(pc.0.lock().saved.is_empty());
        click(&mut h, if right { "Done" } else { "Back" });
        let (limit, saved) = if right {
            (10_000_000, vec![Setting::Bitrate(10_000_000)])
        } else {
            (20_000_000, vec![])
        };
        wait_for("it is decided", || {
            let world = pc.0.lock();
            world.saved == saved && world.facts.bitrate_bps == limit
        });
        h.run_steps(2);
        let bitrate = SettingsFile::load().bitrate_mbps;
        assert_eq!(bitrate, limit as f32 / 1_000_000.0);
        results.extend_harness(&mut h);
    }
}

fn a_weak_connection_is_said_first(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    let mut facts = healthy();
    facts.ipad.as_mut().unwrap().link = Some((10_000, 0, 0, 900));
    let pc = stand_in(facts);
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, "The connection to your iPad is weak");
    snapshot(&mut h, results, "fix-weak");
    assert!(pc.0.lock().acts.is_empty(), "nothing was tried yet");
    click(&mut h, "Try to fix it anyway");
    until(&mut h, RIGHT_NOW);
    assert_eq!(pc.0.lock().acts.len(), 1);

    // Closer to the router: the same check finds nothing to say.
    click(&mut h, "Back");
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, "Check again");
    pc.0.lock().facts.ipad.as_mut().unwrap().link = Some((10_000, 0, 0, 60));
    click(&mut h, "Check again");
    until(&mut h, RIGHT_NOW);
    results.extend_harness(&mut h);
}

/// Windows changed something while the person stopped. That needs Windows'
/// permission to go back, so the page comes back and says so.
fn what_stays_after_stop_is_said(results: &mut SnapshotResults) {
    let shared = afresh();
    let pc = stand_in(Facts {
        firewall: Firewall::BlocksApp(9876),
        ..nobody_connected()
    });
    pc.0.lock().busy = true;
    let mut h = open(&shared);
    click(&mut h, "My iPad can't find this PC");
    until(&mut h, "Continue");
    click(&mut h, "Continue");
    until(&mut h, "Click Yes when Windows asks.");
    click(&mut h, "Back");
    assert!(shows(&h, "Scan the code"), "home at once");
    pc.0.lock().busy = false;
    until(&mut h, "You stopped, but one change stays");
    let allowed = "Windows Firewall now allows EternalMonitor";
    assert!(shows(&h, allowed));
    assert!(!shows(&h, STILL) && !shows(&h, "Checking"), "it ended");
    snapshot(&mut h, results, "fix-stays");
    click(&mut h, "Undo");
    until(&mut h, "Continue");
    click(&mut h, "Continue");
    until(&mut h, "Everything is back how it was");
    assert_eq!(pc.0.lock().facts.firewall, Firewall::BlocksApp(9876));
    click(&mut h, "Done");
    assert!(shows(&h, "Scan the code"));
    results.extend_harness(&mut h);
}

fn what_could_not_go_back_is_named(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    let pc = stand_in(healthy());
    pc.0.lock().freezes = Box::new(|_| true);
    pc.0.lock().sticks_once = true;
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, NOT_FIXED);
    assert!(!shows(&h, ALL_BACK));
    assert!(shows(&h, "The picture quality is lower now"));
    assert!(shows(&h, "This couldn't be put back."));
    snapshot(&mut h, results, "fix-stuck");
    click(&mut h, "Undo");
    until(&mut h, ALL_BACK);
    assert_eq!(pc.0.lock().facts.bitrate_bps, 20_000_000);
    results.extend_harness(&mut h);
}

fn stop_in_the_middle_leaves_nothing_changed() {
    for way_out in ["Stop", "Back"] {
        let shared = afresh();
        live(&shared);
        let pc = stand_in(healthy());
        pc.0.lock().freezes = Box::new(|_| true);
        pc.0.lock().held = true;
        let mut h = open(&shared);
        help(&mut h);
        click(&mut h, "The picture freezes, lags or looks wrong");
        passes_until(&pc, "the lower quality", |world| {
            world.facts.bitrate_bps == 10_000_000
        });
        until(&mut h, "Lowering the quality");
        click(&mut h, way_out);
        assert!(shows(&h, "Test iPad is your second screen"), "home at once");
        wait_for("the quality goes back", || {
            pc.0.lock().facts.bitrate_bps == 20_000_000
        });
        assert!(pc.0.lock().saved.is_empty());
        assert_eq!(SettingsFile::load().bitrate_mbps, 20.0);
    }
}

fn what_did_not_help_becomes_a_report(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    let pc = stand_in(healthy());
    pc.0.lock().freezes = Box::new(|_| true);
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, NOT_FIXED);
    assert!(shows(&h, ALL_BACK));
    assert_eq!(pc.0.lock().facts.bitrate_bps, 20_000_000);
    assert!(pc.0.lock().saved.is_empty());
    snapshot(&mut h, results, "fix-failed");

    // It can be read first, and says what was chosen.
    click(&mut h, "See the report");
    assert!(shows(&h, "I was trying to: Use a second screen"));
    h.get(id("Draw")).click();
    h.run_steps(4);
    assert!(shows(&h, "I was trying to: Draw"));
    click(&mut h, "Hide the report");
    assert!(!shows(&h, "I was trying to: Draw"));

    h.get(id("Send report").role(Role::Button)).click();
    h.run_steps(1);
    let mut handed = handed_over(&h);
    while handed.0.is_empty() {
        h.run_steps(1);
        handed = handed_over(&h);
    }
    let (links, copies) = handed;
    assert!(links[0].starts_with("mailto:hello@sideband.studio?subject="));
    let copied = &copies[0];
    for said in [
        "I was trying to: Draw",
        "What happened: The picture freezes, lags or looks wrong",
        "- Lowering the quality: Froze again (x)",
        "Setup: Second screen, Wi-Fi, iPad 2420 × 1668 at 120 Hz",
        "-- EternalMonitor log --",
    ] {
        assert!(copied.contains(said), "{said:?} in {copied}");
    }
    until(&mut h, "Your report is ready to send");
    snapshot(&mut h, results, "fix-sent");
    click(&mut h, "Done");
    assert!(shows(&h, "Test iPad is your second screen"));
    results.extend_harness(&mut h);
}

/// A picture that only the other graphics card repairs.
fn only_the_card_helps() -> StandIn {
    let pc = stand_in(healthy());
    let mut world = pc.0.lock();
    world.freezes = Box::new(|_| true);
    world.card = other_card();
    drop(world);
    pc
}

fn the_other_card_needs_a_restart(results: &mut SnapshotResults) {
    // Windows refuses to save it: nothing changed, and the report is next.
    let shared = afresh();
    live(&shared);
    only_the_card_helps();
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, "Try the other graphics card?");
    // The line it is about is in sight, after a long list as well.
    let line = h.get(id("The other graphics card")).rect();
    assert!(line.top() > 0.0 && line.bottom() < OPENS.y, "{line:?}");
    snapshot(&mut h, results, "fix-card");
    click(&mut h, "Restart and try it");
    until(&mut h, NOT_FIXED);
    assert!(shows(&h, ALL_BACK));
    let saved = SettingsFile::load();
    assert_eq!((saved.fix_resume, saved.gpu_switch), (None, None));

    // It is saved, but the app can't restart (as always outside Windows):
    // the setting goes back by itself.
    let own = Some("SwapEffectUpgradeEnable=1;".to_string());
    set_test_value(Some(own.clone()));
    let mut h = open(&shared);
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, "Try the other graphics card?");
    click(&mut h, "Restart and try it");
    until(&mut h, NOT_FIXED);
    assert_eq!(eternal_host::gpu_preference::read_value().unwrap(), own);
    let saved = SettingsFile::load();
    assert_eq!((saved.fix_resume, saved.gpu_switch), (None, None));
    assert!(!shows(&h, eternal_host::relaunch::RESTART_FAILED_TITLE));
    results.extend_harness(&mut h);
}

fn a_start_on_the_other_card_goes_on(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    resumed(ResumeStage::Prove).save().unwrap();
    set_test_value(Some(Some("GpuPreference=1;".into())));
    let pc = stand_in(healthy());
    {
        let mut world = pc.0.lock();
        world.runs_on = Some("AMD Radeon Graphics".into());
        world.held = true;
    }
    let mut h = open(&shared);
    until(&mut h, TRYING);
    assert!(shows(
        &h,
        "Stop puts your graphics card back, and EternalMonitor restarts."
    ));
    // An app that ends now goes back to its own card.
    let stage = || SettingsFile::load().fix_resume.map(|resume| resume.stage);
    assert_eq!(stage(), Some(ResumeStage::Proving));
    pc.0.lock().held = false;
    until(&mut h, SMOOTH);
    assert!(shows(&h, "Froze again"), "what was tried before");
    assert!(shows(&h, "Works"));
    let uses = "EternalMonitor now uses the AMD Radeon Graphics";
    assert!(shows(&h, uses));
    assert!(shows(&h, "Undo restarts EternalMonitor."));
    assert_eq!(
        stage(),
        Some(ResumeStage::Proving),
        "an app that ends without an answer goes back to its own card"
    );
    snapshot(&mut h, results, "fix-card-helped");

    // Undo puts the setting back, and the app restarts.
    click(&mut h, "Undo");
    until(&mut h, "Putting your graphics card back");
    assert_eq!(eternal_host::gpu_preference::read_value().unwrap(), None);
    assert_eq!(stage(), None, "nothing to report about");

    // Done, or a page that closes after it ran for a while: it stays.
    for way_out in ["Done", "Back"] {
        resumed(ResumeStage::Prove).save().unwrap();
        set_test_value(Some(Some("GpuPreference=1;".into())));
        let mut h = open(&shared);
        until(&mut h, SMOOTH);
        assert_eq!(stage(), Some(ResumeStage::Proving));
        click(&mut h, way_out);
        assert_eq!(stage(), None, "{way_out}");
        let value = eternal_host::gpu_preference::read_value().unwrap();
        assert_eq!(value.as_deref(), Some("GpuPreference=1;"));
    }

    // It didn't help after all, but the person picked a card since.
    resumed(ResumeStage::Prove).save().unwrap();
    set_test_value(Some(Some("GpuPreference=1;".into())));
    let mut h = open(&shared);
    until(&mut h, SMOOTH);
    set_test_value(Some(Some("GpuPreference=2;".into())));
    click(&mut h, STILL);
    until(&mut h, NOT_FIXED);
    let value = eternal_host::gpu_preference::read_value().unwrap();
    assert_eq!(value.as_deref(), Some("GpuPreference=2;"));
    assert_eq!(stage(), None);

    // Stop does the same before it is decided.
    resumed(ResumeStage::Prove).save().unwrap();
    set_test_value(Some(Some("GpuPreference=1;".into())));
    pc.0.lock().held = true;
    let mut h = open(&shared);
    click(&mut h, "Stop");
    assert!(shows(&h, "Test iPad is your second screen"));
    assert_eq!(eternal_host::gpu_preference::read_value().unwrap(), None);
    assert_eq!(stage(), None);
    results.extend_harness(&mut h);
}

fn a_start_that_never_finished_puts_the_card_back(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    resumed(ResumeStage::Proving).save().unwrap();
    set_test_value(Some(Some("GpuPreference=1;".into())));
    stand_in(healthy());
    let mut h = open(&shared);
    assert!(shows(&h, "Putting your graphics card back"));
    assert_eq!(eternal_host::gpu_preference::read_value().unwrap(), None);
    // The next start has the report.
    let stage = || SettingsFile::load().fix_resume.map(|resume| resume.stage);
    assert_eq!(stage(), Some(ResumeStage::Back));
    results.extend_harness(&mut h);
    let mut h = open(&shared);
    until(&mut h, NOT_FIXED);
    assert_eq!(stage(), None, "once");

    // Windows doesn't take it back: the page says what is still different.
    resumed(ResumeStage::Proving).save().unwrap();
    set_test_value(Some(Some("GpuPreference=1;".into())));
    refuse_test_changes(true);
    let mut h = open(&shared);
    until(&mut h, NOT_FIXED);
    assert!(!shows(&h, ALL_BACK));
    assert!(shows(&h, "EternalMonitor uses the other graphics card"));
    results.extend_harness(&mut h);

    // The settings can't be written, so every start would find the same note:
    // the card goes back, and the app doesn't restart by itself.
    refuse_test_changes(false);
    resumed(ResumeStage::Proving).save().unwrap();
    set_test_value(Some(Some("GpuPreference=1;".into())));
    let folder = PathBuf::from(std::env::var("APPDATA").unwrap()).join("EternalMonitor");
    let writable = |writable: bool| {
        use std::os::unix::fs::PermissionsExt;
        let mode = if writable { 0o755 } else { 0o555 };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    writable(false);
    let mut h = open(&shared);
    until(&mut h, NOT_FIXED);
    writable(true);
    assert_eq!(eternal_host::gpu_preference::read_value().unwrap(), None);
    assert_eq!(stage(), Some(ResumeStage::Proving), "it wasn't written");
    results.extend_harness(&mut h);
}

/// The iPad has shown `pictures`, and stops so many times.
fn keeps_freezing(h: &mut Window, shared: &SharedControl, pictures: u32, stops: u32) {
    // It reports twice a second, and shows nothing new for two of them.
    for stop in 1..=stops {
        for _ in 0..6 {
            PIPELINE_STATS.lock().encode_frame_count += 30;
            shows_pictures(shared, pictures + stop);
            h.run_steps(1);
            std::thread::sleep(Duration::from_millis(450));
        }
    }
    // The pictures go on, and the iPad's background says nothing.
    shows_pictures(shared, pictures + 60);
    h.run_steps(1);
}

fn a_picture_that_keeps_freezing_offers_the_repair(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    stand_in(healthy());
    let mut h = open(&shared);
    assert!(!shows(&h, "The picture keeps freezing"));
    keeps_freezing(&mut h, &shared, 40, 3);
    until(&mut h, "It stopped 3 times in the last minute.");
    assert!(shows(&h, "Picture keeps freezing"), "on the desk");
    snapshot(&mut h, results, "home-freezes");
    click(&mut h, "Fix it");
    until(&mut h, SMOOTH);
    // It is repaired, and freezes again all the same: on this page as well.
    keeps_freezing(&mut h, &shared, 200, 2);
    click(&mut h, "Done");
    assert!(!shows(&h, "The picture keeps freezing"));

    keeps_freezing(&mut h, &shared, 300, 1);
    until(&mut h, "The picture keeps freezing");
    results.extend_harness(&mut h);
}

/// Tab until `name` has the keyboard.
fn tab_to(h: &mut Window, name: &str) {
    for _ in 0..30 {
        if h.get_all(id(name)).any(|node| node.is_focused()) {
            return;
        }
        h.key_press(Key::Tab);
        h.run_steps(1);
    }
    panic!("Tab never reached {name:?}");
}

fn enter(h: &mut Window) {
    h.key_press(Key::Enter);
    h.run_steps(4);
}

fn the_keyboard_is_enough(results: &mut SnapshotResults) {
    let shared = afresh();
    live(&shared);
    let pc = stand_in(healthy());
    pc.0.lock().freezes = Box::new(|facts| facts.bitrate_bps > 12_000_000);
    pc.0.lock().held = true;
    let mut h = open(&shared);
    help(&mut h);
    tab_to(&mut h, "The picture freezes, lags or looks wrong");
    enter(&mut h);
    until(&mut h, "Stop");
    let focused = |h: &Window, name: &str| h.get(id(name).role(Role::Button)).is_focused();
    assert!(focused(&h, "Stop"), "it goes on from the button pressed");
    pc.0.lock().held = false;
    until(&mut h, SMOOTH);
    assert!(focused(&h, "Done"));
    tab_to(&mut h, STILL);
    enter(&mut h);
    wait_for("the next try", || {
        pc.0.lock().facts.bitrate_bps == 20_000_000
    });
    pc.0.lock().freezes = Box::new(|_| true);
    until(&mut h, NOT_FIXED);
    tab_to(&mut h, "Don't send");
    enter(&mut h);
    assert!(shows(&h, "Test iPad is your second screen"));

    // Whoever is on Back stays there when the repair gets further.
    pc.0.lock().freezes = Box::new(|_| false);
    pc.0.lock().held = true;
    help(&mut h);
    click(&mut h, "The picture freezes, lags or looks wrong");
    until(&mut h, "Stop");
    tab_to(&mut h, "Back");
    pc.0.lock().held = false;
    // It never stopped, so nothing was repaired.
    until(&mut h, RIGHT_NOW);
    assert!(focused(&h, "Back"));
    results.extend_harness(&mut h);
}

/// Nothing turns, fades or slides: two pictures of the same moment, a while
/// apart, are the same.
fn reduced_motion_stands_still() {
    std::env::set_var("ETERNAL_REDUCED_MOTION", "1");
    let shared = afresh();
    live(&shared);
    let pc = stand_in(healthy());
    pc.0.lock().held = true;
    let (mut h, _commands) = window(&shared, OPENS, 1.0 / 60.0);
    std::env::remove_var("ETERNAL_REDUCED_MOTION");
    help(&mut h);
    h.get(id("The picture freezes, lags or looks wrong"))
        .click();
    until(&mut h, "EternalMonitor is running");
    let first = h.render().unwrap();
    h.run_steps(7);
    assert!(first == h.render().unwrap());
    pc.0.lock().held = false;
}

/// Every state at the window's smallest size: nothing is cut off at the
/// sides or under something else.
fn it_fits_in_every_language(results: &mut SnapshotResults) {
    const PICTURES: [&str; 8] = ["en", "ar", "zh-Hans", "hi", "ja", "ko", "ru", "de"];
    for lang in Lang::ALL {
        let code = lang.code();
        let mut state = |h: &mut Window, name: &str, landmark: &str| {
            until(h, landmark);
            h.run_steps(4);
            nothing_is_covered(h, &format!("{code}, {name}"));
            if PICTURES.contains(&code) && matches!(name, "looking" | "failed") {
                snapshot(h, results, &format!("lang-{code}-fix-{name}"));
            }
        };
        let shared = afresh();
        let language = SettingsFile {
            language: Some(code.into()),
            ..settings()
        };
        language.save().unwrap();
        live(&shared);
        let pc = stand_in(healthy());
        {
            let mut world = pc.0.lock();
            world.freezes = Box::new(|_| true);
            world.card = other_card();
            world.held = true;
        }
        let mut h = window(&shared, SMALLEST, 1.0 / 4.0).0;
        help(&mut h);
        state(&mut h, "question", "Something else");
        click(&mut h, "The picture freezes, lags or looks wrong");
        passes_until(&pc, "the first try", |world| !world.set.is_empty());
        state(&mut h, "looking", "Watching the picture for 30 seconds");
        let line = h.get(id("Watching the picture for 30 seconds")).rect();
        assert!(line.bottom() < SMALLEST.y, "{code}: {line:?} is below");
        pc.0.lock().held = false;
        state(&mut h, "card", "Restart and try it");
        let button = h.get(id("Restart and try it")).rect();
        assert!(
            button.top() > 200.0,
            "{code}: {button:?} isn't in its place"
        );
        click(&mut h, "Not now");
        state(&mut h, "failed", NOT_FIXED);
        click(&mut h, "See the report");
        state(&mut h, "report", "Hide the report");
        click(&mut h, "Send report");
        state(&mut h, "sent", "Your report is ready to send");
        click(&mut h, "Done");

        // Something changed, with its Undo.
        pc.0.lock().freezes = Box::new(|facts| facts.bitrate_bps > 12_000_000);
        help(&mut h);
        click(&mut h, "The picture freezes, lags or looks wrong");
        state(&mut h, "done", SMOOTH);
        click(&mut h, "Done");

        // A second screen that is on, and what the person sees on it.
        pc.0.lock().freezes = Box::new(|_| false);
        help(&mut h);
        click(&mut h, "The second screen doesn't appear");
        until(&mut h, STILL);
        click(&mut h, STILL);
        state(&mut h, "sees", "The picture is frozen");
        click(&mut h, "It's on the wrong side");
        state(&mut h, "side", "Open the home page");
        click(&mut h, "Open the home page");

        // The longest advice, and the question before Windows' own.
        pc.0.lock().facts = Facts {
            firewall: Firewall::BlocksAll,
            ..nobody_connected()
        };
        help(&mut h);
        click(&mut h, "My iPad can't find this PC");
        state(
            &mut h,
            "needs you",
            "Windows blocks every connection to this PC",
        );
        pc.0.lock().facts.firewall = Firewall::BlocksApp(9876);
        click(&mut h, "Check again");
        state(&mut h, "permission", "Windows will ask for your permission");
    }
}

/// No text or control reaches past the window's sides or over another.
fn nothing_is_covered(h: &Window, place: &str) {
    let shown: Vec<_> = h
        .root()
        .children_recursive()
        .filter(|node| {
            matches!(
                node.accesskit_node().role(),
                Role::Label | Role::Button | Role::Link | Role::RadioButton
            )
        })
        .map(|node| (name_of(&node.accesskit_node()), node.rect().shrink(0.5)))
        // A line of the report goes on to the right, where it scrolls.
        .filter(|(name, rect)| rect.is_positive() && !name.as_deref().is_some_and(in_the_report))
        .collect();
    assert!(shown.len() > 5, "{place}: {shown:?}");
    for (n, (name, rect)) in shown.iter().enumerate() {
        assert!(
            rect.left() >= 0.0 && rect.right() <= SMALLEST.x,
            "{place}: {name:?} at {rect:?} is cut off"
        );
        for (other, under) in &shown[n + 1..] {
            assert!(
                !rect.intersects(*under),
                "{place}: {name:?} at {rect:?} covers {other:?} at {under:?}"
            );
        }
    }
}

fn in_the_report(name: &str) -> bool {
    name.is_empty()
        || [
            "To: ",
            "Subject: ",
            "I was trying",
            "What happened: ",
            "Checked and",
            "- ",
        ]
        .iter()
        .any(|start| name.starts_with(start))
}

/// One repair, and Stop in the middle of one, frame by frame.
/// `EM_UI_REVIEW_DIR=/tmp/review cargo test -p eternal-host --test gui_fix -- --ignored`
#[test]
#[ignore = "writes review images; run explicitly"]
fn film_a_repair() {
    let out = PathBuf::from(
        std::env::var("EM_UI_REVIEW_DIR").unwrap_or_else(|_| "/tmp/eternal-ui-review".into()),
    );
    let dir = std::env::temp_dir().join(format!("eternal-gui-fix-film-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("COMPUTERNAME", "DESK-PC");
    for (name, stops_at) in [("repair", None), ("stop", Some(180))] {
        let folder = out.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let shared = afresh();
        live(&shared);
        *shared.vdd_status.lock() = VddStatus::Failed;
        let mut facts = healthy();
        too_large(&mut facts);
        let pc = stand_in(facts);
        {
            let mut world = pc.0.lock();
            world.starts = Box::new(|facts| facts.second.size == Some((2048, 1536)));
            world.held = true;
        }
        let (mut h, _commands) = window(&shared, OPENS, 1.0 / 30.0);
        h.run_steps(20);
        for frame in 0..290 {
            if frame == 20 {
                h.get(id("Fix it").role(Role::Button)).click();
            }
            if Some(frame) == stops_at {
                h.get(id("Stop").role(Role::Button)).click();
            }
            if frame > 20 {
                // The repair looks every few thousandths of a second.
                pc.pass(Duration::from_millis(33));
                std::thread::sleep(Duration::from_millis(12));
            }
            if shows(&h, SCREEN_BACK) {
                *shared.vdd_status.lock() = VddStatus::Active;
            }
            h.run_steps(1);
            let image = h.render().expect("render");
            image.save(folder.join(format!("{frame:03}.png"))).unwrap();
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
