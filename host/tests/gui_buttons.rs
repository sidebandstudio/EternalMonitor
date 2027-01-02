#![cfg(target_os = "macos")]
//! The page that changes the buttons of a phone or tablet, driven with the
//! mouse and through AccessKit, on a computer that is always the same.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui::{self, accesskit::Role, pos2, vec2, Pos2, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::deck::Deck;
use eternal_host::gui::AnalyzerApp;
use eternal_host::pairing::Pairing;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{
    ControlMessage, Hello2, StreamConfig, FEATURE_CHECKS_UPDATES, FEATURE_DECK, FEATURE_ONLY_DECK,
};

const TOKEN: [u8; 16] = [0x22; 16];

struct Fixture<'a>(&'a SharedControl);
impl ConfigSource for Fixture<'_> {
    fn host_name(&self) -> String {
        "DESK-PC".into()
    }
    fn stream_config(&self) -> StreamConfig {
        StreamConfig::default()
    }
    fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
        Some(&self.0.pairing)
    }
}

type Window = Harness<'static, AnalyzerApp>;

fn window(shared: &SharedControl, size: Vec2) -> Window {
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx: std::sync::mpsc::channel().0,
    };
    let mut window = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 4.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::new(cc, control));
    window.run_steps(4);
    window
}

fn connect(shared: &SharedControl) {
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 12,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: FEATURE_CHECKS_UPDATES | FEATURE_DECK | FEATURE_ONLY_DECK,
        screen_px_w: 1206,
        screen_px_h: 2622,
        screen_pt_w: 402,
        screen_pt_h: 874,
        refresh_hz: 60,
        device_name: "Test iPhone".into(),
        device_id: 7,
        preferred_fps: 60,
        auth_token: TOKEN,
        pairing_code: 0,
    });
    let peer = PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)));
    let mut session = shared.session.lock();
    let actions = session.handle_control(peer, 0, hello, &Fixture(shared), Instant::now());
    assert_eq!(actions.new_target, Some(peer));
}

fn press(window: &mut Window, button: &str) {
    window.get_by_role_and_label(Role::Button, button).click();
    window.run_steps(4);
}

/// Steps until `done`: the deck looks at the computer on its own thread.
fn until(window: &mut Window, what: &str, done: impl Fn(&Window) -> bool) {
    for _ in 0..2_000 {
        window.run_steps(1);
        if done(window) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("never: {what}");
}

/// The names on the first page.
fn names(shared: &SharedControl, page: usize) -> Vec<String> {
    let page = &shared.deck.view().pages[page];
    page.buttons.iter().map(|b| b.name.shown()).collect()
}

fn drag(window: &mut Window, from: Pos2, to: Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    for event in [
        egui::Event::PointerMoved(from),
        button(from, true),
        egui::Event::PointerMoved(from + vec2(12.0, 0.0)),
        egui::Event::PointerMoved(to),
    ] {
        window.event(event);
        window.run_steps(1);
    }
}

fn let_go(window: &mut Window, at: Pos2) {
    window.event(egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    window.run_steps(4);
}

/// Where the tile called `name` is, not its line in the list.
fn tile(window: &Window, name: &str) -> egui::Rect {
    let mut found = window.get_all_by_role_and_label(Role::Button, name);
    found.next().unwrap().rect()
}

#[test]
fn buttons_are_added_moved_named_and_taken_away() {
    let dir = std::env::temp_dir().join(format!("eternal-gui-buttons-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("COMPUTERNAME", "DESK-PC");
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
    .save()
    .unwrap();
    let mut stats = PipelineStats::new();
    stats.pipeline_running = true;
    stats.usb_service_reachable = true;
    *PIPELINE_STATS.lock() = stats;
    let mut shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().configure(true, TOKEN);
    shared.deck = Arc::new(Deck::sample());
    let mut results = SnapshotResults::new();

    connect(&shared);
    assert!(!shared.client_connected(), "nobody sees a picture");
    let mut window = window(&shared, vec2(820.0, 640.0));
    window.get_by_label("Test iPhone has your buttons");
    window.run_steps(4);
    window.snapshot("buttons-home");
    press(&mut window, "Change the buttons");
    until(&mut window, "the first page", |window| {
        window.query_by_label("Opens Calculator").is_some()
            || window.query_all_by_label("Calculator").count() == 2
    });
    let first = ["Volume", "Microphone", "Music", "Browser", "Calculator"];
    assert_eq!(names(&shared, 0), first);
    window.run_steps(4);
    window.snapshot("buttons");

    // A lower corner, an intentional gap, and no movement of neighbours.
    window
        .get_by_role_and_label(Role::CheckBox, "Fixed grid")
        .click();
    window.run_steps(4);
    let from = tile(&window, "Calculator").center();
    let to = tile(&window, "Row 4, column 3").center();
    drag(&mut window, from, to);
    let_go(&mut window, to);
    assert_eq!(tile(&window, "Calculator").center(), to);
    assert_eq!(tile(&window, "Row 3, column 2").center(), from);
    press(&mut window, "Row 4, column 1");
    press(&mut window, "Mail");
    assert_eq!(
        names(&shared, 0),
        [
            "Volume",
            "Microphone",
            "Music",
            "Browser",
            "Mail",
            "Calculator"
        ]
    );
    assert_eq!(tile(&window, "Calculator").center(), to);
    assert_eq!(shared.deck.view().pages[0].buttons[4].slot, Some(9));
    window.snapshot("buttons-fixed");
    for _ in 0..3 {
        press(&mut window, "Undo");
    }
    assert!(shared.deck.view().pages[0].grid.is_none());
    assert_eq!(names(&shared, 0), first);
    assert_eq!(tile(&window, "Calculator").center(), from);

    // A click puts it at the end.
    window.get_by_role_and_label(Role::Button, "Mail").click();
    window.run_steps(4);
    assert_eq!(names(&shared, 0).last().unwrap(), "Mail");
    press(&mut window, "Undo");
    assert_eq!(names(&shared, 0), first);

    // Dragged, it lands where the pointer is.
    let (from, over) = (tile(&window, "Mail").center(), tile(&window, "Browser"));
    let to = pos2(over.left() + 8.0, over.center().y);
    drag(&mut window, from, to);
    window.snapshot("buttons-drag");
    let_go(&mut window, to);
    let with_mail = [
        "Volume",
        "Microphone",
        "Music",
        "Mail",
        "Browser",
        "Calculator",
    ];
    assert_eq!(names(&shared, 0), with_mail);
    let from = tile(&window, "Calculator").center();
    let to = tile(&window, "Mail").left_center() + vec2(8.0, 0.0);
    drag(&mut window, from, to);
    let_go(&mut window, to);
    assert_eq!(names(&shared, 0)[3..], ["Calculator", "Mail", "Browser"]);

    // Its own menu.
    let mail = tile(&window, "Mail").center();
    drag(&mut window, mail, mail);
    let_go(&mut window, mail);
    window
        .get_all_by_role_and_label(Role::Button, "Mail")
        .next()
        .unwrap()
        .click();
    window.run_steps(4);
    window.snapshot("buttons-menu");
    press(&mut window, "Remove");
    assert_eq!(names(&shared, 0)[3..], ["Calculator", "Browser"]);

    // Another page, and what it takes.
    press(&mut window, "Add a page");
    press(&mut window, "Shortcuts");
    press(&mut window, "Copy");
    assert_eq!(names(&shared, 1), ["Copy"]);
    press(&mut window, "More");
    press(&mut window, "Choose the keys");
    window.key_press_modifiers(
        egui::Modifiers {
            ctrl: true,
            shift: true,
            ..Default::default()
        },
        egui::Key::M,
    );
    until(&mut window, "the shortcut", |_| {
        names(&shared, 1) == ["Copy", "Ctrl + ⇧ + M"]
    });

    // A full page takes no web page. Its address stays for the next page.
    let address = |window: &Window| {
        let field = window.get_by_role_and_label(Role::TextInput, "Address");
        field.value().unwrap_or_default()
    };
    let add = |window: &mut Window| {
        let mut all = window.get_all_by_role_and_label(Role::Button, "Add");
        all.next().unwrap().click();
        drop(all);
        window.run_steps(4);
    };
    press(&mut window, "Page 1");
    press(&mut window, "Programs");
    let mut had = names(&shared, 0).len();
    loop {
        // The one in the list, after those on the page.
        let mail = window.get_all_by_role_and_label(Role::Button, "Mail");
        mail.last().unwrap().click();
        window.run_steps(4);
        let has = names(&shared, 0).len();
        if has == had {
            break;
        }
        had = has;
    }
    press(&mut window, "More");
    window
        .get_by_role_and_label(Role::TextInput, "Address")
        .click();
    window.run_steps(2);
    window
        .get_by_role_and_label(Role::TextInput, "Address")
        .type_text("example.com/help");
    window.run_steps(2);
    add(&mut window);
    window.get_by_label("This page is full.");
    assert_eq!(names(&shared, 0).len(), had);
    assert_eq!(address(&window), "example.com/help");
    press(&mut window, "Page 2");
    add(&mut window);
    assert_eq!(names(&shared, 1).len(), 3);
    assert_eq!(address(&window), "");
    // As it was.
    for _ in 0..=had - 5 {
        press(&mut window, "Undo");
    }
    assert_eq!(names(&shared, 1), ["Copy", "Ctrl + ⇧ + M"]);
    assert_eq!(names(&shared, 0).len(), 5);

    // What OBS has is at the end of the list, below the window's edge. The
    // scroll bar shows how long the list is.
    until(&mut window, "OBS in the list", |window| {
        window.query_by_label("Go live").is_some()
    });
    window.run_steps(4);
    window.snapshot("buttons-more");

    // OBS, set up before, has buttons too.
    press(&mut window, "OBS");
    window.get_by_label("OBS is connected");
    window.get_by_label("Starts and stops the OBS replay buffer");
    window.get_by_label("Saves the last moments from the OBS replay buffer");
    let add = |window: &Window| {
        window
            .get_by_role_and_label(Role::Button, "Add them on a new page")
            .rect()
    };
    assert!(add(&window).bottom() <= 640.0);
    window.snapshot("buttons-obs");
    window.set_size(vec2(760.0, 560.0));
    window.run_steps(4);
    assert!(add(&window).bottom() <= 560.0);
    press(&mut window, "Add them on a new page");
    let from_obs = [
        "Record",
        "Go live",
        "Replay buffer",
        "Save replay",
        "Talking",
        "Game",
        "Break",
    ];
    until(&mut window, "what OBS has", |_| {
        names(&shared, 2) == from_obs
    });
    window.set_size(vec2(820.0, 640.0));
    window.run_steps(4);
    // A page made by the OBS wizard can pin Save replay to the corner.
    // Reopening the page and undoing the move preserve the actual action.
    window
        .get_by_role_and_label(Role::CheckBox, "Fixed grid")
        .click();
    window.run_steps(4);
    let replay = shared.deck.view().pages[2].buttons[3].clone();
    assert_eq!(replay.what.what, "save_replay");
    let start = tile(&window, "Save replay").center();
    let corner = tile(&window, "Row 4, column 3").center();
    drag(&mut window, start, corner);
    let_go(&mut window, corner);
    press(&mut window, "Page 1");
    press(&mut window, "Page 3");
    let page = &shared.deck.view().pages[2];
    let pinned = page.buttons.last().unwrap();
    assert_eq!(pinned.id, replay.id);
    assert_eq!(pinned.slot, Some(11));
    assert_eq!(pinned.what, replay.what);
    assert_eq!(tile(&window, "Save replay").center(), corner);
    press(&mut window, "Undo");
    assert_eq!(tile(&window, "Save replay").center(), start);
    press(&mut window, "Undo");
    assert!(shared.deck.view().pages[2].grid.is_none());
    assert_eq!(names(&shared, 2), from_obs);
    shared.deck.sample_asks_for_password();
    press(&mut window, "OBS");
    // Opening the page asks OBS again. This is its answer.
    shared.deck.sample_asks_for_password();
    until(&mut window, "the password", |window| {
        window.query_by_label("Then paste it here.").is_some()
    });
    window.snapshot("buttons-obs-password");
    press(&mut window, "Back");
    press(&mut window, "Page 2");
    until(&mut window, "OBS out of the list", |window| {
        window.query_by_label("Go live").is_none()
    });

    // The smallest window has room for both sides.
    window.set_size(vec2(760.0, 560.0));
    window.run_steps(4);
    window.snapshot("buttons-small");
    results.extend_harness(&mut window);
    drop(window);
    std::fs::remove_dir_all(&dir).unwrap();
    results.unwrap();
}
