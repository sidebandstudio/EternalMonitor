#![cfg(target_os = "macos")]
//! The home page and Settings in eight languages, driven through the
//! English AutomationIds (AccessKit `author_id`) that widgets showing a
//! translation keep in every language. On macOS the system fonts stand in
//! for the Windows ones (see `gui/fonts.rs`).
//!
//! The home page is drawn at the window's smallest size, where it must fit
//! in every language.

use eframe::egui;
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{AccessKitNode, By, NodeT, Queryable};
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::pairing::Pairing;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::supervisor::StreamStatus;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{ControlMessage, Hello2, StreamConfig, FEATURE_CHECKS_UPDATES};

#[path = "support/window.rs"]
mod window;
use window::{name_of, nothing_is_covered};

const LANGUAGES: [&str; 8] = ["en", "ar", "zh-Hans", "hi", "ja", "ko", "ru", "de"];
const SMALLEST: egui::Vec2 = egui::vec2(760.0, 560.0);
/// The pairing key. The one in the QR code is another.
const TOKEN: [u8; 16] = [0x22; 16];

fn fixture() -> (std::path::PathBuf, SharedControl) {
    let dir = std::env::temp_dir().join(format!("eternal-gui-languages-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This integration test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    // No name of its own: the pictures say "This PC".
    std::env::set_var("COMPUTERNAME", "");
    // Windows built on default settings check for updates; nothing answers.
    std::env::set_var("ETERNAL_UPDATE_BASE", "http://127.0.0.1:9");
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    // The same QR code in every picture.
    shared.pairing.lock().set_test_qr_key([0x11; 16]);
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.pipeline_running = true;
    *PIPELINE_STATS.lock() = stats;
    (dir, shared)
}

fn save_language(language: Option<&str>) {
    SettingsFile {
        check_for_updates: false,
        language: language.map(str::to_string),
        // As on a PC: a Mac starts with HEVC.
        hevc_enabled: false,
        ..Default::default()
    }
    .save()
    .unwrap();
}

fn harness(shared: &SharedControl, size: egui::Vec2) -> Harness<'static, AnalyzerApp> {
    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(1.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    harness.run_steps(4);
    harness
}

/// The six random pairing digits are masked; finding them proves the
/// window shows the host's actual code.
fn snapshot(harness: &mut Harness<'_, AnalyzerApp>, shared: &SharedControl, name: &str) {
    harness.run_steps(6);
    let code = format!("{:06}", shared.pairing.lock().code());
    if let Some(node) = harness.query_by_label(&format!("{} {}", &code[..3], &code[3..])) {
        harness.mask(node.rect());
    }
    harness.snapshot(name);
}

/// The widget `name` names in English, as `scripts/win/Inspect-Host.ps1`
/// finds it: by its AutomationId, which whatever shows a translation has in
/// every language, else, for text never translated, by its name.
fn id(name: &str) -> By<'_> {
    By::new().predicate(move |node| match node.author_id() {
        Some(id) => id == name,
        None => name_of(node).as_deref() == Some(name),
    })
}

fn click(harness: &mut Harness<'_, AnalyzerApp>, role: Role, name: &str) {
    harness.get(id(name).role(role)).click();
    harness.run_steps(4);
}

/// Settings, with Advanced open or closed.
fn open_settings(harness: &mut Harness<'_, AnalyzerApp>, advanced: bool) {
    click(harness, Role::Button, "Settings");
    if advanced {
        harness
            .get(id("Advanced").role(Role::Button))
            .scroll_to_me();
        harness.run_steps(4);
        click(harness, Role::Button, "Advanced");
        harness.run_steps(20);
    }
}

/// From Settings to the iPad's tab, with everything seldom needed open.
fn open_the_ipads(harness: &mut Harness<'_, AnalyzerApp>) {
    click(harness, Role::Tab, "iPad tab");
    click(harness, Role::Button, "More");
    harness.run_steps(20);
}

fn open_feedback(harness: &mut Harness<'_, AnalyzerApp>) {
    click(harness, Role::Button, "Help");
    click(harness, Role::Button, "Send feedback");
}

/// One test: the windows share the settings folder, the pipeline figures
/// and the launch's fresh-install flag.
#[test]
fn languages_home_and_settings() {
    let (dir, shared) = fixture();
    let mut results = SnapshotResults::new();
    settings_in_each_language(&shared, &mut results);
    paused_code_and_pairing_off_in_long_languages(&shared, &mut results);
    upgrades_are_no_new_installs(&dir, &shared);
    a_new_install_opens_at_home_and_a_language_applies_at_once(&dir, &shared);
    home_fits_in_every_language(&shared, &mut results);
    an_older_app_fits_in_every_language(&shared, &mut results);
    several_new_pairings_fit_in_every_language();
    the_cable_window_fits_in_every_language(&shared, &mut results);
    every_translation_keeps_an_english_id(&shared);
    every_switch_has_an_english_id(&shared);
    typed_text_stays_as_typed(&shared);
    help_fits_in_every_language(&shared, &mut results);
    nothing_stays_english(&shared);
    the_first_start_fits_in_every_language(&shared, &mut results);
    std::fs::remove_dir_all(dir).unwrap();
    results.unwrap();
}

/// Settings and Advanced in every language, as wide as the smallest window
/// and as tall as the page: every text and button is inside the window's
/// width, and none is under another.
fn settings_in_each_language(shared: &SharedControl, results: &mut SnapshotResults) {
    for lang in eternal_host::i18n::Lang::ALL {
        let code = lang.code();
        save_language(Some(code));
        let mut settings = harness(shared, egui::vec2(SMALLEST.x, 3000.0));
        settings.state_mut().go_with_iphones();
        open_settings(&mut settings, true);
        nothing_is_covered(&settings, SMALLEST.x, &format!("{code}, a Beta's Settings"));
        let mut settings = harness(shared, egui::vec2(SMALLEST.x, 3000.0));
        open_settings(&mut settings, true);
        nothing_is_covered(&settings, SMALLEST.x, &format!("{code}, Settings"));
        // Every id below stays English whatever the window shows. The
        // language menu has its row's title as its id.
        for label in ["Everyday", "Address", "Video format", "About this app"] {
            let named = settings.query_all(id(label).role(Role::Label)).count();
            assert_ne!(named, 0, "{code}: {label}");
        }
        assert_combo(&settings, code, "Language", lang.native_name());
        let automatic = eternal_host::i18n::tr("Automatic");
        let automatic = eternal_host::i18n::logical(automatic).unwrap_or(automatic);
        assert_combo(&settings, code, "Packet size", automatic);
        if LANGUAGES.contains(&code) {
            snapshot(&mut settings, shared, &format!("lang-{code}-settings"));
            results.extend_harness(&mut settings);
        }
        // The tab beside it, with a mark at each row that has one.
        for beta in [false, true] {
            let mut ipads = harness(shared, egui::vec2(SMALLEST.x, 3000.0));
            if beta {
                ipads.state_mut().go_with_iphones();
            }
            two_ipads(shared);
            open_settings(&mut ipads, false);
            open_the_ipads(&mut ipads);
            for label in ["Frame rate limit", "Quality limit", "Second screen size"] {
                ipads.get(id(label).role(Role::ComboBox));
            }
            let marks = ipads.query_all(id("All iPads")).count();
            let marks = marks + ipads.query_all(id("All devices")).count();
            assert_eq!(marks, 5, "{code}");
            nothing_is_covered(&ipads, SMALLEST.x, &format!("{code}, the iPad's, {beta}"));
            shared.pairing.lock().ipads.forget();
        }
    }
}

/// This PC knows two iPads.
fn two_ipads(shared: &SharedControl) {
    let mut pairing = shared.pairing.lock();
    for ipad in [7, 8] {
        pairing
            .ipads
            .seen(ipad, false, eternal_host::ipads::now_s());
    }
}

/// Too many wrong codes, as from iPads on the network, pause code pairing.
fn pause_code_pairing(shared: &SharedControl) {
    use eternal_host::transport::link::PeerId;

    let now = std::time::Instant::now();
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

/// Settings' row for a paused code and its pairing-off warning, in French and
/// Arabic: inside the window, and the text never under the button or the
/// next row.
fn paused_code_and_pairing_off_in_long_languages(
    shared: &SharedControl,
    results: &mut SnapshotResults,
) {
    let paused = "No code works for the next 10 min. The QR code and a cable still do.";
    let warning = "Any iPad on your network can now connect and use this PC's mouse and keyboard. Turn this on unless every device on your network is yours.";
    let size = egui::vec2(820.0, 900.0);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    // The longer text: Windows can reach an iPad on a cable.
    PIPELINE_STATS.lock().usb_service_reachable = true;
    for code in ["fr", "ar"] {
        save_language(Some(code));
        pause_code_pairing(shared);
        let mut h = harness(shared, size);
        open_settings(&mut h, true);
        h.get(id(paused)).scroll_to_me();
        h.run_steps(4);
        let text = h.get(id(paused)).rect();
        let resume = h.get(id("Show a new code").role(Role::Button)).rect();
        assert!(window.contains_rect(text), "{code}: {text:?}");
        assert!(window.contains_rect(resume), "{code}: {resume:?}");
        assert!(text.right() <= resume.left(), "{code}: {text:?} {resume:?}");
        snapshot(
            &mut h,
            shared,
            &format!("lang-{code}-settings-code-pairing-paused"),
        );
        results.extend_harness(&mut h);
        click(&mut h, Role::Button, "Show a new code");
        assert!(h.query(id("Show a new code")).is_none(), "{code}");

        let mut h = harness(shared, size);
        open_settings(&mut h, false);
        let switch = || id("Ask new iPads for a code").role(Role::CheckBox);
        h.get(switch()).scroll_to_me();
        h.run_steps(4);
        click(&mut h, Role::CheckBox, "Ask new iPads for a code");
        assert!(!shared.pairing.lock().required, "{code}");
        h.get(id(warning)).scroll_to_me();
        h.run_steps(4);
        let text = h.get(id(warning)).rect();
        let next = h.get(id("Forget all iPads").role(Role::Label)).rect();
        assert!(window.contains_rect(text), "{code}: {text:?}");
        assert!(text.bottom() <= next.top(), "{code}: {text:?} {next:?}");
        snapshot(&mut h, shared, &format!("lang-{code}-settings-pairing-off"));
        results.extend_harness(&mut h);
        click(&mut h, Role::CheckBox, "Ask new iPads for a code");
        assert!(shared.pairing.lock().required, "{code}");
    }
    PIPELINE_STATS.lock().usb_service_reachable = false;
}

/// The home page at its smallest in every language, waiting, asking for the
/// code and with an iPad on it: every text and button is inside the window's
/// width, and none is under another.
fn home_fits_in_every_language(shared: &SharedControl, results: &mut SnapshotResults) {
    for (n, lang) in (100..).zip(eternal_host::i18n::Lang::ALL) {
        let code = lang.code();
        let mut state = |name: &str, h: &mut Harness<'_, AnalyzerApp>, landmark: &str| {
            h.run_steps(6);
            assert!(h.query(id(landmark)).is_some(), "{code}, {name}");
            nothing_is_covered(h, SMALLEST.x, &format!("{code}, {name}"));
            if LANGUAGES.contains(&code) {
                snapshot(h, shared, &format!("lang-{code}-home-{name}"));
                results.extend_harness(h);
            }
        };
        save_language(Some(code));
        let mut h = harness(shared, SMALLEST);
        state("waiting", &mut h, "Scan the code");
        h.state_mut().go_with_iphones();
        h.run_steps(6);
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, waiting for either"));

        ask_without_the_code(shared, n);
        state("pairing", &mut h, "That's not my iPad");

        // Its second screen up: every control there is.
        SettingsFile {
            capture_display: Some(eternal_host::control::CAPTURE_VIRTUAL_SENTINEL.into()),
            language: Some(code.into()),
            check_for_updates: false,
            ..Default::default()
        }
        .save()
        .unwrap();
        *shared.capture_target.lock() = eternal_host::control::CaptureTarget::VirtualExtended;
        stream_to_an_ipad(shared);
        eternal_host::capture::second_screen::set_test_second_screen(shared);
        let mut h = harness(shared, SMALLEST);
        state("connected", &mut h, "Text size");
        assert!(h.query(id("Streaming").role(Role::CheckBox)).is_some());
        PIPELINE_STATS.lock().stream_status = Some(StreamStatus::Stopped);
        h.run_steps(6);
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, switched off"));
        PIPELINE_STATS.lock().stream_status = None;
        // One card more, for a device that can be nothing but buttons.
        shared.deck.sample_on_a_device(Some(false));
        h.run_steps(6);
        assert!(h.query(id("Deck")).is_some(), "{code}");
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, or a deck"));
        if code == "de" {
            snapshot(&mut h, shared, "lang-de-home-or-deck");
            results.extend_harness(&mut h);
        }
        shared.deck.sample_on_a_device(None);
        // Another iPad wants to connect, and doesn't any more.
        let session = shared.session.lock().session_id().unwrap();
        let now_s = eternal_host::ipads::now_s();
        let asks = |at| shared.pairing.lock().ipads.asks_beside(session, at);
        asks(now_s);
        h.run_steps(6);
        let why = "Only one can be connected at a time. If you disconnect this one, its picture stops and the code for the other one shows here.";
        let height = h.get(id(why)).rect().height();
        assert!(height < 60.0, "{code}, another iPad: {height}");
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, another iPad"));
        asks(now_s - 3600);
        h.run_steps(6);
        shared.cables.plug_in_for_test(7);
        click(&mut h, Role::Button, "Disconnect");
        PIPELINE_STATS.lock().usb_service_reachable = true;
        h.run_steps(6);
        assert!(h.query(id("Connect again")).is_some(), "{code}");
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, disconnected"));
        shared.cables.connect(None);
        {
            let mut stats = PIPELINE_STATS.lock();
            stats.usb_service_reachable = false;
            (stats.usb_devices, stats.usb_ipads) = (0, 0);
        }
        *shared.capture_target.lock() = eternal_host::control::CaptureTarget::PrimaryAuto;
    }
}

/// The card about a device whose app is too old: two lines of text at most
/// beside its three buttons.
fn an_older_app_fits_in_every_language(shared: &SharedControl, results: &mut SnapshotResults) {
    let before = shared.session.lock().connections();
    let turns_away = eternal_host::transport::session::Connections::V3;
    shared.session.lock().set_connections(turns_away);
    ask_without_the_code(shared, 90);
    let mut long = vec![];
    for lang in eternal_host::i18n::Lang::ALL {
        let code = lang.code();
        save_language(Some(code));
        let mut h = harness(shared, SMALLEST);
        h.run_steps(20);
        for text in [
            "An iPad with an older app wants to connect",
            "You can let older apps in for 30 days, but that isn't private. The Beta app is.",
        ] {
            let height = h.get(id(text)).rect().height();
            if height > 42.0 {
                long.push((code, text, height));
            }
        }
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, older app"));
        if code == "de" {
            snapshot(&mut h, shared, "lang-de-home-older-app");
            results.extend_harness(&mut h);
        }
    }
    assert_eq!(long, []);
    shared.session.lock().set_connections(before);
    let ipads = &mut shared.pairing.lock().ipads;
    ipads.not_now(eternal_host::ipads::now_s());
}

/// Three devices that paired, closed and with each of them.
fn several_new_pairings_fit_in_every_language() {
    // That turns pairing private, for good.
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    shared.pairing.lock().turn_private();
    for (name, slot) in [("iPhone", 1), ("iPhone", 2), ("The iPad in the studio", 3)] {
        let slot = Some([slot; 16]);
        let new = eternal_host::pairing::NewPairing {
            name: name.into(),
            slot,
        };
        shared.pairing.lock().paired(new);
    }
    for lang in eternal_host::i18n::Lang::ALL {
        let code = lang.code();
        save_language(Some(code));
        let mut h = harness(&shared, SMALLEST);
        h.run_steps(20);
        assert!(h.query(id("3 devices were paired")).is_some(), "{code}");
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, several paired"));
        click(&mut h, Role::Button, "Show");
        h.run_steps(20);
        assert_eq!(h.query_all(id("Remove")).count(), 3, "{code}");
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, each of several"));
    }
}

/// The longest window about a cable, with what Install agrees to.
fn the_cable_window_fits_in_every_language(shared: &SharedControl, results: &mut SnapshotResults) {
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, SMALLEST);
    PIPELINE_STATS.lock().cable.say = eternal_host::transport::cable::way::Say::Sorry;
    for lang in eternal_host::i18n::Lang::ALL {
        let code = lang.code();
        save_language(Some(code));
        let mut h = harness(shared, SMALLEST);
        h.run_steps(6);
        for name in ["Seizure Warning", "Use Wi-Fi", "Install"] {
            let shown = h.get(id(name)).rect();
            assert!(window.contains_rect(shown), "{code}, {name}: {shown:?}");
        }
        if LANGUAGES.contains(&code) {
            snapshot(&mut h, shared, &format!("lang-{code}-cable-window"));
            results.extend_harness(&mut h);
        }
    }
    PIPELINE_STATS.lock().cable = Default::default();
}

/// An iPad asks to connect without the pairing key.
fn ask_without_the_code(shared: &SharedControl, nonce: u8) {
    use eternal_host::transport::link::PeerId;

    let peer = PeerId::udp(std::net::SocketAddr::from(([192, 0, 2, nonce], 50000)));
    let now = std::time::Instant::now();
    let hello = hello(nonce.into(), [0; 16]);
    let actions = shared
        .session
        .lock()
        .handle_control(peer, 0, hello, &Pc(shared), now);
    assert_eq!(actions.new_target, None);
}

/// A menu in a Settings row: named by the row's title as a screen reader
/// reads it, English in English, with the title's English as its id, and
/// the choice it shows, as written, as its value.
fn assert_combo(h: &Harness<'_, AnalyzerApp>, code: &str, title: &'static str, choice: &str) {
    let node = h.get(id(title).role(Role::ComboBox)).accesskit_node();
    let shown = eternal_host::i18n::tr(title);
    let written = eternal_host::i18n::logical(shown).unwrap_or(shown);
    assert_eq!(
        node.label().as_deref(),
        Some(written),
        "{code}: the {title:?} menu is named by its row's title"
    );
    assert_eq!(
        node.value().as_deref(),
        Some(choice),
        "{code}: the {title:?} menu's value is its choice"
    );
}

/// A settings folder with anything from an earlier run is an upgrade, which
/// keeps the choices it had, whatever became of settings.json.
fn upgrades_are_no_new_installs(dir: &std::path::Path, shared: &SharedControl) {
    use std::os::unix::fs::PermissionsExt;

    let profile = dir.join("EternalMonitor");
    let settings = profile.join("settings.json");
    let launch = |case: &str| {
        eternal_host::settings::note_launch();
        assert!(!eternal_host::settings::fresh_install(), "{case}");
        let h = harness(shared, SMALLEST);
        h.get(id("Scan the code"));
    };
    let fresh_profile = || {
        let _ = std::fs::remove_dir_all(&profile);
        std::fs::create_dir_all(profile.join("logs")).unwrap();
    };

    // An older version that never saved its settings keeps its session log.
    fresh_profile();
    std::fs::write(profile.join("logs/session.log"), "earlier run\n").unwrap();
    launch("only logs");

    fresh_profile();
    std::fs::remove_dir(profile.join("logs")).unwrap();
    std::fs::write(profile.join("update-state.json"), "{}").unwrap();
    save_language(Some("de"));
    std::fs::remove_file(&settings).unwrap();
    launch("settings.json deleted");

    // Opening the window leaves a file it cannot read as it was.
    fresh_profile();
    std::fs::remove_dir(profile.join("logs")).unwrap();
    std::fs::write(&settings, "{ not json").unwrap();
    launch("malformed settings.json");
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), "{ not json");

    fresh_profile();
    save_language(Some("de"));
    let saved = std::fs::read(&settings).unwrap();
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o000)).unwrap();
    launch("unreadable settings.json");
    std::fs::set_permissions(&settings, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(std::fs::read(&settings).unwrap(), saved);
}

/// A new install, with no settings folder yet, opens at home with nothing to
/// answer; a language picked in Settings applies at once, and the home page
/// keeps its English AutomationIds.
fn a_new_install_opens_at_home_and_a_language_applies_at_once(
    dir: &std::path::Path,
    shared: &SharedControl,
) {
    let settings = dir.join("EternalMonitor/settings.json");
    std::fs::remove_dir_all(dir.join("EternalMonitor")).unwrap();
    eternal_host::settings::note_launch();
    assert!(eternal_host::settings::fresh_install());
    save_language(None);

    let mut h = harness(shared, egui::vec2(820.0, 3000.0));
    h.get_by_label("Scan the code");
    click(&mut h, Role::Button, "Settings");
    click(&mut h, Role::ComboBox, "Language");
    h.get(id("Deutsch").role(Role::Button)).scroll_to_me();
    h.run_steps(4);
    click(&mut h, Role::Button, "Deutsch");
    // The window draws and is named in German now; its ids stay English.
    assert_eq!(eternal_host::i18n::active(), eternal_host::i18n::Lang::De);
    assert_eq!(eternal_host::i18n::tr("Settings"), "Einstellungen");
    let saved: SettingsFile =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(saved.language.as_deref(), Some("de"));

    // scripts/win/Inspect-Host.ps1 finds these on a German window too.
    click(&mut h, Role::Button, "Advanced");
    h.run_steps(20);
    for label in ["Address", "Pairing code", "USB connection", "PC audio"] {
        h.get(id(label).role(Role::Label));
    }
    click(&mut h, Role::Button, "Back");
    let scan = h.get(id("Scan the code")).accesskit_node();
    assert_eq!(
        name_of(&scan).as_deref(),
        Some(eternal_host::i18n::tr("Scan the code"))
    );
    assert!(h.query_by_label("Scan the code").is_none());
    h.get(id("Help").role(Role::Button));
    h.get(id("Settings").role(Role::Button));
}

struct Pc<'a>(&'a SharedControl);
impl ConfigSource for Pc<'_> {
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
    fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
        Some(&self.0.pairing)
    }
}

fn hello(client_nonce: u32, auth_token: [u8; 16]) -> ControlMessage {
    ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce,
        listen_port: 9877,
        decoder_caps: 3,
        feature_caps: 3 | FEATURE_CHECKS_UPDATES,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: "Test iPad Pro".into(),
        device_id: 7,
        preferred_fps: 60,
        auth_token,
        pairing_code: 0,
    })
}

/// An iPad streaming over USB, with a receiver report for the metrics.
fn stream_to_an_ipad(shared: &SharedControl) {
    use eternal_host::transport::link::PeerId;
    use eternal_wire::v2::control::ReceiverReport;

    {
        let mut stats = PIPELINE_STATS.lock();
        stats.capture_fps = 60.0;
        stats.capture_resolution = (1920, 1080);
        stats.usb_service_reachable = true;
        stats.usb_devices = 1;
        stats.usb_ipads = 1;
        stats.usb_link_state = "Connected".into();
    }
    let peer = PeerId::usb(7);
    let now = std::time::Instant::now();
    {
        let mut session = shared.session.lock();
        session.handle_control(peer, 0, hello(12, TOKEN), &Pc(shared), now);
        let session_id = session.session_id().unwrap();
        session.handle_control(
            peer,
            session_id,
            ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: 1,
                frames_complete: 40,
                frags_received: 970,
                frags_lost: 10,
                frags_repaired: 20,
                decode_fps_x10: 599,
                e2e_latency_ms_x10: 184,
                rtt_ms_x10: 32,
                audio_buffer_ms: 60,
                ..Default::default()
            }),
            &Pc(shared),
            now,
        );
    }
}

/// Every page and the display menu in German and Arabic, waiting for an iPad
/// and with one streaming: whatever shows a translation has an English id
/// and is named by the translation, in reading order, as a screen reader
/// says it; Arabic is drawn reordered (see `i18n/bidi.rs`).
fn every_translation_keeps_an_english_id(shared: &SharedControl) {
    use eternal_host::i18n::{bidi, tr, Lang};

    let english: std::collections::BTreeMap<String, String> =
        serde_json::from_str(include_str!("../src/i18n/strings/en.json")).unwrap();
    let keys: Vec<&'static str> = english
        .into_keys()
        .map(|key| &*Box::leak(key.into_boxed_str()))
        .collect();
    for code in ["de", "ar"] {
        save_language(Some(code));
        let mut h = harness(shared, egui::vec2(820.0, 3000.0));
        let lang = Lang::from_code(code).unwrap();
        // Key → (as drawn, as written), where the translation differs.
        let translations: Vec<(&str, &str, String)> = keys
            .iter()
            .filter_map(|key| {
                let shown = tr(key);
                let written = eternal_host::i18n::logical(shown).unwrap_or(shown);
                (shown != *key).then(|| (*key, shown, written.to_string()))
            })
            .collect();
        // Which translation `text` is, and whether it is in reading order.
        let translation = |text: &str| -> Option<bool> {
            translations.iter().find_map(|(_, shown, written)| {
                let matches = |form: &str| text == form || text == form.to_uppercase();
                if matches(written) {
                    Some(true)
                } else if matches(shown) {
                    Some(false)
                } else {
                    None
                }
            })
        };
        let check = |h: &Harness<'_, AnalyzerApp>, place: &str| {
            for node in h.root().children_recursive() {
                let node = node.accesskit_node();
                // What someone types is checked in `typed_text_stays_as_typed`.
                let typed = |node: &AccessKitNode<'_>| {
                    matches!(
                        node.role(),
                        Role::TextInput | Role::MultilineTextInput | Role::TextRun
                    )
                };
                if typed(&node) || node.parent().is_some_and(|parent| typed(&parent)) {
                    continue;
                }
                let Some(name) = name_of(&node) else { continue };
                let parts: Vec<Option<bool>> = name
                    .split('·')
                    .map(|part| translation(part.trim()))
                    .collect();
                if parts.iter().all(Option::is_none) {
                    // Never translated: English, or a value such as a name.
                    continue;
                }
                assert!(
                    !parts.contains(&Some(false)) || !lang.is_rtl(),
                    "{code} {place}: {name:?} is named in drawing order, not as written"
                );
                let id = node.author_id();
                assert!(
                    id.is_some_and(|id| id != name
                        && translation(id).is_none()
                        && !id.chars().any(bidi::is_arabic)),
                    "{code} {place}: {name:?} has no English id ({id:?})"
                );
            }
            // A switch is named by its row's title, as the title reads, so
            // it speaks the row's language.
            let labels: Vec<String> = h
                .query_all(By::new().role(Role::Label))
                .filter_map(|node| name_of(&node.accesskit_node()))
                .collect();
            for node in h.query_all(By::new().role(Role::CheckBox)) {
                let node = node.accesskit_node();
                let name = name_of(&node).unwrap_or_default();
                assert!(
                    labels.contains(&name),
                    "{code} {place}: switch {name:?} is not named by its row's title"
                );
            }
            // Whatever has a translated key as its id is named by the
            // translation; a combo box by its row's title.
            for (key, _, written) in &translations {
                let has_id = By::new().predicate(|node| node.author_id() == Some(key));
                for node in h.query_all(has_id) {
                    let node = node.accesskit_node();
                    assert_eq!(
                        name_of(&node).as_deref(),
                        Some(written.as_str()),
                        "{code} {place}: {key:?} is named by its translation"
                    );
                }
            }
        };

        check(&h, "Home, waiting");
        stream_to_an_ipad(shared);
        h.run_steps(6);
        // Text with values, named as it is written.
        let shows = h.get(id("Test iPad Pro shows this screen"));
        let key = "{device} shows this screen";
        let written = if lang.is_rtl() {
            serde_json::from_str::<std::collections::BTreeMap<String, String>>(include_str!(
                "../src/i18n/strings/ar.json"
            ))
            .unwrap()[key]
                .replace(
                    "{device}",
                    &format!("{}Test iPad Pro{}", bidi::FSI, bidi::PDI),
                )
        } else {
            eternal_host::i18n::trf(key, &[("device", "Test iPad Pro")])
        };
        assert_eq!(
            name_of(&shows.accesskit_node()),
            Some(written),
            "{code}: text with values is read as written"
        );
        check(&h, "Home");
        open_settings(&mut h, true);
        h.get(id(&format!("Version {}", env!("CARGO_PKG_VERSION"))));
        check(&h, "Settings");
        // A menu's choices.
        click(&mut h, Role::ComboBox, "Packet size");
        h.get(id("Smaller"));
        check(&h, "Settings, a menu open");
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        open_the_ipads(&mut h);
        check(&h, "iPad settings");
        click(&mut h, Role::Tab, "This app");
        click(&mut h, Role::Button, "Performance");
        for label in ["Connected iPad", "Decode rate", "Repaired fragments"] {
            h.get(id(label));
        }
        check(&h, "Performance");
        click(&mut h, Role::Button, "Back");
        click(&mut h, Role::Button, "Back");
        click(&mut h, Role::Button, "Disconnect");
    }
}

/// Every switch: its AutomationId, its name in English, and whether its
/// row's title is translated. "Open when Windows starts" and "Keep running
/// when I close the window" show on Windows only.
const SWITCHES: [(&str, &str, bool); 7] = [
    ("PC audio", "Stream PC audio", true),
    (
        "Include app and PC details",
        "Include app and PC details",
        true,
    ),
    ("Ask new iPads for a code", "Ask new iPads for a code", true),
    (
        "Check for updates automatically",
        "Check for updates automatically",
        true,
    ),
    ("Share technical details", "Share technical details", true),
    ("Get Beta updates", "Get Beta updates", true),
    (
        "Use the normal window bar",
        "Use the normal window bar",
        true,
    ),
];

/// In English, German and Arabic every switch in Send feedback and in Settings
/// with Advanced open has its English id.
/// A switch keeps its English name in English and in a row never
/// translated; otherwise it is named by its row's title, as written.
fn every_switch_has_an_english_id(shared: &SharedControl) {
    use eternal_host::i18n::{logical, tr};

    for code in ["en", "de", "ar"] {
        save_language(Some(code));
        let mut seen = std::collections::BTreeSet::new();
        let mut check = |h: &Harness<'_, AnalyzerApp>, place: &str| {
            for node in h.query_all(By::new().role(Role::CheckBox)) {
                let node = node.accesskit_node();
                let name = name_of(&node);
                let id = node.author_id();
                let Some(&(id, english, translated)) =
                    SWITCHES.iter().find(|(known, _, _)| Some(*known) == id)
                else {
                    panic!("{code} {place}: switch {name:?} has no English id ({id:?})");
                };
                let expected = if code == "en" || !translated {
                    english
                } else {
                    logical(tr(id)).unwrap_or(tr(id))
                };
                assert_eq!(
                    name.as_deref(),
                    Some(expected),
                    "{code} {place}: the {id:?} switch's name"
                );
                seen.insert(id);
            }
        };

        let mut h = harness(shared, egui::vec2(820.0, 2600.0));
        open_feedback(&mut h);
        check(&h, "Send feedback");

        let mut h = harness(shared, egui::vec2(820.0, 3000.0));
        open_settings(&mut h, true);
        check(&h, "Settings");
        let missing: Vec<_> = SWITCHES
            .iter()
            .map(|(id, _, _)| *id)
            .filter(|id| !seen.contains(id))
            .collect();
        assert!(
            missing.is_empty(),
            "{code}: switches not found: {missing:?}"
        );
    }
}

/// What someone types in the feedback box stays exactly as typed, in the
/// field and in the text runs a screen reader reads it from, even when it
/// is a translation the window shows elsewhere ("Einstellungen" is German
/// for Settings), and the field has no id of its own.
fn typed_text_stays_as_typed(shared: &SharedControl) {
    let runs = |h: &Harness<'_, AnalyzerApp>| -> String {
        h.root()
            .children_recursive()
            .map(|node| node.accesskit_node())
            .filter(|node| node.role() == Role::TextRun)
            .filter_map(|node| node.value())
            .collect()
    };
    for code in ["de", "ar"] {
        save_language(Some(code));
        let mut h = harness(shared, egui::vec2(820.0, 1000.0));
        open_feedback(&mut h);
        h.get_by_role(Role::MultilineTextInput).click();
        h.run_steps(2);
        let mut typed = "Einstellungen Grüße, Ünïcödé — 日本語".to_string();
        h.get_by_role(Role::MultilineTextInput).type_text(&typed);
        h.run_steps(4);
        let field = h.get_by_role(Role::MultilineTextInput);
        assert_eq!(field.value().as_deref(), Some(typed.as_str()), "{code}");
        assert_eq!(field.accesskit_node().author_id(), None, "{code}");
        assert_eq!(runs(&h), typed, "{code}: the text runs read what was typed");
        if code == "ar" {
            // The Arabic for Settings, typed in the Arabic window. egui 0.36
            // builds text runs from the shaped glyphs, which for Arabic are
            // not the characters typed, so only the field's value is exact.
            let arabic = eternal_host::i18n::logical(eternal_host::i18n::tr("Settings")).unwrap();
            h.get_by_role(Role::MultilineTextInput)
                .type_text(&format!(" {arabic}"));
            h.run_steps(4);
            typed = format!("{typed} {arabic}");
            let field = h.get_by_role(Role::MultilineTextInput);
            assert_eq!(field.value().as_deref(), Some(typed.as_str()), "{code}");
        }
    }
}

/// Check connection and Send feedback in every language, as wide as the
/// smallest window: every text and button inside it, none under another.
fn help_fits_in_every_language(shared: &SharedControl, results: &mut SnapshotResults) {
    for lang in eternal_host::i18n::Lang::ALL {
        let code = lang.code();
        save_language(Some(code));
        let mut h = harness(shared, egui::vec2(SMALLEST.x, 1100.0));
        open_check(&mut h);
        dialog_fits(
            &h,
            "Check again",
            614.0,
            &format!("{code}, Check connection"),
        );
        if LANGUAGES.contains(&code) {
            snapshot(&mut h, shared, &format!("lang-{code}-connection-check"));
            results.extend_harness(&mut h);
        }
        click(&mut h, Role::Button, "Done");
        open_feedback(&mut h);
        dialog_fits(
            &h,
            "Copy with logs",
            512.0,
            &format!("{code}, Send feedback"),
        );
        if LANGUAGES.contains(&code) {
            snapshot(&mut h, shared, &format!("lang-{code}-feedback"));
            results.extend_harness(&mut h);
        }
        // In a low window the middle scrolls, and the rest stays in sight.
        h.set_size(SMALLEST);
        h.run_steps(8);
        for part in ["Tell us how it's going", "Close", "Copy email address"] {
            let rect = h.get(id(part)).rect();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, SMALLEST);
            let inside = window.shrink(28.0).contains_rect(rect);
            assert!(inside, "{code}: {part:?} at {rect:?}");
        }
    }
}

/// Opens Check connection and waits for what it reads.
fn open_check(h: &mut Harness<'_, AnalyzerApp>) {
    click(h, Role::Button, "Help");
    click(h, Role::Button, "Check connection");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while h.query(id("Checking")).is_some() {
        assert!(std::time::Instant::now() < until, "still checking");
        std::thread::sleep(std::time::Duration::from_millis(50));
        h.run_steps(2);
    }
    h.run_steps(4);
}

/// As [`nothing_is_covered`] for the dialog `width` wide with the button
/// `landmark`, which lies over its page.
fn dialog_fits(h: &Harness<'_, AnalyzerApp>, landmark: &str, width: f32, place: &str) {
    let dialog = h
        .query_all_by_role(Role::Dialog)
        .find(|dialog| dialog.query(id(landmark)).is_some())
        .unwrap_or_else(|| panic!("{place}: no dialog"));
    let sides = egui::Rangef::point(SMALLEST.x / 2.0).expand(width / 2.0);
    let shown: Vec<_> = dialog
        .children_recursive()
        .filter(|node| {
            matches!(
                node.accesskit_node().role(),
                Role::Label | Role::Button | Role::Link | Role::CheckBox
            )
        })
        .map(|node| (name_of(&node.accesskit_node()), node.rect().shrink(0.5)))
        .filter(|(_, rect)| rect.is_positive())
        .collect();
    assert!(shown.len() > 5, "{place}: {shown:?}");
    for (n, (name, rect)) in shown.iter().enumerate() {
        assert!(
            sides.contains(rect.left()) && sides.contains(rect.right()),
            "{place}: {name:?} at {rect:?} is outside {sides:?}"
        );
        for (other, under) in &shown[n + 1..] {
            assert!(
                !rect.intersects(*under) || rect.contains_rect(*under),
                "{place}: {name:?} at {rect:?} and {other:?} at {under:?}"
            );
        }
    }
}

/// Every page of the first start in the smallest window, with its path below
/// and nothing to scroll to.
fn the_first_start_fits_in_every_language(shared: &SharedControl, results: &mut SnapshotResults) {
    // Nothing is left from the pages before.
    shared.cables.connect(None);
    {
        let mut stats = PIPELINE_STATS.lock();
        stats.usb_service_reachable = false;
        (stats.usb_devices, stats.usb_ipads) = (0, 0);
    }
    let steps = ["Get the app", "Connect it", "Done", "Skip"];
    for (n, lang) in (200..).zip(eternal_host::i18n::Lang::ALL) {
        let code = lang.code();
        let mut first = SettingsFile {
            language: Some(code.into()),
            check_for_updates: false,
            ..Default::default()
        };
        first.start_new_install(false);
        first.save().unwrap();
        let mut h = harness(shared, SMALLEST);
        let mut fits = |h: &mut Harness<'_, AnalyzerApp>, name: &str, last: &str| {
            h.run_steps(6);
            nothing_is_covered(h, SMALLEST.x, &format!("{code}, first start, {name}"));
            let path = steps.map(|step| h.get(id(step)).rect());
            for pair in path.windows(2) {
                assert!(
                    pair[0].right() <= pair[1].left(),
                    "{code}, {name}: {path:?}"
                );
            }
            let bottom = h.get(id(last)).rect().bottom();
            assert!(bottom <= path[0].top(), "{code}, {name}: ends at {bottom}");
            if ["de", "ar"].contains(&code) {
                snapshot(h, shared, &format!("lang-{code}-first-{name}"));
                results.extend_harness(h);
            }
        };
        click_any(&mut h, "Get the app: Beta");
        fits(
            &mut h,
            "beta",
            "Opens TestFlight, Apple's free app for trying Betas.",
        );
        click(&mut h, Role::Button, "I have it already");
        fits(&mut h, "connect", "Plug in a cable");
        ask_without_the_code(shared, n);
        h.run_steps(6);
        nothing_is_covered(&h, SMALLEST.x, &format!("{code}, first start, code"));
        click(&mut h, Role::Button, "That's not my iPad");
        click(&mut h, Role::Button, "Skip");
        assert!(h.query(id("Skip")).is_none());
    }
}

fn click_any(h: &mut Harness<'_, AnalyzerApp>, name: &str) {
    h.get(id(name)).click();
    h.run_steps(4);
}

/// In German, whatever Home, Settings, Check connection and Send feedback
/// show is translated, apart from names, numbers and addresses. A text in no
/// table has no id.
fn nothing_stays_english(shared: &SharedControl) {
    save_language(Some("de"));
    let mut h = harness(shared, egui::vec2(820.0, 3000.0));
    let stays = |text: &str| {
        let names = [
            "EternalMonitor",
            "DESK-PC",
            "hello@",
            "sideband.studio",
            "Deutsch",
            "HEVC",
            "H.264",
            "DirectX 12",
            "Vulkan",
            "DISPLAY1",
            "Mbps",
            "fps",
            "ms",
            "min",
            "NVIDIA",
            "Intel",
            "AMD",
            "iPad",
            "Pro",
            "Test",
            "USB",
            "Wi-Fi",
        ];
        let mut left = text.to_string();
        for name in names {
            left = left.replace(name, "");
        }
        !left.chars().any(char::is_alphabetic)
    };
    let check = |h: &Harness<'_, AnalyzerApp>, place: &str| {
        for node in h.root().children_recursive() {
            let node = node.accesskit_node();
            if !matches!(
                node.role(),
                Role::Label | Role::Button | Role::Link | Role::CheckBox | Role::ComboBox
            ) || node.author_id().is_some()
            {
                continue;
            }
            let text = name_of(&node).unwrap_or_default();
            // What the email to us says about the app and the PC.
            if text.starts_with("EternalMonitor 0.") {
                continue;
            }
            assert!(stays(&text), "{place}: {text:?} is English in German");
        }
    };
    check(&h, "Home");
    open_check(&mut h);
    check(&h, "Check connection");
    click(&mut h, Role::Button, "Done");
    open_feedback(&mut h);
    check(&h, "Send feedback");
    h.get(id("Close").role(Role::Button)).click();
    h.run_steps(4);
    open_settings(&mut h, true);
    check(&h, "Settings");
    open_the_ipads(&mut h);
    check(&h, "iPad settings");
}
