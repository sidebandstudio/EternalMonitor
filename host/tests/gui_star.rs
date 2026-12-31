#![cfg(target_os = "macos")]
//! The GitHub star as people meet it: the button that is always there, and
//! the question that comes twice at most, right after a stream ended well.
//! Driven through AccessKit, with pictures in `snapshots/star-*.png`.

use std::path::PathBuf;
use std::time::Instant;

use eframe::egui::{self, accesskit::Role, vec2, Id, Key, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::arrangement::Screen;
use eternal_host::control::{
    CaptureTarget, GuiControl, SharedControl, SupervisorCommand, CAPTURE_VIRTUAL_SENTINEL,
};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::local_time;
use eternal_host::pairing::Pairing;
use eternal_host::settings::{KnownIpad, SettingsFile};
use eternal_host::star::StarAsk;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{
    ByeReason, ControlMessage, Hello2, ReceiverReport, StreamConfig, FEATURE_CHECKS_UPDATES,
    FEATURE_SCREEN_CONTROLS, FEATURE_TABLET,
};

/// The window as it first opens, and the smallest it gets.
const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
const QR_KEY: [u8; 16] = [0x11; 16];
const IPAD: &str = "Test iPad";
const REPOSITORY: &str = "https://github.com/sidebandstudio/EternalMonitor";

const TITLE: &str = "Enjoying EternalMonitor?";
const WHOLE: &str =
    "Enjoying EternalMonitor? It's free and open source. A GitHub star goes a long way";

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
        let dir = std::env::temp_dir().join(format!("eternal-gui-star-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
        // This test never touches the user's real settings.
        std::env::set_var("APPDATA", &dir);
        std::env::set_var("HOME", &dir);
        std::env::set_var("COMPUTERNAME", "DESK-PC");
        Self { dir }
    }

    fn opens(&self, settings: SettingsFile) -> SharedControl {
        SettingsFile {
            capture_display: Some(CAPTURE_VIRTUAL_SENTINEL.into()),
            last_ipad: Some(KnownIpad {
                id: 7,
                name: IPAD.into(),
                ..Default::default()
            }),
            check_for_updates: false,
            ..settings
        }
        .save()
        .unwrap();
        let mut stats = PipelineStats::new();
        stats.listen_addr = "192.0.2.10:9876".into();
        stats.pipeline_running = true;
        stats.capture_resolution = (1920, 1080);
        stats.usb_service_reachable = true;
        *PIPELINE_STATS.lock() = stats;
        eternal_host::firewall::set_test_report(None);
        let shared = SharedControl::new(9876, 15_000_000);
        shared.pairing.lock().configure(true, TOKEN);
        // The same QR code in every picture.
        shared.pairing.lock().set_test_qr_key(QR_KEY);
        *shared.capture_target.lock() = CaptureTarget::from_setting(Some(CAPTURE_VIRTUAL_SENTINEL));
        shared.desk.seen(0, vec![pc_screen(0, 1920, 1080)], None);
        shared
    }

    fn saved(&self) -> SettingsFile {
        let file = self.dir.join("EternalMonitor/settings.json");
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }
}

/// Three days with a long stream, today the last.
fn used() -> SettingsFile {
    SettingsFile {
        star_ask: StarAsk {
            days: 3,
            last_day: local_time::today(),
            ..Default::default()
        },
        ..Default::default()
    }
}

fn window_on(
    platform: Platform,
    shared: &SharedControl,
    size: Vec2,
    scale: f32,
    dt: f32,
) -> Harness<'static, AnalyzerApp> {
    let (supervisor_tx, commands) = std::sync::mpsc::channel::<SupervisorCommand>();
    std::mem::forget(commands);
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
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, platform));
    harness.run_steps(4);
    harness
}

fn window(shared: &SharedControl) -> Harness<'static, AnalyzerApp> {
    window_on(Platform::Windows, shared, OPENS, 1.0, 1.0 / 4.0)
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

fn hello() -> ControlMessage {
    ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 12,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: 3 | FEATURE_CHECKS_UPDATES | FEATURE_TABLET | FEATURE_SCREEN_CONTROLS,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: IPAD.into(),
        device_id: 7,
        preferred_fps: 60,
        auth_token: TOKEN,
        pairing_code: 0,
    })
}

/// The iPad connects and shows its picture.
fn live(shared: &SharedControl) {
    let peer = PeerId::usb(7);
    let mut session = shared.session.lock();
    let actions = session.handle_control(peer, 0, hello(), &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, Some(peer));
    let id = session.session_id().unwrap();
    let report = ControlMessage::ReceiverReport(ReceiverReport {
        stream_epoch: 1,
        frames_complete: 40,
        frags_received: 900,
        rtt_ms_x10: 32,
        ..Default::default()
    });
    session.handle_control(peer, id, report, &Fixture(shared), Instant::now());
    drop(session);
    eternal_host::capture::second_screen::set_test_second_screen(shared);
}

/// The iPad says goodbye, for `why`.
fn leaves(shared: &SharedControl, why: ByeReason) {
    let mut session = shared.session.lock();
    let id = session.session_id().unwrap();
    let bye = ControlMessage::Bye(why);
    session.handle_control(PeerId::usb(7), id, bye, &Fixture(shared), Instant::now());
    assert!(session.session_id().is_none());
}

fn shows(harness: &Harness<'_, AnalyzerApp>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
}

/// A stream that ends for `why`, and the three seconds after it.
fn stream_ends(shared: &SharedControl, home: &mut Harness<'_, AnalyzerApp>, why: ByeReason) {
    live(shared);
    home.run_steps(8);
    assert!(!shows(home, TITLE), "never during a stream");
    leaves(shared, why);
    home.run_steps(12);
}

/// The window's own clock goes on by `seconds`, in small steps.
fn wait(harness: &mut Harness<'_, AnalyzerApp>, seconds: f32, dt: f32) {
    harness.run_steps((seconds / dt).ceil() as usize);
}

fn opened(harness: &Harness<'_, AnalyzerApp>) -> Option<String> {
    let commands = &harness.output().platform_output.commands;
    commands.iter().find_map(|command| match command {
        egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
        _ => None,
    })
}

/// "Star on GitHub" is in the card and at the foot. The card's is the later.
fn star_of_the_card(harness: &Harness<'_, AnalyzerApp>) {
    let mut all: Vec<_> = harness
        .get_all_by_role_and_label(Role::Button, "Star on GitHub")
        .collect();
    assert_eq!(all.len(), 2);
    all.sort_by(|a, b| a.rect().right().total_cmp(&b.rect().right()));
    all[1].click();
}

fn snapshot(harness: &mut Harness<'_, AnalyzerApp>, name: &str) {
    harness.run_steps(4);
    harness.snapshot(name);
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn a_star_is_asked_for_twice_at_most() {
    let pc = Pc::new();
    let mut results = SnapshotResults::new();
    the_button_is_always_there(&pc, &mut results);
    it_asks_after_a_stream_that_ended_well(&pc, &mut results);
    not_now_and_escape_are_the_same(&pc);
    an_end_nobody_saw_is_kept(&pc);
    a_star_ends_it_for_good(&pc, &mut results);
    it_stays_away(&pc);
    it_goes_when_something_else_comes(&pc);
    it_moves_and_turns_round(&pc);
    other_sizes_languages_and_a_mac(&pc, &mut results);
    eternal_host::i18n::activate(eternal_host::i18n::Lang::En);
    std::fs::remove_dir_all(&pc.dir).unwrap();
}

fn the_button_is_always_there(pc: &Pc, results: &mut SnapshotResults) {
    let shared = pc.opens(SettingsFile::default());
    let mut home = window(&shared);
    home.get_by_role_and_label(Role::Button, "Star on GitHub");
    live(&shared);
    home.run_steps(8);
    home.get_by_role_and_label(Role::Button, "Star on GitHub")
        .click();
    home.step();
    assert_eq!(opened(&home).as_deref(), Some(REPOSITORY));
    home.run_steps(4);
    assert!(pc.saved().star_clicked);
    leaves(&shared, ByeReason::UserDisconnect);
    snapshot(&mut home, "star-clicked");

    // It still opens the page, and so does Help.
    home.get_by_role_and_label(Role::Button, "Star on GitHub")
        .click();
    home.step();
    assert_eq!(opened(&home).as_deref(), Some(REPOSITORY));
    home.get_by_label("Help").click();
    home.run_steps(4);
    let help = home.get_all_by_role_and_label(Role::Button, "Star on GitHub");
    help.min_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
        .unwrap()
        .click();
    home.step();
    assert_eq!(opened(&home).as_deref(), Some(REPOSITORY));
    results.extend_harness(&mut home);
}

fn it_asks_after_a_stream_that_ended_well(pc: &Pc, results: &mut SnapshotResults) {
    let shared = pc.opens(used());
    let mut home = window(&shared);
    assert!(!shows(&home, TITLE), "not when the window opens");
    live(&shared);
    home.run_steps(8);
    leaves(&shared, ByeReason::UserDisconnect);
    home.run_steps(7);
    assert!(!shows(&home, TITLE), "two seconds later");
    home.run_steps(4);
    assert!(shows(&home, TITLE));
    // One question to a screen reader, which hears it when there is a pause.
    let card = home.get_by_role_and_label(Role::Group, WHOLE);
    assert_eq!(card.accesskit_node().live(), egui::accesskit::Live::Polite);
    // On one line, and spoken without the smiley.
    let body = home.get_by_label(WHOLE.strip_prefix(TITLE).unwrap().trim());
    assert!(body.rect().height() < 25.0, "{:?}", body.rect());
    assert!(home.ctx.memory(|memory| memory.focused()).is_none());
    snapshot(&mut home, "star-question");
    assert_eq!(pc.saved().star_ask.asked, 1);
    // The page under it goes on as before.
    home.get_by_label("Connect another device").click();
    home.run_steps(4);
    assert!(shows(&home, "Back to Test iPad") && shows(&home, TITLE));

    home.get_by_label("Not now").click();
    home.run_steps(4);
    assert!(!shows(&home, TITLE));
    let kept = pc.saved().star_ask;
    assert_eq!((kept.asked, kept.not_before), (1, 13));
    stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
    assert!(!shows(&home, TITLE), "not twice on one day");
    results.extend_harness(&mut home);
}

fn not_now_and_escape_are_the_same(pc: &Pc) {
    let shared = pc.opens(SettingsFile {
        star_ask: StarAsk {
            days: 13,
            asked: 1,
            asked_on: 20260101,
            not_before: 13,
            ..used().star_ask
        },
        ..Default::default()
    });
    let mut home = window(&shared);
    stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
    assert!(shows(&home, TITLE), "after ten further days");
    home.key_press(Key::Escape);
    home.run_steps(4);
    assert!(!shows(&home, TITLE));
    assert_eq!(pc.saved().star_ask.asked, 2);
}

fn minimised(home: &mut Harness<'_, AnalyzerApp>, minimised: bool) {
    let windows = &mut home.input_mut().viewports;
    windows.entry(egui::ViewportId::ROOT).or_default().minimized = Some(minimised);
}

/// Most people lock the iPad or leave the app, with this window minimised.
fn an_end_nobody_saw_is_kept(pc: &Pc) {
    let shared = pc.opens(used());
    let mut home = window(&shared);
    stream_ends(&shared, &mut home, ByeReason::AppBackground);
    wait(&mut home, 17.0, 0.25);
    assert!(!shows(&home, TITLE), "it may be back in a moment");
    // It is back. Its own end counts, not the one before.
    live(&shared);
    home.run_steps(4);
    leaves(&shared, ByeReason::AppBackground);
    wait(&mut home, 20.0, 0.25);
    assert!(!shows(&home, TITLE));
    wait(&mut home, 3.0, 0.25);
    assert!(shows(&home, TITLE));

    for why in [ByeReason::UserDisconnect, ByeReason::AppBackground] {
        let shared = pc.opens(used());
        let mut home = window(&shared);
        live(&shared);
        home.run_steps(8);
        minimised(&mut home, true);
        leaves(&shared, why);
        wait(&mut home, 60.0, 0.25);
        assert!(!shows(&home, TITLE), "{why:?}");
        assert_eq!(pc.saved().star_ask.asked, 0);
        minimised(&mut home, false);
        home.run_steps(7);
        assert!(!shows(&home, TITLE), "two seconds after it is seen");
        home.run_steps(4);
        assert!(shows(&home, TITLE), "{why:?}");
        // Minimising the window again is no answer, and takes nothing away.
        minimised(&mut home, true);
        home.run_steps(8);
        minimised(&mut home, false);
        home.run_steps(4);
        assert!(shows(&home, TITLE));
    }

    // Whoever opens the window to do something is left alone.
    let shared = pc.opens(used());
    let mut home = window(&shared);
    live(&shared);
    home.run_steps(8);
    minimised(&mut home, true);
    leaves(&shared, ByeReason::AppBackground);
    wait(&mut home, 60.0, 0.25);
    minimised(&mut home, false);
    home.run_steps(3);
    home.key_press(Key::Tab);
    wait(&mut home, 10.0, 0.25);
    assert!(!shows(&home, TITLE));
    assert_eq!(pc.saved().star_ask.asked, 0);
}

fn a_star_ends_it_for_good(pc: &Pc, results: &mut SnapshotResults) {
    let shared = pc.opens(used());
    let mut home = window(&shared);
    stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
    star_of_the_card(&home);
    home.step();
    assert_eq!(opened(&home).as_deref(), Some(REPOSITORY));
    snapshot(&mut home, "star-thanks");
    assert!(shows(&home, "Thank you!") && !shows(&home, TITLE));
    wait(&mut home, 3.0, 0.25);
    assert!(!shows(&home, "Thank you!"), "it leaves by itself");
    assert!(pc.saved().star_clicked);
    results.extend_harness(&mut home);
}

fn it_stays_away(pc: &Pc) {
    // Another end than a good one.
    let shared = pc.opens(used());
    let mut home = window(&shared);
    stream_ends(&shared, &mut home, ByeReason::Error);
    wait(&mut home, 30.0, 0.25);
    assert!(!shows(&home, TITLE));
    assert_eq!(pc.saved().star_ask.asked, 0);
    // The star was clicked in an older version, or the feedback question
    // waits, which goes first and has the day for itself.
    let starred = SettingsFile {
        star_clicked: true,
        ..used()
    };
    let feedback = SettingsFile {
        feedback_sessions: 3,
        ..used()
    };
    for settings in [starred, feedback] {
        let shared = pc.opens(settings);
        let mut home = window(&shared);
        stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
        assert!(!shows(&home, TITLE));
        if shows(&home, "How's EternalMonitor working for you? :)") {
            home.get_by_label("Not now").click();
            home.run_steps(4);
            assert_eq!(pc.saved().star_ask.feedback_on, local_time::today());
            stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
            assert!(!shows(&home, TITLE), "not on that day");
        }
    }
    // Another page, somebody who types, and a window nobody sees.
    let shared = pc.opens(used());
    let mut home = window(&shared);
    home.get_by_label("Settings").click();
    home.run_steps(4);
    stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
    home.get_by_label("Back").click();
    wait(&mut home, 5.0, 0.25);
    assert!(!shows(&home, TITLE), "it isn't kept for later");
    live(&shared);
    home.run_steps(4);
    leaves(&shared, ByeReason::UserDisconnect);
    home.run_steps(2);
    home.key_press(Key::Tab);
    wait(&mut home, 5.0, 0.25);
    assert!(!shows(&home, TITLE), "somebody does something");
    assert_eq!(pc.saved().star_ask.asked, 0);
}

fn it_goes_when_something_else_comes(pc: &Pc) {
    for comes in ["Help", "Settings", "a stream"] {
        let shared = pc.opens(used());
        let mut home = window(&shared);
        stream_ends(&shared, &mut home, ByeReason::UserDisconnect);
        assert!(shows(&home, TITLE));
        match comes {
            "a stream" => live(&shared),
            button => home.get_by_label(button).click(),
        }
        home.run_steps(4);
        assert!(!shows(&home, TITLE), "{comes}");
        let kept = pc.saved().star_ask;
        assert_eq!((kept.asked, kept.not_before), (1, 0), "no answer: {comes}");
        assert!(!pc.saved().star_clicked);
    }
}

/// At normal speed, answered while it comes in, and with reduced motion.
fn it_moves_and_turns_round(pc: &Pc) {
    const FRAME: f32 = 1.0 / 60.0;
    let place = |home: &Harness<'_, AnalyzerApp>| {
        let mut title = home.query_all_by_label(TITLE);
        title.next().map(|title| title.rect().top())
    };
    for still in [false, true] {
        let shared = pc.opens(used());
        let mut home = window_on(Platform::Windows, &shared, OPENS, 1.0, FRAME);
        let still_id = Id::new("reduced-motion");
        home.ctx.data_mut(|data| data.insert_temp(still_id, still));
        let comes = |home: &mut Harness<'_, AnalyzerApp>| {
            live(&shared);
            home.run_steps(10);
            leaves(&shared, ByeReason::UserDisconnect);
            let waited = (0..200).position(|_| {
                home.step();
                place(home).is_some()
            });
            assert!((115..=130).contains(&waited.unwrap()), "{waited:?}");
        };
        comes(&mut home);
        let way: Vec<f32> = (0..20)
            .map(|_| {
                home.step();
                place(&home).unwrap()
            })
            .collect();
        let end = *way.last().unwrap();
        if still {
            assert!(way.iter().all(|&at| at == end), "{way:?}");
        } else {
            assert!(way[0] > end + 4.0, "it comes from below: {way:?}");
        }
        assert!(way.windows(2).all(|step| step[1] <= step[0]), "{way:?}");

        // The same again, answered on the way in.
        let shared = pc.opens(used());
        let mut home = window_on(Platform::Windows, &shared, OPENS, 1.0, FRAME);
        home.ctx.data_mut(|data| data.insert_temp(still_id, still));
        live(&shared);
        home.run_steps(10);
        leaves(&shared, ByeReason::UserDisconnect);
        while place(&home).is_none() {
            home.step();
        }
        home.run_steps(3);
        let turned = place(&home).unwrap();
        home.key_press(Key::Escape);
        let mut back = Vec::new();
        for _ in 0..20 {
            home.step();
            back.extend(place(&home));
        }
        assert!((5..15).contains(&back.len()), "{back:?}");
        // One frame goes on up before the key is heard.
        assert!((back[0] - turned).abs() < 3.0, "no jump: {turned} {back:?}");
        let down = &back[1..];
        assert!(down.windows(2).all(|step| step[1] >= step[0]), "{back:?}");
        assert_eq!(pc.saved().star_ask.not_before, 13);
    }
}

fn other_sizes_languages_and_a_mac(pc: &Pc, results: &mut SnapshotResults) {
    let titles = [
        (
            "de",
            Platform::Windows,
            SMALLEST,
            1.0,
            "Gefällt dir EternalMonitor?",
        ),
        (
            "ru",
            Platform::Windows,
            SMALLEST,
            1.5,
            "Нравится EternalMonitor?",
        ),
        (
            "ar",
            Platform::Windows,
            SMALLEST,
            1.5,
            "هل يعجبك EternalMonitor؟",
        ),
        ("en", Platform::Mac, OPENS, 1.0, TITLE),
    ];
    for (language, platform, size, scale, title) in titles {
        let shared = pc.opens(SettingsFile {
            language: Some(language.into()),
            ..used()
        });
        let mut home = window_on(platform, &shared, size, scale, 1.0 / 4.0);
        live(&shared);
        home.run_steps(8);
        leaves(&shared, ByeReason::UserDisconnect);
        home.run_steps(12);
        let said = home.get_all_by_role(Role::Group).any(|group| {
            let label = group.accesskit_node().label().unwrap_or_default();
            label.starts_with(title) && !label.contains(":)")
        });
        assert!(said, "{language}");
        let mac = if platform == Platform::Mac {
            "-mac"
        } else {
            ""
        };
        snapshot(&mut home, &format!("star-question-{language}{mac}"));
        results.extend_harness(&mut home);
    }
}
