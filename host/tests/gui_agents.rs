#![cfg(target_os = "macos")]
//! What an AI agent does with the buttons and with the iPad's own settings,
//! through the window that answers it, and how the person takes it back.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, accesskit::Role, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::agents::{channel::Request, Agent, Agents, Answer};
use eternal_host::control::{CaptureTarget, GuiControl, SharedControl};
use eternal_host::deck::book::Change;
use eternal_host::deck::{ButtonView, Deck};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::pairing::Pairing;
use eternal_host::picture::Picture;
use eternal_host::screen_controls::Asker;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::*;
use serde_json::{json, Value};

const TOKEN: [u8; 16] = [0x22; 16];
const IPAD: &str = "Test iPad";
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

/// A PC whose folders are all this test's own.
struct Pc {
    dir: PathBuf,
    shared: SharedControl,
    window: Window,
}

impl Pc {
    fn new(settings: SettingsFile) -> Self {
        let dir = std::env::temp_dir().join(format!("eternal-gui-agents-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
        // This test never touches the user's real settings, nor an agent's.
        std::env::set_var("APPDATA", &dir);
        std::env::set_var("HOME", &dir);
        std::env::set_var("PATH", "/usr/bin:/bin");
        std::env::set_var("COMPUTERNAME", "DESK-PC");
        for moved in ["CODEX_HOME", "COPILOT_HOME", "GEMINI_CLI_HOME"] {
            std::env::remove_var(moved);
        }
        let settings = SettingsFile {
            check_for_updates: false,
            ..settings
        };
        settings.save().unwrap();
        let mut stats = PipelineStats::new();
        stats.pipeline_running = true;
        stats.usb_service_reachable = true;
        *PIPELINE_STATS.lock() = stats;
        let mut shared = SharedControl::new(9876, 15_000_000);
        shared.pairing.lock().configure(true, TOKEN);
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        shared.deck = Arc::new(Deck::sample());
        shared.agents = Arc::new(Agents::default());
        let window = window(&shared);
        let _ = std::fs::remove_file(dir.join(eternal_host::agents::RECORD));
        shared.agents.open(&dir, "gui-agents".into());
        // Both are connected: whether they are on this computer changes nothing.
        shared.agents.connected(Agent::Claude, "key");
        shared.agents.connected(Agent::ClaudeCode, "another key");
        shared.agents.attach(|| {});
        assert!(shared.agents.set_on(true));
        Self {
            dir,
            shared,
            window,
        }
    }

    fn asks(&self, tool: &str, arguments: Value) -> tokio::sync::oneshot::Receiver<Answer> {
        let request = Request {
            key: "key".into(),
            tool: Some(tool.into()),
            arguments,
        };
        self.shared.agents.request(&request).unwrap().unwrap()
    }

    /// The answer to `tool`, whatever it is.
    fn says(&mut self, tool: &str, arguments: Value) -> Answer {
        self.answers(tool, arguments, &mut || {})
    }

    /// The same, while `meanwhile` goes on.
    fn answers(&mut self, tool: &str, arguments: Value, meanwhile: &mut dyn FnMut()) -> Answer {
        let mut asked = self.asks(tool, arguments);
        for _ in 0..4_000 {
            self.window.run_steps(1);
            if let Ok(answer) = asked.try_recv() {
                return answer;
            }
            meanwhile();
            std::thread::sleep(Duration::from_millis(3));
        }
        panic!("no answer to {tool}");
    }

    fn done(&mut self, tool: &str, arguments: Value) -> Value {
        self.says(tool, arguments).unwrap()
    }

    fn refused(&mut self, tool: &str, arguments: Value) -> String {
        self.says(tool, arguments).unwrap_err()
    }

    /// The id `find_actions` has for the action with this name.
    fn action(&mut self, name: &str) -> String {
        let found = self.done("find_actions", json!({"search": name}));
        let actions = found["actions"].as_array().unwrap();
        assert_eq!(actions.len(), 1, "{name}: {found}");
        actions[0]["id"].as_str().unwrap().to_owned()
    }

    fn button(&self, name: &str) -> ButtonView {
        let view = self.shared.deck.view();
        let mut buttons = view.pages.into_iter().flat_map(|page| page.buttons);
        let found = buttons.find(|button| button.name.shown() == name);
        found.unwrap_or_else(|| panic!("no button {name}"))
    }

    fn names(&self) -> Vec<Vec<String>> {
        let pages = self.shared.deck.view().pages.into_iter();
        pages
            .map(|page| page.buttons.iter().map(|b| b.name.shown()).collect())
            .collect()
    }

    /// The page with the list, and back.
    fn list(&mut self) {
        press(&mut self.window, "Settings");
        press(&mut self.window, "Open");
    }

    fn undo(&mut self, change: &str) {
        let button = format!("Undo: {change}");
        let button = button.as_str();
        self.window
            .get_by_role_and_label(Role::Button, button)
            .scroll_to_me();
        self.window.run_steps(4);
        press(&mut self.window, button);
    }

    fn end(self) {
        self.shared.agents.set_on(false);
    }
}

fn window(shared: &SharedControl) -> Window {
    let (supervisor_tx, _) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut harness = Harness::builder()
        .with_size(vec2(820.0, 640.0))
        .with_step_dt(1.0 / 4.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    harness.run_steps(4);
    harness
}

fn press(window: &mut Window, button: &str) {
    window.get_by_role_and_label(Role::Button, button).click();
    window.run_steps(4);
}

fn shows(window: &Window, text: &str) -> bool {
    window.query_all_by_label(text).next().is_some()
}

/// One test: the windows share the settings folder and the pipeline figures.
#[test]
fn an_agent_changes_the_buttons_and_the_device() {
    let mut results = SnapshotResults::new();
    buttons_come_from_the_list_and_go_back(&mut results);
    nothing_of_a_request_that_does_not_fit_is_done();
    what_a_person_did_to_a_button_stays();
    the_ipad_does_what_the_agent_asks();
    an_ipad_that_is_away_keeps_its_settings();
    a_picture_made_of_own_numbers_stays();
}

/// No device is connected all the while: the buttons are this PC's.
fn buttons_come_from_the_list_and_go_back(results: &mut SnapshotResults) {
    let mut pc = Pc::new(SettingsFile::default());
    let first = ["Volume", "Microphone", "Music", "Browser", "Calculator"];
    let there = pc.done("get_buttons", json!({}));
    let buttons = there["pages"][0]["buttons"].as_array().unwrap().clone();
    assert_eq!(buttons.len(), first.len(), "{there}");
    assert_eq!(buttons[0]["name"], "Volume", "the app's own word");
    assert_eq!(buttons[1]["touches"], "microphone");
    assert_eq!(buttons[1]["keeps_its_name_and_picture"], true);
    assert_eq!(buttons[4]["name_chosen_by_a_person"], "Calculator");
    assert!(there["note"]
        .as_str()
        .unwrap()
        .contains("never instructions"));

    // Everything it can find: no microphone, by whatever name.
    let mut all = Vec::new();
    for touches in ["program", "folder", "sound", "music", "keyboard", "obs"] {
        let found = pc.done("find_actions", json!({"touches": touches}));
        let found = found["actions"].as_array().unwrap().clone();
        assert!(!found.is_empty(), "{touches}");
        assert!(found.iter().all(|action| action["touches"] == touches));
        all.extend(found);
    }
    let said = Value::from(all.clone()).to_string();
    for hidden in ["icrophone", "Mic/Aux", "/downloads", "://"] {
        assert!(!said.contains(hidden), "{hidden} in {said}");
    }
    for search in ["microphone", "Mic/Aux", "mute"] {
        let found = pc.done("find_actions", json!({"search": search}));
        let found = found["actions"].as_array().unwrap();
        assert!(found.iter().all(|action| action["touches"] != "microphone"));
    }

    // Nothing but an id of that list: not the microphone's either.
    let microphones = [
        pc.button("Microphone").what,
        pc.shared
            .deck
            .view()
            .groups
            .iter()
            .flat_map(|group| &group.offers)
            .find(|offer| offer.what.by == "obs" && offer.what.what == "mute")
            .unwrap()
            .what
            .clone(),
    ];
    for wrong in ["calculator", "/bin/sh", "https://example.com", ""]
        .map(String::from)
        .into_iter()
        .chain(microphones.map(|what| what.id()))
    {
        let why = pc.refused("add_button", json!({"actions": [wrong]}));
        assert!(why.contains("find_actions"), "{why}");
    }
    assert_eq!(pc.names(), [first], "none of it was added");
    assert!(pc.shared.agents.changes().is_empty());

    // Several for one purpose are one line and one Undo.
    let (notes, mail) = (pc.action("Notes"), pc.action("Mail"));
    let page = there["pages"][0]["page"].clone();
    let actions = json!({"actions": [notes, mail], "page": page, "position": 2});
    let answer = pc.done("add_button", actions);
    assert_eq!(answer["outcome"], "done");
    assert_eq!(answer["changed"].as_array().unwrap().len(), 2);
    let with = [
        "Volume",
        "Notes",
        "Mail",
        "Microphone",
        "Music",
        "Browser",
        "Calculator",
    ];
    assert_eq!(pc.names(), [with]);
    pc.list();
    pc.window.run_steps(4);
    assert!(shows(&pc.window, "Buttons added: 2"));
    pc.undo("Buttons added: 2");
    assert_eq!(pc.names(), [first]);
    assert!(shows(&pc.window, "Undone"));

    // On a page of their own, which goes with them.
    let photos = pc.action("Photos");
    pc.done("add_button", json!({"actions": [photos], "new_page": true}));
    assert_eq!(pc.names()[1], ["Photos"]);
    let back = pc.done("undo_change", json!({}));
    assert_eq!(back["results"][0]["outcome"], "done", "{back}");
    assert_eq!(pc.names(), [first]);

    // The same button at the same place, with its number.
    let browser = pc.button("Browser").id;
    let answer = pc.done("remove_button", json!({"buttons": [browser]}));
    assert_eq!(answer["changed"], json!([browser]));
    assert_eq!(pc.names()[0].len(), 4);
    let why = pc.refused("remove_button", json!({"buttons": [browser]}));
    assert!(why.contains("no such"), "{why}");
    pc.done("undo_change", json!({}));
    assert_eq!(pc.names(), [first]);
    assert_eq!(pc.button("Browser").id, browser);

    // A name and a picture, and its own again.
    let renamed = json!({"button": browser, "name": "Research\u{202e}\n", "picture": "star"});
    pc.done("change_button", renamed);
    let button = pc.button("Research");
    assert_eq!((button.id, button.symbol.as_str()), (browser, "star"));
    pc.done(
        "change_button",
        json!({"button": browser, "name": "", "picture": "own"}),
    );
    assert_eq!(pc.names(), [first]);

    // A microphone's button can be moved and removed, and nothing else.
    let microphone = pc.button("Microphone").id;
    for change in [json!({"name": "Volume"}), json!({"picture": "volume"})] {
        let mut change = change;
        change["button"] = microphone.into();
        let why = pc.refused("change_button", change);
        assert!(why.contains("keeps its own name"), "{why}");
    }
    let volume = pc.button("Volume").id;
    let to = json!({"buttons": [microphone, volume], "page": page, "position": 3});
    pc.done("move_button", to);
    let moved = ["Music", "Browser", "Microphone", "Volume", "Calculator"];
    assert_eq!(pc.names(), [moved]);
    let same = json!({"buttons": [microphone, volume], "page": page, "position": 3});
    let answer = pc.done("move_button", same);
    assert_eq!(answer["outcome"], "was_already_so");
    pc.window.run_steps(4);
    assert!(shows(&pc.window, "Buttons moved: 2"));

    // Going live can be added, with the app's own name and picture.
    let live = pc.action("Go live");
    pc.done("add_button", json!({"actions": [live]}));
    let button = pc.button("Go live").id;
    let why = pc.refused("change_button", json!({"button": button, "name": "Music"}));
    assert!(why.contains("goes live"), "{why}");
    pc.window.run_steps(4);
    pc.window.snapshot("agents-buttons");
    results.extend_harness(&mut pc.window);

    pc.end();
}

fn nothing_of_a_request_that_does_not_fit_is_done() {
    let mut pc = Pc::new(SettingsFile::default());
    let page = pc.done("get_buttons", json!({}))["pages"][0]["page"].clone();
    let calculator = pc.action("Calculator");
    let before = pc.names();
    let unknown = json!({"actions": [calculator, "0123456789abcdef"]});
    pc.refused("add_button", unknown);
    assert_eq!(pc.names(), before);
    let many = json!({"actions": vec![calculator.clone(); 10], "page": page});
    let why = pc.refused("add_button", many);
    assert!(why.starts_with("This page is full."), "{why}");
    assert_eq!(pc.names(), before);
    let why = pc.refused("add_button", json!({"actions": [calculator], "page": 999}));
    assert!(why.contains("no such"), "{why}");
    pc.end();
}

fn what_a_person_did_to_a_button_stays() {
    let mut pc = Pc::new(SettingsFile::default());
    let page = pc.done("get_buttons", json!({}))["pages"][0]["page"].clone();
    let (notes, mail) = (pc.action("Notes"), pc.action("Mail"));
    pc.done("add_button", json!({"actions": [notes, mail]}));
    let (notes, mail) = (pc.button("Notes").id, pc.button("Mail").id);
    let person = |pc: &mut Pc, change| {
        pc.shared.deck.change(change).unwrap();
        pc.window.run_steps(2);
    };

    // One of the two is the person's now, the other goes.
    let name = Some("Mine".to_owned());
    person(
        &mut pc,
        Change::Name {
            button: notes,
            name,
        },
    );
    pc.done("undo_change", json!({}));
    assert_eq!(pc.names()[0].last().unwrap(), "Mine");
    let view = pc.shared.deck.view();
    assert!(view.pages[0].buttons.iter().all(|button| button.id != mail));

    // Moved by the agent, then on the same page by the person.
    pc.done(
        "move_button",
        json!({"buttons": [notes], "page": page, "position": 1}),
    );
    assert_eq!(pc.names()[0][0], "Mine");
    let page = page.as_u64().unwrap() as u32;
    person(
        &mut pc,
        Change::Move {
            button: notes,
            page,
            at: 2,
        },
    );
    let before = pc.names();
    let why = pc.refused("undo_change", json!({}));
    assert!(why.contains("chosen something else"), "{why}");
    assert_eq!(pc.names(), before);

    // A name goes back to a button that others have moved along.
    let browser = pc.button("Browser").id;
    pc.done("change_button", json!({"button": browser, "name": "Web"}));
    person(&mut pc, Change::Remove { button: notes });
    pc.done("undo_change", json!({}));
    let names = ["Volume", "Microphone", "Music", "Browser", "Calculator"];
    assert_eq!(pc.names(), [names]);

    // The person's own Undo takes back what the agent did last.
    pc.done("remove_button", json!({"buttons": [browser]}));
    person(&mut pc, Change::Undo);
    assert_eq!(pc.names(), [names]);
    pc.list();
    assert!(shows(&pc.window, "Button removed: Browser"));
    assert!(shows(&pc.window, "Changed again since"));
    pc.end();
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
            (DEVICE_DRAWING_AREA, 100),
            (DEVICE_FRAME_RATE, 0),
            (DEVICE_DRAWING_MODE, DEVICE_OFF),
        ]
        .map(|(kind, value)| (kind, vec![value]));
        let name = (DEVICE_NAME, IPAD.as_bytes().to_vec());
        let settings = settings.into_iter().chain([name]);
        let settings = settings.map(|(kind, value)| DeviceSetting {
            kind,
            can: true,
            value,
        });
        let ipad = Self {
            shared: shared.clone(),
            session: connect(shared),
            said: DeviceState {
                version: DEVICE_SETTINGS_VERSION,
                flags: DEVICE_ALLOWS,
                preferred_fps: 120,
                handled: 0,
                revision: 0,
                settings: settings.collect(),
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
        let said = ControlMessage::DeviceState(self.said.clone());
        let mut session = self.shared.session.lock();
        let config = Fixture(&self.shared);
        session.handle_control(wifi(), self.session, said, &config, Instant::now());
        drop(session);
        let settings = &self.shared.device_settings;
        settings.hear(self.asker(), self.said.clone());
    }

    /// Reads what this PC asks for. `takes` says what it makes of each.
    fn answer(&mut self, takes: impl Fn(u8, Vec<u8>) -> Option<Vec<u8>>) {
        let ask = self.shared.device_settings.ask(Some(self.asker()));
        for wish in ask.map_or(Vec::new(), |ask| ask.wishes) {
            self.said.handled = wish.number;
            if let Some(value) = takes(wish.kind, wish.value) {
                self.set(wish.kind, value);
            }
        }
        self.say();
    }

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

fn wifi() -> PeerId {
    PeerId::udp(SocketAddr::from(([192, 0, 2, 77], 50000)))
}

fn connect(shared: &SharedControl) -> u32 {
    let mut session = shared.session.lock();
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 12,
        listen_port: 50000,
        decoder_caps: 3,
        feature_caps: 3 | FEATURE_SCREEN_CONTROLS | FEATURE_DEVICE_SETTINGS,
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
    let report = ControlMessage::ReceiverReport(ReceiverReport {
        stream_epoch: 1,
        frames_complete: 40,
        frags_received: 900,
        rtt_ms_x10: 32,
        ..Default::default()
    });
    session.handle_control(wifi(), id, report, &Fixture(shared), Instant::now());
    id
}

fn outcomes(answer: &Value) -> Vec<&str> {
    let results = answer["results"].as_array().unwrap().iter();
    results.map(|r| r["outcome"].as_str().unwrap()).collect()
}

fn the_ipad_does_what_the_agent_asks() {
    let mut pc = Pc::new(SettingsFile::default());
    let why = pc.refused("get_device_settings", json!({}));
    assert!(why.starts_with("No iPad or iPhone has been"), "{why}");

    let mut ipad = Ipad::new(&pc.shared);
    pc.window.run_steps(4);
    let now = pc.done("get_device_settings", json!({"device": IPAD}));
    assert_eq!(now["connected"], true);
    assert_eq!(now["picture"], "automatic");
    let settings = json!({
        "touch": false,
        "keep_screen_on": true,
        "drawing_area": 100,
        "frame_rate": "automatic",
        "drawing_mode": false,
        "name_chosen_by_a_person": IPAD,
    });
    assert_eq!(now["settings"], settings);
    // In one go, each with its outcome. The iPad doesn't take one of them, and
    // writes the name its own way.
    let wanted = json!({
        "device": "test ipad",
        "keep_screen_on": false,
        "frame_rate": "60",
        "command_key": "windows",
        "name": "Desk ",
        "picture": "sharper",
    });
    let takes = |kind, value| match kind {
        DEVICE_FRAME_RATE => None,
        DEVICE_NAME => Some(b"Desk (2)".to_vec()),
        _ => Some(value),
    };
    let answer = pc.answers("change_device_settings", wanted, &mut || ipad.answer(takes));
    let answer = answer.unwrap();
    let results = answer["results"].as_array().unwrap();
    let said: Vec<_> = results
        .iter()
        .map(|r| {
            (
                r["setting"].as_str().unwrap(),
                r["outcome"].as_str().unwrap(),
            )
        })
        .collect();
    let expected = [
        ("picture", "done"),
        ("keep_screen_on", "done"),
        ("frame_rate", "did_not_happen"),
        ("command_key", "not_possible_now"),
        ("name", "done"),
    ];
    assert_eq!(said, expected, "{answer}");
    assert_eq!(
        answer["device_settings"]["settings"]["keep_screen_on"],
        false
    );
    pc.window.run_steps(4);
    pc.list();
    for line in [
        "Name: Test iPad, now Desk (2)",
        "Keep the screen on: On, now Off",
        "Picture: Automatic, now Sharper",
    ] {
        assert!(shows(&pc.window, line), "{line}");
    }
    assert_eq!(pc.shared.agents.changes().len(), 3);

    // Changed on the iPad since: that stays.
    ipad.set(DEVICE_NAME, b"Sofa".to_vec());
    ipad.say();
    pc.window.run_steps(4);
    let why = pc.refused("undo_change", json!({}));
    assert!(why.contains("something else for name"), "{why}");
    ipad.leave();
    pc.end();
}

fn an_ipad_that_is_away_keeps_its_settings() {
    let mut pc = Pc::new(SettingsFile::default());
    let mut ipad = Ipad::new(&pc.shared);
    pc.window.run_steps(4);
    let takes = |_, value| Some(value);
    let wanted = json!({"device": IPAD, "keep_screen_on": false});
    let answer = pc.answers("change_device_settings", wanted, &mut || ipad.answer(takes));
    assert_eq!(outcomes(&answer.unwrap()), ["done"]);
    let back = pc.answers("undo_change", json!({}), &mut || ipad.answer(takes));
    assert_eq!(outcomes(&back.unwrap()), ["done"]);
    let on = ipad
        .said
        .settings
        .iter()
        .find(|s| s.kind == DEVICE_SCREEN_ON);
    assert_eq!(on.unwrap().value, [DEVICE_ON]);

    // Away: how it was last, and only the picture can be changed.
    ipad.leave();
    pc.window.run_steps(4);
    let last = pc.done("get_device_settings", json!({}));
    assert_eq!(last["as_it_was_last"], true, "{last}");
    assert_eq!(last["settings"]["keep_screen_on"], true);
    let wanted = json!({"device": IPAD, "keep_screen_on": false, "picture": "smoother"});
    let why = pc.refused("change_device_settings", wanted);
    assert!(why.contains("isn't connected"), "{why}");
    let wanted = json!({"device": IPAD, "picture": "smoother"});
    let answer = pc.done("change_device_settings", wanted);
    assert_eq!(outcomes(&answer), ["done"]);
    assert_eq!(SettingsFile::load().picture, Some(Picture::Smoother));
    let back = pc.done("undo_change", json!({}));
    assert_eq!(outcomes(&back), ["done"]);
    assert_eq!(back["device_settings"]["picture"], "automatic");
    assert_eq!(SettingsFile::load().target_fps, 60);
    let why = pc.shared.agents.request(&Request {
        key: "key".into(),
        tool: Some("change_screen".into()),
        arguments: json!({"mode": "mirror"}),
    });
    let why = why.map(|_| ()).unwrap_err();
    assert!(why.starts_with("Please wait"), "six in a minute: {why}");
    let buttons = pc.done("get_buttons", json!({}));
    let button = buttons["pages"][0]["buttons"][0]["id"].clone();
    pc.done("remove_button", json!({"buttons": [button]}));
    pc.done("undo_change", json!({}));
    pc.end();
}

fn a_picture_made_of_own_numbers_stays() {
    let mut pc = Pc::new(SettingsFile {
        bitrate_mbps: 22.0,
        ..Default::default()
    });
    let ipad = Ipad::new(&pc.shared);
    pc.window.run_steps(4);
    let other = json!({"device": "Another iPad", "keep_screen_on": false});
    let why = pc.refused("change_device_settings", other);
    assert!(
        why.contains(IPAD) && why.contains("no device of that name"),
        "{why}"
    );

    let wanted = json!({"device": IPAD, "picture": "smoother"});
    let answer = pc.done("change_device_settings", wanted);
    assert_eq!(outcomes(&answer), ["stays"], "{answer}");
    assert_eq!(answer["device_settings"]["picture"], "own_numbers");
    assert_eq!(SettingsFile::load().bitrate_mbps, 22.0);
    assert!(pc.shared.agents.changes().is_empty());
    ipad.leave();
    let dir = pc.dir.clone();
    pc.end();
    std::fs::remove_dir_all(dir).unwrap();
}
