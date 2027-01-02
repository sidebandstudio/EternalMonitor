#![cfg(target_os = "macos")]
//! An update as people meet it: the line at the bottom of the window, how it
//! goes, what it says when it goes wrong, and What's new after it. Driven
//! through AccessKit, with a picture of every state in
//! `snapshots/update-*.png` and `snapshots/whats-new-*.png`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self,
    accesskit::{Role, Toggled},
    vec2, Key, Vec2,
};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::arrangement::Screen;
use eternal_host::control::{
    CaptureTarget, GuiControl, SharedControl, SupervisorCommand, CAPTURE_VIRTUAL_SENTINEL,
};
use eternal_host::deck::Deck;
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::pairing::Pairing;
use eternal_host::settings::{KnownIpad, SettingsFile, Welcome};
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{
    ControlMessage, Hello2, ReceiverReport, StreamConfig, FEATURE_CHECKS_UPDATES,
    FEATURE_SCREEN_CONTROLS, FEATURE_TABLET,
};
use serde_json::{json, Value};

/// The window as it first opens, and the smallest it gets.
const OPENS: Vec2 = vec2(820.0, 640.0);
const SMALLEST: Vec2 = vec2(760.0, 560.0);
const TOKEN: [u8; 16] = [0x22; 16];
const QR_KEY: [u8; 16] = [0x11; 16];
const IPAD: &str = "Test iPad";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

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
        let dir = std::env::temp_dir().join(format!("eternal-gui-updates-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
        // This test never touches the user's real settings.
        std::env::set_var("APPDATA", &dir);
        std::env::set_var("HOME", &dir);
        std::env::set_var("COMPUTERNAME", "DESK-PC");
        Self { dir }
    }

    /// The app as somebody opens it who had `before`, with `update` in what it
    /// keeps about updates.
    fn opens(&self, before: Option<&str>, language: &str, update: Value) -> SharedControl {
        SettingsFile {
            capture_display: Some(CAPTURE_VIRTUAL_SENTINEL.into()),
            language: Some(language.into()),
            last_ipad: Some(KnownIpad {
                id: 7,
                name: IPAD.into(),
                ..Default::default()
            }),
            whats_new_seen: before.map(Into::into),
            ..Default::default()
        }
        .save()
        .unwrap();
        std::fs::write(self.state(), update.to_string()).unwrap();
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

    fn state(&self) -> PathBuf {
        self.dir.join("EternalMonitor/update-state.json")
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A release that was found just now.
fn offered() -> Value {
    let news = |reason, first, second, fix| {
        json!({
            "reason": reason,
            "things": [["new", first], ["better", second], ["fixed", fix]],
        })
    };
    json!({
        "checked_at": now(),
        "latest": {
            "version": "99.0.0",
            "installer": "https://github.com/sidebandstudio/EternalMonitor/releases/download/v99.0.0/EternalMonitor-Setup.exe",
            "sha256": "0".repeat(64),
            "news": {
                "en": news(
                    "Your iPhone works as a second screen now.",
                    "Two iPads at once",
                    "The picture is there twice as fast",
                    "The sound comes back after sleep",
                ),
                "de": news(
                    "Dein iPhone geht jetzt auch als zweiter Bildschirm.",
                    "Zwei iPads gleichzeitig",
                    "Das Bild ist doppelt so schnell da",
                    "Der Ton kommt nach dem Ruhezustand zurück",
                ),
                "fr": news(
                    "Votre iPhone sert maintenant de second écran.",
                    "Deux iPad en même temps",
                    "L’image s’affiche deux fois plus vite",
                    "Le son revient après la mise en veille",
                ),
                "ru": news(
                    "Теперь iPhone тоже может быть вторым экраном.",
                    "Два iPad одновременно",
                    "Изображение появляется вдвое быстрее",
                    "Звук возвращается после сна",
                ),
                "ar": news(
                    "يعمل iPhone الآن كشاشة ثانية.",
                    "جهازا iPad في الوقت نفسه",
                    "تظهر الصورة بضعف السرعة",
                    "يعود الصوت بعد السكون",
                ),
            },
        },
    })
}

/// What the app finds after an update from `from` that ended with `result`.
fn ended(pc: &Pc, from: &str, to: &str, result: &str) -> Value {
    let file = pc.dir.join("update-result.txt");
    std::fs::write(&file, result).unwrap();
    json!({ "checked_at": now(), "pending": [from, to], "pending_result": file })
}

/// The window as the program opens it.
fn window(shared: &SharedControl, size: Vec2, scale: f32) -> Harness<'static, AnalyzerApp> {
    let (supervisor_tx, commands): (_, Receiver<SupervisorCommand>) = std::sync::mpsc::channel();
    std::mem::forget(commands);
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
        .build_eframe(|cc| {
            let mut app = AnalyzerApp::for_platform(cc, control, Platform::Windows);
            app.preview_setup_copy();
            app.telling_whats_new()
        });
    harness.run_steps(4);
    harness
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

/// Said in the window, in whichever language it speaks.
fn shows(harness: &Harness<'_, AnalyzerApp>, text: &str) -> bool {
    harness.query_all_by_label(text).next().is_some()
}

fn press(harness: &mut Harness<'_, AnalyzerApp>, button: &str) {
    harness.get_by_role_and_label(Role::Button, button).click();
    harness.run_steps(4);
}

fn snapshot(harness: &mut Harness<'_, AnalyzerApp>, name: &str) {
    harness.run_steps(4);
    harness.snapshot(name);
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn an_update_from_the_offer_to_what_is_new() {
    let pc = Pc::new();
    let mut results = SnapshotResults::new();
    the_offer_says_what_gets_better(&pc, &mut results);
    later_waits_longer_each_time(&pc, &mut results);
    a_long_list_scrolls_in_its_place(&pc, &mut results);
    a_connected_ipad_is_asked_about(&pc, &mut results);
    one_bar_from_the_click_on(&pc, &mut results);
    a_cancelled_update_leaves_the_questions_at_the_end(&pc);
    what_went_wrong_has_one_button(&pc, &mut results);
    a_small_update_is_one_line(&pc, &mut results);
    a_patch_with_new_controls_leaves_home_open(&pc, &mut results);
    a_big_one_shows_whats_new_once(&pc, &mut results);
    a_device_that_asks_for_the_code_comes_before_whats_new(&pc, &mut results);
    the_first_start_comes_before_any_news(&pc, &mut results);
    the_beta_is_one_switch_away(&pc, &mut results);
    the_first_start_has_this_pcs_beta_too(&pc, &mut results);
    the_other_languages_and_sizes(&pc, &mut results);
    eternal_host::i18n::activate(eternal_host::i18n::Lang::En);
}

fn the_offer_says_what_gets_better(pc: &Pc, results: &mut SnapshotResults) {
    let shared = pc.opens(Some(CURRENT), "en", offered());
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "EternalMonitor 99.0 is ready"));
    let closed = "Your iPhone works as a second screen now. Takes about half a minute.";
    assert!(shows(&home, closed));
    let places = |home: &Harness<'_, AnalyzerApp>| {
        ["What's new", "Later", "Update now"].map(|button| {
            let button = home.get_by_role_and_label(Role::Button, button).rect();
            button.translate(vec2(
                0.0,
                -home
                    .get_by_label("EternalMonitor 99.0 is ready")
                    .rect()
                    .top(),
            ))
        })
    };
    let before = places(&home);
    snapshot(&mut home, "update-offer");
    press(&mut home, "What's new");
    assert!(shows(&home, "Two iPads at once"));
    // The best of it stands in the list now, and is not said twice.
    assert!(!shows(&home, closed));
    assert!(!shows(&home, "The sound comes back after sleep"));
    assert_eq!(places(&home), before, "the buttons stay where they are");
    snapshot(&mut home, "update-offer-open");
    press(&mut home, "1 small thing");
    assert!(shows(&home, "The sound comes back after sleep"));
    snapshot(&mut home, "update-offer-fixes");
    // Closed again, also the fixes.
    press(&mut home, "What's new");
    assert!(shows(&home, closed) && !shows(&home, "Two iPads at once"));
    press(&mut home, "What's new");
    assert!(!shows(&home, "The sound comes back after sleep"));
    results.extend_harness(&mut home);
}

/// Nor does it push away the buttons.
fn a_long_list_scrolls_in_its_place(pc: &Pc, results: &mut SnapshotResults) {
    let mut kept = offered();
    let things = kept["latest"]["news"]["en"]["things"]
        .as_array_mut()
        .unwrap();
    things.extend((1..=8).map(|n| json!(["fixed", format!("Something small, number {n}")])));
    let shared = pc.opens(Some(CURRENT), "en", kept);
    let mut home = window(&shared, SMALLEST, 1.0);
    press(&mut home, "What's new");
    press(&mut home, "9 small things");
    let update = home.get_by_role_and_label(Role::Button, "Update now");
    assert!(
        update.rect().top() > SMALLEST.y / 3.0,
        "{:?}",
        update.rect()
    );
    assert!(update.rect().bottom() < SMALLEST.y);
    snapshot(&mut home, "update-offer-long");
    results.extend_harness(&mut home);
}

fn later_waits_longer_each_time(pc: &Pc, results: &mut SnapshotResults) {
    const WEEK: u64 = 7 * 24 * 60 * 60;
    let mut kept = offered();
    for (said, wait) in [
        ("OK. We'll ask again in a week", Some(WEEK)),
        ("OK. We'll ask again in a month", Some(30 * 24 * 60 * 60)),
        ("OK. It waits up there under Update", None),
    ] {
        let shared = pc.opens(Some(CURRENT), "en", kept.clone());
        let mut home = window(&shared, OPENS, 1.0);
        press(&mut home, "Later");
        assert!(shows(&home, said), "{said}");
        if kept["laters"].is_null() {
            snapshot(&mut home, "update-later");
        }
        home.run_steps(40);
        assert!(!shows(&home, said));
        assert!(!shows(&home, "Update now"));
        assert_eq!(shows(&home, "Update"), wait.is_none());
        if let Some(wait) = wait {
            kept["laters"] = json!(kept["laters"].as_u64().unwrap_or(0) + 1);
            kept["later"] = json!(["99.0.0", now() - wait - 1]);
        } else {
            snapshot(&mut home, "update-small-button");
            press(&mut home, "Update");
            assert!(shows(&home, "Update now"));
        }
        results.extend_harness(&mut home);
    }
}

fn a_connected_ipad_is_asked_about(pc: &Pc, results: &mut SnapshotResults) {
    let shared = pc.opens(Some(CURRENT), "en", offered());
    live(&shared);
    let mut home = window(&shared, OPENS, 1.0);
    snapshot(&mut home, "update-offer-connected");
    press(&mut home, "When I'm done");
    assert!(shows(&home, "It updates when you disconnect"));
    snapshot(&mut home, "update-when-done");
    press(&mut home, "Cancel");
    assert!(shows(&home, "Update now"));
    results.extend_harness(&mut home);
}

fn one_bar_from_the_click_on(pc: &Pc, results: &mut SnapshotResults) {
    let shared = pc.opens(Some(CURRENT), "en", offered());
    let mut home = window(&shared, OPENS, 1.0);
    home.state_mut().preview_download(Some(0.55));
    home.run_steps(8);
    assert!(shows(&home, "Getting the new version"));
    snapshot(&mut home, "update-download");
    home.state_mut().preview_download(None);
    home.run_steps(8);
    assert!(shows(&home, "Windows asks in a moment. Click Yes"));
    snapshot(&mut home, "update-windows-asks");
    results.extend_harness(&mut home);
}

/// "Update and close" was cancelled, so the window stays. Closed later, it
/// asks about a microphone that is off by then, and not about the same update.
fn a_cancelled_update_leaves_the_questions_at_the_end(pc: &Pc) {
    let off = Arc::new(AtomicBool::new(false));
    let mut shared = pc.opens(Some(CURRENT), "en", offered());
    shared.deck = Arc::new(Deck::sample_with_a_microphone(off.clone(), false));
    let mut home = window(&shared, OPENS, 1.0);
    // Whether the window stays open when somebody quits.
    let stays = |home: &mut Harness<'_, AnalyzerApp>| {
        let viewports = &mut home.input_mut().viewports;
        let root = viewports.entry(egui::ViewportId::ROOT).or_default();
        root.events.push(egui::ViewportEvent::Close);
        home.run_steps(1);
        let told = &home.output().viewport_output[&egui::ViewportId::ROOT].commands;
        let stays = told.contains(&egui::ViewportCommand::CancelClose);
        home.run_steps(4);
        stays
    };
    assert!(stays(&mut home));
    assert!(shows(&home, "Update before it closes?"));
    press(&mut home, "Update and close");
    assert!(shows(&home, "Getting the new version"));
    press(&mut home, "Cancel");
    assert!(shows(&home, "Update now"));
    assert!(!stays(&mut home), "it was asked about once");
    off.store(true, Ordering::SeqCst);
    assert!(stays(&mut home));
    assert!(shows(&home, "Your microphone is still off."));
    press(&mut home, "Leave it off");
    assert!(!stays(&mut home), "answered");
}

fn what_went_wrong_has_one_button(pc: &Pc, results: &mut SnapshotResults) {
    let went_wrong = [
        ("", "The update was interrupted", "Update again", ""),
        (
            "setup_exit=2\n",
            "Not updated. Windows needs a Yes",
            "Try again",
            "refused",
        ),
        (
            "setup_exit=5\nfiles_in_use=1\n",
            "Another program was using EternalMonitor's files",
            "Update again",
            "",
        ),
        (
            "setup_exit=5\n",
            "Setup couldn't finish",
            "Update again",
            "",
        ),
        (
            "setup_exit=5\ncancelled=1\n",
            "The update was stopped halfway",
            "Update again",
            "",
        ),
        (
            "reason=host-still-open\n",
            "EternalMonitor was still open somewhere else",
            "Try again",
            "",
        ),
    ];
    for (result, says, button, picture) in went_wrong {
        let mut kept = offered();
        let left = ended(pc, CURRENT, "99.0.0", result);
        kept["pending"] = left["pending"].clone();
        kept["pending_result"] = left["pending_result"].clone();
        let shared = pc.opens(Some(CURRENT), "en", kept);
        let mut home = window(&shared, OPENS, 1.0);
        assert!(shows(&home, says), "{result}");
        if result.is_empty() {
            assert!(shows(
                &home,
                "Update again. If that doesn't help, get it from the website."
            ));
            assert!(shows(&home, "Download from the website"));
        }
        if result.contains("files_in_use=1") {
            assert!(shows(&home, "Restart the PC, then update again."));
            assert!(shows(&home, "Download from the website"));
        }
        home.get_by_role_and_label(Role::Button, button);
        if !picture.is_empty() {
            snapshot(&mut home, &format!("update-{picture}"));
        }
        results.extend_harness(&mut home);

        // Not while the iPad shows a picture: that would end.
        live(&shared);
        home.run_steps(4);
        assert!(shows(&home, says) && !shows(&home, button), "{result}");
        if picture == "refused" {
            if let Some(folder) = std::env::var_os("EM_PICTURES") {
                let to = PathBuf::from(folder).join("update-refused-connected.png");
                home.render().unwrap().save(to).unwrap();
            }
        }
        press(&mut home, "When I'm done");
        assert!(shows(&home, "It updates when you disconnect"), "{result}");
        press(&mut home, "Cancel");
        assert!(shows(&home, "Update now") && shared.client_connected());
        shared.disconnect_ipad();
    }
}

fn a_small_update_is_one_line(pc: &Pc, results: &mut SnapshotResults) {
    let kept = ended(pc, CURRENT, CURRENT, "setup_exit=0\n");
    let shared = pc.opens(Some(CURRENT), "en", kept);
    let mut home = window(&shared, OPENS, 1.0);
    // Keep the two-fix example independent of newer announcements.
    home.state_mut().preview_small_update("0.4.0");
    home.run_steps(4);
    assert!(shows(&home, "2 small things"));
    snapshot(&mut home, "update-small");
    home.get_by_role_and_label(Role::Button, "2 small things")
        .click();
    home.run_steps(4);
    snapshot(&mut home, "update-small-open");
    press(&mut home, "OK");
    home.run_steps(4);
    assert!(!shows(&home, "2 small things"));
    results.extend_harness(&mut home);
}

fn a_patch_with_new_controls_leaves_home_open(pc: &Pc, results: &mut SnapshotResults) {
    const BEFORE: &str = "0.4.0";
    const CHANGE: &str = "Pin Deck buttons to a grid and leave empty spaces";
    const UPDATED: &str = "Updated. Everything is as it was";
    let kept = ended(pc, BEFORE, CURRENT, "setup_exit=0\n");
    let shared = pc.opens(Some(BEFORE), "en", kept);
    let mut home = window(&shared, SMALLEST, 1.0);
    assert!(shows(&home, UPDATED));
    assert!(shows(&home, "Ready when you are"));
    let settings = home
        .get_by_role_and_label(Role::Button, "iPad settings")
        .rect();
    assert!(settings.bottom() < SMALLEST.y, "{settings:?}");
    assert!(!shows(&home, "Skip") && !shows(&home, "What's new in EternalMonitor"));
    assert!(!shows(&home, CHANGE));
    snapshot(&mut home, "update-patch");
    press(&mut home, "What's new");
    assert!(shows(&home, CHANGE));
    snapshot(&mut home, "update-patch-open");
    let changes = eternal_host::whats_new::since(Some(BEFORE), CURRENT, Platform::Windows);
    press(&mut home, &eternal_host::i18n::fixes(changes.fixes.len()));
    // The inner fold changes the height of the bottom panel on the next frame.
    // Click at the final position of OK, after the panel has moved.
    home.run_steps(4);
    assert!(shows(
        &home,
        "Retry the second screen after the PC wakes up or unlocks"
    ));
    assert!(!shows(&home, "Your monitors keep their own refresh rate"));
    let ok = home.get_by_role_and_label(Role::Button, "OK").rect();
    home.run_steps(1);
    assert_eq!(home.get_by_role_and_label(Role::Button, "OK").rect(), ok);
    press(&mut home, "OK");
    home.run_steps(4);
    assert!(!shows(&home, UPDATED) && !shows(&home, CHANGE));
    assert!(shows(&home, "Ready when you are"));
    results.extend_harness(&mut home);
    drop(home);
    let mut again = window(&shared, SMALLEST, 1.0);
    assert!(!shows(&again, UPDATED) && !shows(&again, "What's new"));
    results.extend_harness(&mut again);
}

fn a_big_one_shows_whats_new_once(pc: &Pc, results: &mut SnapshotResults) {
    let kept = ended(pc, "0.3.8", CURRENT, "setup_exit=0\n");
    let shared = pc.opens(None, "en", kept);
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "What's new in EternalMonitor"));
    assert!(shows(&home, "Your iPad and your settings are still here."));
    let saved = SettingsFile::load();
    assert_eq!(saved.whats_new_seen.as_deref(), Some(CURRENT));
    // Long enough for the scene to come to its end.
    home.run_steps(80);
    snapshot(&mut home, "whats-new");
    // The fixes are one closed line.
    let changes = eternal_host::whats_new::since(Some("0.3.8"), CURRENT, Platform::Windows);
    let line = eternal_host::i18n::fixes(changes.fixes.len());
    assert!(!shows(&home, "Your monitors keep their own refresh rate"));
    home.get_by_role_and_label(Role::Button, &line).click();
    home.run_steps(4);
    snapshot(&mut home, "whats-new-fixes");
    home.get_by_role_and_label(Role::Button, &line).click();
    home.run_steps(4);
    home.state_mut().preview_many_fixes();
    home.run_steps(2);
    press(&mut home, &eternal_host::i18n::fixes(12));
    // They scroll into sight, and Done stays where it is.
    let done = home.get_by_role_and_label(Role::Button, "Done").rect();
    assert!(done.bottom() < OPENS.y, "{done:?}");
    snapshot(&mut home, "whats-new-many-fixes");
    press(&mut home, "All changes");
    let rows = |kind| home.query_all_by_label(kind).map(|row| row.rect().top());
    let last_new = rows("New").fold(0.0, f32::max);
    assert!(rows("Better").all(|better| better > last_new));
    snapshot(&mut home, "whats-new-changes");
    home.key_press(Key::Escape);
    home.run_steps(4);
    press(&mut home, "Try it");
    // It is left for the page, and one click away.
    press(&mut home, "What's new");
    press(&mut home, "Done");
    assert!(!shows(&home, "What's new"));
    // The page said it already.
    assert!(!shows(&home, "Updated. Everything is as it was"));
    results.extend_harness(&mut home);
    drop(home);
    // Once only.
    let mut again = window(&shared, OPENS, 1.0);
    assert!(!shows(&again, "What's new in EternalMonitor"));
    results.extend_harness(&mut again);
    drop(again);
    // A beta that has already shown the changes leaves only the success line.
    // Otherwise the current release decides between a full page and details on Home.
    let beta = format!("{CURRENT}-beta.20261224.1");
    let big = !eternal_host::whats_new::since(None, CURRENT, Platform::Windows)
        .cards
        .is_empty();
    for (seen, comes) in [(None, true), (Some(beta.as_str()), false)] {
        let kept = ended(pc, &beta, CURRENT, "setup_exit=0\n");
        let shared = pc.opens(seen, "en", kept);
        let mut home = window(&shared, OPENS, 1.0);
        let page = shows(&home, "What's new in EternalMonitor");
        let line = shows(&home, "Updated. Everything is as it was");
        let details = shows(&home, "What's new");
        assert_eq!((page, line), (comes && big, !(comes && big)), "{seen:?}");
        if !big {
            assert_eq!(details, comes, "{seen:?}");
        }
        results.extend_harness(&mut home);
    }
}

/// What's new makes way for the code, and isn't seen by that: it comes back,
/// also with the next start.
fn a_device_that_asks_for_the_code_comes_before_whats_new(pc: &Pc, results: &mut SnapshotResults) {
    const PAGE: &str = "What's new in EternalMonitor";
    const CODE: &str = "Type this code on Test iPad";
    let kept = ended(pc, "0.3.8", CURRENT, "setup_exit=0\n");
    let shared = pc.opens(Some("0.3.8"), "en", kept);
    let ask = |nonce| {
        let mut hello = hello();
        if let ControlMessage::Hello2(hello) = &mut hello {
            hello.client_nonce = nonce;
            hello.auth_token = [0; 16];
        }
        let from = PeerId::udp(([192, 0, 2, 77], 50000).into());
        let mut session = shared.session.lock();
        let actions = session.handle_control(from, 0, hello, &Fixture(&shared), Instant::now());
        assert_eq!(actions.new_target, None);
    };
    let seen = || SettingsFile::load().whats_new_seen;
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, PAGE));
    ask(1);
    home.run_steps(4);
    assert!(shows(&home, CODE) && !shows(&home, PAGE));
    let code = format!("{:06}", shared.pairing.lock().code());
    assert!(shows(&home, &format!("{} {}", &code[..3], &code[3..])));
    assert_eq!(seen().as_deref(), Some("0.3.8"));
    // Nobody here wants that device: the page is back.
    press(&mut home, "That's not my iPad");
    assert!(shows(&home, PAGE));
    assert_eq!(seen().as_deref(), Some(CURRENT));
    ask(2);
    home.run_steps(4);
    assert!(shows(&home, CODE));
    live(&shared);
    home.run_steps(8);
    assert!(!shows(&home, PAGE) && shows(&home, "What's new"));
    results.extend_harness(&mut home);
    drop(home);

    shared.disconnect_ipad();
    let mut again = window(&shared, OPENS, 1.0);
    assert!(shows(&again, PAGE), "nobody has seen it");
    press(&mut again, "Done");
    results.extend_harness(&mut again);
    drop(again);
    let mut last = window(&shared, OPENS, 1.0);
    assert!(!shows(&last, PAGE) && !shows(&last, "What's new"));
    results.extend_harness(&mut last);
}

/// A new install has the first start and nothing about versions until that is
/// over. Somebody who comes from 0.3.9 has What's new and no first start.
fn the_first_start_comes_before_any_news(pc: &Pc, results: &mut SnapshotResults) {
    let first = || {
        let mut settings = SettingsFile::default();
        settings.start_new_install(true);
        settings
    };
    let shared = pc.opens(None, "en", offered());
    first().save().unwrap();
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Skip") && shows(&home, "Code for the app"));
    let offer = "EternalMonitor 99.0 is ready";
    assert!(!shows(&home, "What's new in EternalMonitor") && !shows(&home, "What's new"));
    assert!(!shows(&home, offer));
    let saved = SettingsFile::load();
    assert_eq!(saved.welcome, Welcome::GetApp);
    assert_eq!(saved.whats_new_seen.as_deref(), Some(CURRENT));
    // What is under way stands above the path.
    home.state_mut().preview_download(Some(0.4));
    home.run_steps(8);
    let bar = home.get_by_role(Role::ProgressIndicator).rect();
    let skip = home.get_by_label("Skip").rect();
    assert!(bar.bottom() < skip.top() && skip.bottom() < OPENS.y);
    let code = home.get_by_label("I have it already").rect();
    assert!(code.bottom() < bar.top(), "{code:?} and {bar:?}");
    snapshot(&mut home, "update-first-start");
    results.extend_harness(&mut home);
    drop(home);

    // The offer has waited for its end.
    let shared = pc.opens(None, "en", offered());
    first().save().unwrap();
    let mut home = window(&shared, OPENS, 1.0);
    press(&mut home, "Skip");
    assert!(!shows(&home, "Code for the app") && shows(&home, offer));
    results.extend_harness(&mut home);
    drop(home);

    // Updated before the first picture: still nothing but the first start.
    let kept = ended(pc, "0.3.9", CURRENT, "setup_exit=0\n");
    let shared = pc.opens(None, "en", kept.clone());
    let mut settings = first();
    settings.whats_new_seen = None;
    settings.save().unwrap();
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Skip") && !shows(&home, "What's new in EternalMonitor"));
    press(&mut home, "Skip");
    assert!(!shows(&home, "Updated. Everything is as it was") && !shows(&home, "What's new"));
    results.extend_harness(&mut home);
    drop(home);

    // As 0.3.9 left it.
    let shared = pc.opens(None, "en", kept);
    let old = r#"{"bitrate_mbps":15,"target_fps":60,"start_on_boot":false,"tour_due":false}"#;
    std::fs::write(pc.dir.join("EternalMonitor/settings.json"), old).unwrap();
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "What's new in EternalMonitor") && !shows(&home, "Skip"));
    press(&mut home, "Done");
    assert!(!shows(&home, "Skip") && !shows(&home, "Code for the app"));
    results.extend_harness(&mut home);
}

/// Off until somebody asks for it, also where the settings are older than the
/// switch and say `beta_updates`.
fn the_beta_is_one_switch_away(pc: &Pc, results: &mut SnapshotResults) {
    const SWITCH: &str = "Get Beta updates";
    let shared = pc.opens(Some(CURRENT), "en", json!({ "checked_at": now() }));
    assert!(SettingsFile::load().beta_updates);
    let mut home = window(&shared, vec2(820.0, 760.0), 1.0);
    press(&mut home, "Settings");
    let switch = home.get_by_role_and_label(Role::CheckBox, SWITCH);
    assert_eq!(switch.accesskit_node().toggled(), Some(Toggled::False));
    switch.scroll_to_me();
    home.run_steps(4);
    home.get_by_role_and_label(Role::Button, "On your iPhone or iPad")
        .click();
    home.run_steps(8);
    home.get_by_label("Point its camera at the code.")
        .scroll_to_me();
    snapshot(&mut home, "settings-beta");
    home.get_by_role_and_label(Role::CheckBox, SWITCH).click();
    home.run_steps(4);
    assert!(SettingsFile::load().try_beta);
    home.get_by_role_and_label(Role::CheckBox, SWITCH).click();
    home.run_steps(4);
    let saved = SettingsFile::load();
    assert!(!saved.try_beta && !saved.beta_updates);
    results.extend_harness(&mut home);
}

/// Only beside the Beta for the iPad, and without a step of its own.
fn the_first_start_has_this_pcs_beta_too(pc: &Pc, results: &mut SnapshotResults) {
    const TOO: &str = "Get the Beta on this PC too";
    let shared = pc.opens(None, "en", json!({ "checked_at": now() }));
    let mut first = SettingsFile::default();
    first.start_new_install(true);
    first.save().unwrap();
    let mut home = window(&shared, OPENS, 1.0);
    assert!(shows(&home, "Skip") && !shows(&home, TOO));
    home.get_by_label("Get the app: Beta").click();
    home.run_steps(20);
    snapshot(&mut home, "home-first-beta-too");
    press(&mut home, TOO);
    assert!(SettingsFile::load().try_beta);
    assert!(!shows(&home, TOO) && shows(&home, "I have it already"));
    home.get_by_label("Get the app: App Store").click();
    home.run_steps(20);
    assert!(SettingsFile::load().try_beta, "asked for is asked for");
    results.extend_harness(&mut home);
}

fn the_other_languages_and_sizes(pc: &Pc, results: &mut SnapshotResults) {
    for (language, name) in [
        ("de", "german"),
        ("fr", "french"),
        ("ru", "russian"),
        ("ar", "arabic"),
    ] {
        let shared = pc.opens(Some(CURRENT), language, offered());
        live(&shared);
        let mut home = window(&shared, SMALLEST, 1.0);
        snapshot(&mut home, &format!("update-offer-{name}"));
        results.extend_harness(&mut home);
        drop(home);
        let kept = ended(pc, "0.3.8", CURRENT, "setup_exit=0\n");
        let shared = pc.opens(None, language, kept);
        let mut home = window(&shared, SMALLEST, 1.0);
        home.run_steps(80);
        snapshot(&mut home, &format!("whats-new-{name}"));
        results.extend_harness(&mut home);
    }
}
