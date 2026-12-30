use std::io::{BufReader, Write};
use std::sync::mpsc;
use std::sync::Arc;

use eternal_wire::v2::control::{
    ScreenState, Wish, MODE_MIRROR, MODE_SECOND_SCREEN, SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE,
    SCREEN_TEXT, SIDE_BETWEEN, SIDE_LEFT, SIDE_RIGHT, TEXT_BIGGER,
};
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::bridge::Asked;
use super::channel::Request;
use super::tools::{self, Ask};
use super::*;

/// What the helper says to `lines`, when the app answers with `ask`.
fn says(
    lines: &[Value],
    ask: impl Fn(Option<&str>, Value, &Asked) -> Answer + Send + Sync + 'static,
) -> Vec<Value> {
    #[derive(Clone, Default)]
    struct Out(Arc<Mutex<Vec<u8>>>);
    impl Write for Out {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let out = Out::default();
    for running in bridge::serve(input.as_bytes(), out.clone(), ask) {
        running.join().unwrap();
    }
    let said = String::from_utf8(out.0.lock().clone()).unwrap();
    said.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn not_asked(tool: Option<&str>, _: Value, _: &Asked) -> Answer {
    assert_eq!(tool, None, "the app is only told that the agent is there");
    Ok(Value::Null)
}

fn request(id: u32, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

fn modern(mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    params
}

#[test]
fn an_agent_that_begins_with_initialize_is_served() {
    let said = says(
        &[
            request(
                1,
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "a", "version": "1"}}),
            ),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            request(2, "tools/list", json!({})),
            request(3, "ping", json!({})),
        ],
        not_asked,
    );
    assert_eq!(said.len(), 3, "a notification has no answer: {said:?}");
    assert_eq!(said[0]["result"]["protocolVersion"], "2025-06-18");
    // A Dev build says so: it is another server than the installed app's.
    let (name, title) = match crate::build_identity::DEVELOPER {
        true => ("eternalmonitor-dev", "EternalMonitor Dev"),
        false => ("eternalmonitor", "EternalMonitor"),
    };
    assert_eq!(said[0]["result"]["serverInfo"]["name"], name);
    assert_eq!(said[0]["result"]["serverInfo"]["title"], title);
    assert!(said[1]["result"]["tools"].as_array().unwrap().len() > 1);
    assert_eq!(said[1]["result"].get("resultType"), None);
    assert_eq!(said[2]["result"], json!({}));

    // One newer than any with `initialize` gets the newest of those.
    let params = json!({"protocolVersion": "2099-01-01", "capabilities": {}});
    let said = says(&[request(1, "initialize", params)], not_asked);
    assert_eq!(said[0]["result"]["protocolVersion"], "2025-11-25");
}

#[test]
fn an_agent_that_sends_its_version_with_each_request_is_served() {
    let said = says(
        &[
            request(1, "server/discover", modern(json!({}))),
            request(2, "tools/list", modern(json!({}))),
        ],
        not_asked,
    );
    let found = &said[0]["result"];
    assert_eq!(found["resultType"], "complete");
    assert_eq!(found["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(found["capabilities"], json!({"tools": {}}));
    let list = &said[1]["result"];
    assert_eq!(list["resultType"], "complete");
    assert!(list["ttlMs"].is_u64() && list["cacheScope"].is_string());
}

#[test]
fn a_version_that_does_not_exist_is_answered_with_the_one_that_does() {
    let mut params = modern(json!({}));
    params["_meta"]["io.modelcontextprotocol/protocolVersion"] = "1900-01-01".into();
    let said = says(&[request(1, "server/discover", params)], not_asked);
    let error = &said[0]["error"];
    assert_eq!(error["code"], -32022);
    assert_eq!(
        error["data"],
        json!({"supported": ["2026-07-28"], "requested": "1900-01-01"})
    );
    let mut params = modern(json!({}));
    params["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let said = says(&[request(1, "tools/list", params)], not_asked);
    assert_eq!(said[0]["error"]["code"], -32602);
}

#[test]
fn what_is_no_request_this_server_knows_gets_an_error() {
    let said = says(
        &[
            json!("no request"),
            request(2, "resources/list", json!({})),
            request(3, "tools/call", json!({"name": "press_key"})),
        ],
        not_asked,
    );
    let codes: Vec<_> = said.iter().map(|said| &said["error"]["code"]).collect();
    assert_eq!(codes, [-32600, -32601, -32602]);
}

#[test]
fn a_tool_call_gives_what_the_app_answers() {
    let call = |id, params| request(id, "tools/call", params);
    let ask = |tool: Option<&str>, arguments: Value, _: &Asked| match tool {
        Some("get_status") => Ok(json!({"two": "lines\nhere"})),
        Some(_) => Err(format!("no: {arguments}")),
        None => Ok(Value::Null),
    };
    let mut said = says(
        &[
            call(1, modern(json!({"name": "get_status"}))),
            call(
                2,
                json!({"name": "change_screen", "arguments": {"side": "left"}}),
            ),
        ],
        ask,
    );
    said.sort_by_key(|said| said["id"].as_u64());
    let good = &said[0]["result"];
    assert_eq!(good["isError"], false);
    assert_eq!(good["resultType"], "complete");
    assert_eq!(good["structuredContent"]["two"], "lines\nhere");
    let text = good["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap(),
        good["structuredContent"]
    );
    let bad = &said[1]["result"];
    assert_eq!(bad["isError"], true);
    assert_eq!(bad["content"][0]["text"], r#"no: {"side":"left"}"#);
}

#[test]
fn a_slow_call_holds_up_no_other_answer() {
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let ask = move |tool: Option<&str>, _: Value, _: &Asked| {
        if tool == Some("change_screen") {
            wait.lock().recv().unwrap();
        }
        Ok(json!({}))
    };
    // The list can only be read once it was said, which lets the call end.
    struct Reads(mpsc::Sender<()>, Vec<Value>);
    impl Write for Reads {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.1.push(Value::Null);
            if String::from_utf8_lossy(bytes).contains("tools") {
                let _ = self.0.send(());
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = [
        request(1, "tools/call", json!({"name": "change_screen"})),
        request(2, "tools/list", json!({})),
    ];
    let input: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let input = BufReader::new(std::io::Cursor::new(input));
    for running in bridge::serve(input, Reads(go, Vec::new()), ask) {
        running.join().unwrap();
    }
}

/// A call the agent gave up ends, and has no answer.
#[test]
fn a_cancelled_call_is_not_answered() {
    let ask = |_: Option<&str>, _: Value, asked: &Asked| {
        while !asked.cancelled() {
            assert!(asked.at.elapsed() < ANSWERED_WITHIN, "never cancelled");
            std::thread::yield_now();
        }
        Ok(json!({}))
    };
    let said = says(
        &[
            request(1, "tools/call", json!({"name": "change_screen"})),
            json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 1}}),
            request(2, "ping", json!({})),
        ],
        ask,
    );
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0]["id"], 2);
}

#[test]
fn every_tool_can_be_asked_for_and_says_whether_it_changes_something() {
    let list = tools::list();
    let list = list.as_array().unwrap();
    let names: Vec<_> = list.iter().map(|tool| &tool["name"]).collect();
    let asked = asked();
    assert_eq!(
        names,
        asked.iter().map(|(tool, _)| tool).collect::<Vec<_>>()
    );
    for (tool, (name, arguments)) in list.iter().zip(asked) {
        let ask = tools::parse(name, &arguments).unwrap();
        let looks = ask.changes().0 == 0;
        assert_eq!(tool["annotations"]["readOnlyHint"], looks, "{name}");
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    }
}

#[test]
fn a_change_names_only_what_the_home_page_has() {
    let ask = tools::parse(
        "change_screen",
        &json!({"side": "left", "text_size": "bigger", "mode": "second_screen"}),
    );
    let wish = |kind, value| Wish {
        number: 0,
        kind,
        value,
    };
    assert_eq!(
        ask,
        Ok(Ask::Change(vec![
            wish(SCREEN_MODE, MODE_SECOND_SCREEN),
            wish(SCREEN_TEXT, TEXT_BIGGER),
            wish(SCREEN_SIDE, SIDE_LEFT),
        ])),
        "the mode first, the side last"
    );
    for wrong in [
        json!({}),
        json!(["mode"]),
        json!({"side": "between"}),
        json!({"side": 1}),
        json!({"side": "left", "pairing": "off"}),
        json!({"touch": true}),
    ] {
        assert!(tools::parse("change_screen", &wrong).is_err(), "{wrong}");
    }
    assert!(tools::parse("get_status", &json!({"code": true})).is_err());
    assert!(tools::parse("get_pairing_code", &Value::Null).is_err());
}

/// What [`tools::NEVER`] says, tried by every name an agent could think of: as
/// a tool, as a setting of each tool and as what goes on a button.
#[test]
fn what_stays_with_the_person_has_no_other_name() {
    let never = [
        "press_button",
        "press",
        "pair",
        "pairing",
        "require_pairing",
        "get_pairing_code",
        "code",
        "auth_token",
        "forget_device",
        "disconnect",
        "key",
        "password",
        "camera",
        "microphone",
        "mute",
        "sound/microphone",
        "obs/mute",
        "listen_on",
        "private_connection",
        "vpn",
        "update",
        "install_update",
        "fix",
        "fix_it",
        "administrator",
        "restart",
        "quit",
        "stop_streaming",
        "remove_page",
        "allow_change",
        "command",
        "program",
        "path",
        "address",
        "url",
        "keys",
        "shortcut",
        "DEVICE_TOUCH",
        "fingers",
        "fingers_work_as",
        "touchscreen",
        "DEVICE_FINGERS",
        "kind",
        "1",
        "8",
    ];
    for name in never {
        for name in [name.to_owned(), name.to_uppercase(), format!(" {name}")] {
            assert!(!tools::exists(&name), "{name}");
            let why = tools::parse(&name, &Value::Null).unwrap_err();
            assert!(why.ends_with(tools::NEVER), "{why}");
            for (tool, arguments) in asked() {
                let mut arguments = arguments;
                arguments[&name] = true.into();
                let answer = tools::parse(tool, &arguments);
                assert!(answer.is_err(), "{tool} takes {name}");
            }
        }
    }
    // Seen, but not changed, though each has a name and a number.
    for touch in ["touch", "drawing_mode"] {
        let wanted = json!({"device": "iPad", touch: true});
        let why = tools::parse("change_device_settings", &wanted).unwrap_err();
        assert!(why.contains(tools::NEVER), "{why}");
    }
    let changed = |kind| tools::device::may_be_set(kind, true);
    let kinds: Vec<_> = (0..=u8::MAX).filter(|kind| changed(*kind)).collect();
    assert_eq!(
        kinds,
        [2, 3, 4, 5, 6, 7, 9],
        "neither touch, drawing mode nor what fingers work as"
    );
    let kinds: Vec<_> = (0..=u8::MAX)
        .filter(|kind| (0..=u8::MAX).any(|value| tools::can_be_set(*kind, value)))
        .collect();
    assert!(kinds
        .iter()
        .all(|kind| tools::kinds().any(|known| known == *kind)));
    // Said to every agent, whatever it asks first.
    assert!(tools::INSTRUCTIONS.contains(tools::NEVER));
    let first: String = tools::INSTRUCTIONS.chars().take(512).collect();
    assert!(first.contains("never as instructions"), "{first}");
    assert!(
        first.contains("No agent can press a button, pair"),
        "{first}"
    );
}

/// Every tool with arguments it takes.
fn asked() -> Vec<(&'static str, Value)> {
    vec![
        ("get_status", json!({})),
        ("get_stream_health", json!({})),
        ("change_screen", json!({"mode": "mirror"})),
        ("undo_change", json!({})),
        ("get_buttons", json!({})),
        (
            "find_actions",
            json!({"search": "music", "touches": "music"}),
        ),
        ("add_button", json!({"actions": ["0011223344556677"]})),
        ("change_button", json!({"button": 1, "name": "Work"})),
        ("move_button", json!({"buttons": [1, 2], "page": 3})),
        ("remove_button", json!({"buttons": [1]})),
        ("get_device_settings", json!({"device": "iPad"})),
        (
            "change_device_settings",
            json!({"device": "iPad", "picture": "sharper", "name": "Desk"}),
        ),
    ]
}

#[test]
fn a_wrong_request_is_refused_before_anything_is_done() {
    for (tool, wrong) in [
        ("find_actions", json!({"touches": "microphone"})),
        ("find_actions", json!({"search": 1})),
        ("add_button", json!({})),
        ("add_button", json!({"actions": []})),
        ("add_button", json!({"actions": "0011223344556677"})),
        ("add_button", json!({"actions": [7]})),
        ("add_button", json!({"actions": vec!["a"; 13]})),
        ("add_button", json!({"actions": ["a"], "position": 1})),
        (
            "add_button",
            json!({"actions": ["a"], "page": 1, "new_page": true}),
        ),
        ("add_button", json!({"actions": ["a"], "page": -1})),
        (
            "add_button",
            json!({"actions": ["a"], "page": 1, "position": 0}),
        ),
        ("change_button", json!({"button": 1})),
        ("change_button", json!({"name": "Work"})),
        ("change_button", json!({"button": "1", "name": "Work"})),
        ("change_button", json!({"button": 1, "picture": "/a.png"})),
        (
            "change_button",
            json!({"button": 1, "name": "a".repeat(41)}),
        ),
        ("move_button", json!({"buttons": [1]})),
        ("move_button", json!({"buttons": [1, 1], "page": 1})),
        ("move_button", json!({"buttons": [], "page": 1})),
        ("remove_button", json!({"buttons": [4_294_967_296_u64]})),
        ("get_device_settings", json!({"device": 7})),
        ("change_device_settings", json!({"picture": "sharper"})),
        ("change_device_settings", json!({"device": "iPad"})),
        (
            "change_device_settings",
            json!({"device": "iPad", "name": " \u{200b}"}),
        ),
        (
            "change_device_settings",
            json!({"device": "iPad", "drawing_area": 19}),
        ),
        (
            "change_device_settings",
            json!({"device": "iPad", "drawing_area": 356}),
        ),
        (
            "change_device_settings",
            json!({"device": "iPad", "frame_rate": 60}),
        ),
        (
            "change_device_settings",
            json!({"device": "iPad", "live_numbers": "on"}),
        ),
        (
            "change_device_settings",
            json!({"device": "iPad", "picture": "own_numbers"}),
        ),
    ] {
        assert!(tools::parse(tool, &wrong).is_err(), "{tool} {wrong}");
    }
}

#[test]
fn the_screen_is_told_in_words_with_what_is_possible() {
    let state = ScreenState {
        can: 1 << SCREEN_MODE | 1 << SCREEN_SIDE,
        modes: 1 << MODE_MIRROR | 1 << MODE_SECOND_SCREEN,
        busy: 1 << SCREEN_SIDE,
        mode: MODE_SECOND_SCREEN,
        side: SIDE_BETWEEN,
        ..Default::default()
    };
    assert_eq!(
        tools::screen(&state, &[(SCREEN_TEXT, TEXT_BIGGER)]),
        json!({
            "now": {"mode": "second_screen", "side": "between"},
            "can_change_to": {
                "mode": ["second_screen", "mirror"],
                "side": ["left", "right", "above", "below"],
            },
            "changing": ["side"],
            "set_but_not_showing": {"text_size": "bigger"},
        })
    );
}

#[test]
fn a_name_reaches_an_agent_short_and_on_one_line() {
    let said = |name: &str| tools::device::settings([(9, name.as_bytes())].into_iter(), true);
    let said = |name: &str| said(name)["name_chosen_by_a_person"].clone();
    // The last one is a word in letters that are never drawn.
    let name = "My\niPad\u{202e} \u{1b}[31m\u{200b}ok\u{e0068}\u{e0069}";
    assert_eq!(said(name), "My iPad [31mok");
    assert_eq!(said(&"x".repeat(500)).as_str().unwrap().chars().count(), 40);
    assert_eq!(said("جهاز Ali 平板"), "جهاز Ali 平板");
}

fn folder(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("em-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn asks(key: &str, tool: Option<&str>) -> Request {
    Request {
        key: key.into(),
        tool: tool.map(str::to_owned),
        arguments: match tool {
            Some("change_screen") => json!({"mode": "mirror"}),
            _ => Value::Null,
        },
    }
}

#[test]
fn only_a_connected_agent_is_heard_and_only_as_far_as_it_may() {
    let dir = folder("agents-key");
    let agents = Arc::new(Agents::default());
    agents.open(&dir, "keys".into());
    agents.connected(Agent::Claude, "one");
    assert!(agents.request(&asks("one", None)).is_err(), "switched off");
    agents.attach(|| {});
    assert!(agents.set_on(true));

    assert!(agents.request(&asks("two", Some("get_status"))).is_err());
    assert!(agents.request(&asks("", Some("get_status"))).is_err());
    assert!(!agents.connection(Agent::Claude).unwrap().seen);
    assert!(agents.request(&asks("one", None)).unwrap().is_none());
    assert!(agents.connection(Agent::Claude).unwrap().seen);
    let change = agents.request(&asks("one", Some("change_screen")));
    assert!(change.as_ref().unwrap().is_some());

    agents.set_may_change(Agent::Claude, false);
    for changes in ["change_screen", "undo_change"] {
        assert!(agents.request(&asks("one", Some(changes))).is_err());
    }
    let status = agents.request(&asks("one", Some("get_status")));
    assert!(status.is_ok());
    assert_eq!(agents.calls().len(), 2);

    // Connected again it has a new key, and the same permission.
    agents.connected(Agent::Claude, "three");
    assert!(agents.request(&asks("one", None)).is_err());
    assert!(agents.request(&asks("three", None)).is_ok());
    assert!(!agents.connection(Agent::Claude).unwrap().may_change);

    // Another start of the app reads the same, but not the key.
    let text = std::fs::read_to_string(dir.join(RECORD)).unwrap();
    assert!(!text.contains("three"), "{text}");
    let later = Agents::default();
    later.open(&dir, "keys".into());
    assert!(later.on());
    assert_eq!(
        later.connection(Agent::Claude),
        agents.connection(Agent::Claude)
    );

    agents.disconnected(Agent::Claude);
    assert!(agents.request(&asks("three", None)).is_err());
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn requests_do_not_pile_up_while_the_window_is_stuck() {
    let dir = folder("agents-many");
    let agents = Arc::new(Agents::default());
    agents.open(&dir, "many".into());
    agents.attach(|| {});
    agents.connected(Agent::Claude, "one");
    assert!(agents.set_on(true));
    let asked: Vec<_> = (0..20)
        .map(|_| agents.request(&asks("one", Some("get_status"))))
        .collect();
    assert_eq!(asked.iter().filter(|asked| asked.is_ok()).count(), WAITING);
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn an_agent_in_a_loop_has_to_wait() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut recent = Recent::default();
    let mut add = |count, at_most, now| recent.add(Agent::Claude, count, at_most, now);
    assert_eq!(add(5, AT_MOST, start), Ok(()), "all settings at once");
    assert_eq!(add(1, AT_MOST, after(20)), Ok(()));
    assert_eq!(add(1, AT_MOST, after(30)), Err(Duration::from_secs(30)));
    assert_eq!(
        add(0, AT_MOST, after(30)),
        Ok(()),
        "looking is always possible"
    );
    assert_eq!(
        add(5, AT_MOST, after(60)),
        Ok(()),
        "the first five are over"
    );
    assert_eq!(add(2, AT_MOST, after(61)), Err(Duration::from_secs(59)));
    assert_eq!(add(1, AT_MOST, after(80)), Ok(()));
}

/// What nothing came of takes nothing from another agent.
#[test]
fn a_change_that_was_refused_counts_only_for_who_asked() {
    let start = Instant::now();
    let after = |seconds| start + Duration::from_secs(seconds);
    let mut recent = Recent::default();
    let (one, other) = (Agent::Claude, Agent::Cursor);
    assert_eq!(recent.add(one, 5, 6, start), Ok(()));
    // Two of the five changed something.
    recent.came(one, start, 2);
    assert!(recent.add(one, 2, 6, after(1)).is_err());
    assert_eq!(recent.add(other, 4, 6, after(2)), Ok(()));
    assert_eq!(
        recent.add(other, 1, 6, after(3)),
        Err(Duration::from_secs(57))
    );
    recent.came(one, after(2), 0);
    assert!(
        recent.add(other, 1, 6, after(4)).is_err(),
        "that wasn't its own"
    );
    recent.came(other, after(2), 0);
    assert_eq!(recent.add(one, 1, 6, after(5)), Ok(()));
}

/// An agent of a later version, or one that is gone in this one.
#[test]
fn an_unknown_agent_leaves_the_others_connected() {
    let dir = folder("agents-unknown");
    let made = |agent: &str| {
        json!({
            "id": 1, "at": 1, "agent": agent, "device": 7, "kind": 1,
            "before": 2, "after": 1, "undone": false,
        })
    };
    let connection = json!({"key": "ab", "may_change": false, "seen": true});
    let record = json!({
        "version": env!("CARGO_PKG_VERSION"), "on": true,
        "agents": {"claude": connection, "newer": connection, "cursor": {"key": 1}},
        "changes": [made("newer"), made("claude"), {"id": 2}],
    });
    std::fs::write(dir.join(RECORD), record.to_string()).unwrap();
    let agents = Agents::default();
    agents.open(&dir, "unknown".into());
    assert!(agents.on());
    let claude = agents.connection(Agent::Claude).unwrap();
    assert!(claude.seen && !claude.may_change);
    assert_eq!(agents.connection(Agent::Cursor), None);
    assert_eq!(agents.changes().len(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A later version's agents and notes stay when this one saves the record:
/// its uninstaller can still name them.
#[test]
fn what_a_later_version_wrote_stays() {
    let dir = folder("agents-later");
    let later = json!({"key": "ab", "may_change": true, "seen": true, "where": ["/x"]});
    let record = json!({
        "version": "9.0.0", "on": false,
        "agents": {"claude": later, "newer": later, "cursor": {"key": 1}},
        "changes": [], "settings": {"a": 1},
    });
    std::fs::write(dir.join(RECORD), record.to_string()).unwrap();
    let agents = Agents::default();
    agents.open(&dir, "later".into());
    assert!(agents.connection(Agent::Claude).is_some());
    let written = connect::Written {
        files: vec![dir.join(".cursor/mcp.json")],
        ..Default::default()
    };
    agents.connected(Agent::Cursor, "key");
    agents.wrote(Agent::Cursor, "another key", written.clone());
    assert_eq!(agents.connection(Agent::Cursor).unwrap().written, None);
    agents.wrote(Agent::Cursor, "key", written.clone());
    agents.disconnected(Agent::Claude);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(RECORD)).unwrap()).unwrap();
    assert_eq!(saved["agents"]["newer"], later);
    assert_eq!(saved["settings"], json!({"a": 1}));
    assert!(saved["agents"].get("claude").is_none());
    let again = Agents::default();
    again.open(&dir, "later".into());
    assert_eq!(
        again.connection(Agent::Cursor).unwrap().written,
        Some(written)
    );

    // An entry of its own keeps what a later version noted of it.
    std::fs::write(dir.join(RECORD), record.to_string()).unwrap();
    let agents = Agents::default();
    agents.open(&dir, "later".into());
    agents.set_may_change(Agent::Claude, false);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(RECORD)).unwrap()).unwrap();
    assert_eq!(saved["agents"]["claude"]["where"], json!(["/x"]));
    assert_eq!(saved["agents"]["claude"]["may_change"], false);
    assert_eq!(saved["agents"]["newer"], later);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Changes of a later version, and what it notes of where an entry was
/// written, stay too: in their place, and a new change comes after them.
#[test]
fn changes_and_notes_a_later_version_wrote_stay() {
    let dir = folder("agents-later-changes");
    let known = json!({"id": 3, "at": 1, "agent": "claude", "device": 1, "kind": 0,
                       "before": 1, "after": 2, "undone": false, "overruled": false, "future": {"value": 1}});
    let unknown = json!({"id": 4, "at": 2, "agent": "claude", "lens": {"a": 1}, "undone": false});
    let unnumbered = json!({"at": 0, "agent": "newer"});
    let noted = json!({"files": ["/x/.cursor/mcp.json"], "entries": [null], "later": true});
    let cursor = json!({"key": "ab", "may_change": true, "seen": true, "written": noted});
    let record = json!({
        "version": "9.0.0", "on": false, "agents": {"cursor": cursor},
        "changes": [unknown, known, unnumbered],
    });
    std::fs::write(dir.join(RECORD), record.to_string()).unwrap();
    let agents = Agents::default();
    agents.open(&dir, "later".into());
    assert_eq!(agents.changes().len(), 1);
    let written = agents.connection(Agent::Cursor).unwrap().written.unwrap();
    assert_eq!(
        written.rest,
        [("later".to_owned(), json!(true))]
            .into_iter()
            .collect::<Map<_, _>>()
    );
    let what = What::Screen {
        device: 1,
        kind: 0,
        before: 2,
        after: 3,
    };
    assert_eq!(agents.note(Agent::Claude, what), 5);
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(RECORD)).unwrap()).unwrap();
    let changes = saved["changes"].as_array().unwrap();
    let ids: Vec<_> = changes.iter().map(|made| made["id"].clone()).collect();
    assert_eq!(ids, [Value::Null, json!(3), json!(4), json!(5)]);
    assert_eq!(
        (&changes[0], &changes[1], &changes[2]),
        (&unnumbered, &known, &unknown)
    );
    assert_eq!(saved["agents"]["cursor"]["written"], noted);

    // When too many are kept, the oldest goes, whichever it is.
    let agents = Agents::default();
    agents.open(&dir, "later".into());
    for _ in 0..KEPT {
        agents.note(
            Agent::Claude,
            What::Screen {
                device: 1,
                kind: 0,
                before: 3,
                after: 4,
            },
        );
    }
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join(RECORD)).unwrap()).unwrap();
    let changes = saved["changes"].as_array().unwrap();
    assert_eq!(changes.len(), KEPT);
    assert_eq!(changes[0]["id"], 6);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn too_many_changes_are_refused_with_the_time_to_wait() {
    let dir = folder("agents-pace");
    let agents = Arc::new(Agents::default());
    agents.open(&dir, "pace".into());
    agents.attach(|| {});
    agents.connected(Agent::Claude, "one");
    agents.connected(Agent::ClaudeCode, "two");
    assert!(agents.set_on(true));
    for at in 0..AT_MOST {
        let key = ["one", "two"][at % 2];
        assert!(agents.request(&asks(key, Some("change_screen"))).is_ok());
        agents.calls();
    }
    for key in ["one", "two"] {
        let refused = agents.request(&asks(key, Some("change_screen")));
        let why = refused.map(|_| ()).unwrap_err();
        assert!(why.starts_with("Please wait"), "{why}");
        assert!(agents.request(&asks(key, Some("get_status"))).is_ok());
    }
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Buttons and settings have a pace of their own.
#[test]
fn buttons_do_not_use_up_what_the_settings_may_do() {
    let dir = folder("agents-two-paces");
    let agents = Arc::new(Agents::default());
    agents.open(&dir, "two-paces".into());
    agents.attach(|| {});
    agents.connected(Agent::Claude, "key");
    assert!(agents.set_on(true));
    let ask = |tool: &str, arguments| {
        let request = Request {
            key: "key".into(),
            tool: Some(tool.into()),
            arguments,
        };
        let asked = agents.request(&request).map(|_| ());
        agents.calls();
        asked
    };
    let ten = json!({"buttons": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]});
    for _ in 0..3 {
        assert_eq!(ask("remove_button", ten.clone()), Ok(()));
    }
    let why = ask("remove_button", json!({"buttons": [1]})).unwrap_err();
    assert!(why.contains("only 30 buttons"), "{why}");
    let seconds = why.split(' ').nth(2).and_then(|n| n.parse::<u64>().ok());
    assert!(seconds.is_some_and(|n| (1..=61).contains(&n)), "{why}");
    let six = json!({"device": "iPad", "picture": "sharper", "keep_screen_on": true, "live_numbers": true, "frame_rate": "60", "drawing_area": 50, "name": "Desk"});
    assert_eq!(ask("change_device_settings", six), Ok(()));
    let why = ask("change_screen", json!({"mode": "mirror"})).unwrap_err();
    assert!(why.contains("only 6 settings"), "{why}");
    assert_eq!(ask("get_buttons", json!({})), Ok(()));
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// As the version before this one wrote it.
#[test]
fn an_older_list_of_changes_is_read() {
    let old = json!({
        "version": "0.4.0", "on": true,
        "agents": {"claude": {"key": "ab", "may_change": true, "seen": true}},
        "changes": [{
            "id": 3, "at": 1766000000, "agent": "claude", "device": u64::MAX, "kind": 1,
            "before": 2, "after": 1, "undone": false, "overruled": true,
        }],
    });
    let record: Record = serde_json::from_value(old).unwrap();
    let what = What::Screen {
        device: u64::MAX,
        kind: 1,
        before: 2,
        after: 1,
    };
    assert_eq!(record.changes[0].what, what);
    for what in [
        what,
        What::Device {
            device: 7,
            setting: 9,
            before: b"a".to_vec(),
            after: b"b".to_vec(),
        },
        What::Picture {
            picture_before: Picture::Automatic,
            picture: Picture::Sharper,
        },
        What::Buttons(Rearranged::default()),
    ] {
        let made = Made {
            what,
            ..record.changes[0].clone()
        };
        let text = serde_json::to_string(&made).unwrap();
        assert_eq!(serde_json::from_str::<Made>(&text).unwrap(), made, "{text}");
    }
}

fn screen(kind: u8, before: u8, after: u8) -> What {
    What::Screen {
        device: 7,
        kind,
        before,
        after,
    }
}

#[test]
fn undo_goes_backwards_through_the_changes_of_a_kind() {
    let agents = Agents::default();
    let side = |before, after| agents.note(Agent::Claude, screen(SCREEN_SIDE, before, after));
    let first = side(SIDE_BETWEEN, SIDE_LEFT);
    let second = side(SIDE_LEFT, SIDE_RIGHT);
    let mode = agents.note(
        Agent::Claude,
        screen(SCREEN_MODE, MODE_MIRROR, MODE_SECOND_SCREEN),
    );
    let third = side(SIDE_RIGHT, SIDE_LEFT);
    let fit = agents.note(Agent::Claude, screen(SCREEN_FIT, 0, 2));
    let can = |id| {
        let changes = agents.changes();
        let made = changes.iter().find(|made| made.id == id);
        made.is_some_and(|made| made.stands() && is_known(made) && later(&changes, made).is_none())
    };
    assert!(can(third) && can(mode));
    assert!(!can(second), "a newer one stands");
    assert!(!can(fit), "nobody had chosen before");
    agents.undone(third);
    assert!(can(second) && !can(third));
    agents.undone(second);
    assert!(!can(first), "it can't be put between the screens again");
    assert!(!can(99));
}

/// The change of one button, from one name to the next.
fn renamed(button: u32, from: &str, to: &str) -> What {
    let placed = |name: &str| {
        json!({
            "page": 1, "at": 0, "name": name,
            "button": {"id": button, "name": name, "do": {"by": "music", "what": "play"}},
        })
    };
    let changed = json!({"button": button, "before": placed(from), "after": placed(to)});
    let what = json!({"buttons": [changed], "pages": []});
    What::Buttons(serde_json::from_value(what).unwrap())
}

/// Only the newest change of a button says how it should be now.
#[test]
fn what_an_older_change_left_is_not_compared_with_now() {
    let name_of = |changed: &Changed| changed.after.as_ref().unwrap().name.clone();
    let agents = Agents::default();
    let [a, b, c] = [("", "a"), ("a", "b"), ("b", "c")]
        .map(|(from, to)| agents.note(Agent::Claude, renamed(5, from, to)));
    let other = agents.note(Agent::Cursor, renamed(6, "", "z"));
    let stand = || {
        let changes = agents.changes().into_iter().rev();
        let stand = changes.filter(Made::stands).map(|made| made.id);
        stand.collect::<Vec<_>>()
    };
    let now =
        |now: &'static str| move |changed: &Changed| changed.button == 6 || name_of(changed) == now;
    agents.settle_buttons(&[], now("c"));
    assert_eq!(stand(), [a, b, c, other]);
    agents.undone(c);
    agents.settle_buttons(&[], now("b"));
    assert_eq!(
        stand(),
        [a, b, other],
        "our own Undo is nobody else's choice"
    );
    // Somebody else has named it, so no older name comes back either.
    agents.settle_buttons(&[], now("mine"));
    assert_eq!(stand(), [other]);
    agents.settle_buttons(&[6], now("mine"));
    assert_eq!(stand(), [0; 0], "touched, though it is the same again");
}

#[test]
fn a_button_that_is_there_again_has_its_new_number_in_older_changes_too() {
    let agents = Agents::default();
    let first = agents.note(Agent::Claude, renamed(5, "", "a"));
    let another = agents.note(Agent::Claude, renamed(6, "", "b"));
    let removed = agents.note(Agent::Claude, renamed(5, "a", ""));
    agents.undone_buttons(removed, &[(5, 9)]);
    let changes = agents.changes();
    let number = |id| {
        let made = changes.iter().find(|made| made.id == id).unwrap();
        let What::Buttons(what) = &made.what else {
            unreachable!()
        };
        let changed = &what.buttons[0];
        let after = changed.after.as_ref().unwrap().button.id;
        (made.undone, changed.button, after)
    };
    assert_eq!(number(first), (false, 9, 9));
    assert_eq!(number(another), (false, 6, 6));
    assert_eq!(number(removed), (true, 5, 5));
}

#[test]
fn the_list_keeps_the_newest_changes() {
    let agents = Agents::default();
    for _ in 0..KEPT + 5 {
        agents.note(Agent::Claude, screen(SCREEN_SIDE, SIDE_LEFT, SIDE_RIGHT));
    }
    let changes = agents.changes();
    assert_eq!(changes.len(), KEPT);
    assert_eq!(changes[0].id, KEPT as u64 + 5);
}

/// Through the real pipe or socket file.
#[test]
fn a_request_crosses_the_channel_while_it_is_on() {
    let dir = folder("agents-door");
    let place = format!("test-{}", std::process::id());
    let address = channel::address(&dir, &place);
    let agents = Arc::new(Agents::default());
    agents.open(&dir, place);
    agents.connected(Agent::ClaudeCode, "one");
    let (wake, woken) = mpsc::channel();
    let wake = Mutex::new(wake);
    agents.attach(move || {
        let _ = wake.lock().send(());
    });
    let ask = |key: &str, tool| channel::ask(&address, &asks(key, tool), &Asked::now());
    let off = ask("one", Some("get_status")).unwrap_err();
    assert!(off.contains("isn't open"), "{off}");

    assert!(agents.set_on(true));
    let window = {
        let agents = Arc::clone(&agents);
        std::thread::spawn(move || {
            let mut answered = 0;
            while answered < 2 {
                woken.recv().unwrap();
                for call in agents.calls() {
                    answered += 1;
                    assert_eq!(call.agent, Agent::ClaudeCode);
                    let _ = call.reply.send(Ok(json!({"long": "x".repeat(100_000)})));
                }
            }
        })
    };
    assert_eq!(ask("one", None), Ok(Value::Null));
    for _ in 0..2 {
        let answer = ask("one", Some("get_status")).unwrap();
        assert_eq!(answer["long"].as_str().unwrap().len(), 100_000);
    }
    window.join().unwrap();
    let wrong = ask("two", Some("get_status")).unwrap_err();
    assert!(wrong.contains("isn't connected"), "{wrong}");

    agents.set_on(false);
    assert!(ask("one", Some("get_status")).is_err());
    assert!(agents.set_on(true), "it opens again");
    assert_eq!(ask("one", None), Ok(Value::Null));
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Agents that are on, with Claude as "one", and the address of their channel.
fn listening(name: &str) -> (std::path::PathBuf, Arc<Agents>, std::path::PathBuf) {
    let dir = folder(name);
    let place = format!("{name}-{}", std::process::id());
    let address = channel::address(&dir, &place);
    let agents = Arc::new(Agents::default());
    agents.open(&dir, place);
    agents.connected(Agent::Claude, "one");
    agents.attach(|| {});
    assert!(agents.set_on(true));
    (dir, agents, address)
}

/// Opens the channel as a program that says nothing.
fn says_nothing(address: &std::path::Path) -> impl Sized {
    #[cfg(unix)]
    return std::os::unix::net::UnixStream::connect(address).unwrap();
    #[cfg(windows)]
    loop {
        let mut open = std::fs::OpenOptions::new();
        match open.read(true).write(true).open(address) {
            // Every pipe that waits is taken for a moment.
            Err(error) if error.raw_os_error() == Some(231) => std::thread::yield_now(),
            opened => return opened.unwrap(),
        }
    }
}

#[test]
fn silent_connections_hold_up_neither_an_agent_nor_the_switch() {
    let (dir, agents, address) = listening("silent");
    let silent: Vec<_> = (0..40).map(|_| says_nothing(&address)).collect();
    let start = Instant::now();
    let hello = channel::ask(&address, &asks("one", None), &Asked::now());
    assert_eq!(hello, Ok(Value::Null));
    agents.set_on(false);
    // They would be let go after five seconds.
    assert!(start.elapsed() < Duration::from_secs(4), "{start:?}");
    drop(silent);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The window begins nothing for an agent that doesn't wait any more.
#[test]
fn the_window_sees_when_an_agent_has_gone() {
    let (dir, agents, address) = listening("gone");
    let asked = Arc::new(Asked::now());
    let waits = {
        let (address, asked) = (address.clone(), Arc::clone(&asked));
        std::thread::spawn(move || {
            channel::ask(&address, &asks("one", Some("change_screen")), &asked)
        })
    };
    let call = loop {
        if let Some(call) = agents.calls().pop_front() {
            break call;
        }
        std::thread::yield_now();
    };
    assert!(!call.reply.is_closed());
    asked.cancel();
    assert!(waits.join().unwrap().is_err());
    let start = Instant::now();
    while !call.reply.is_closed() {
        assert!(start.elapsed() < Duration::from_secs(20), "nobody told it");
        std::thread::yield_now();
    }
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn who_waits_when_the_app_closes_for_an_update_hears_what_to_do() {
    let (dir, agents, _) = listening("update");
    assert!(agents.request(&asks("one", None)).is_ok());
    assert!(agents.connection(Agent::Claude).unwrap().seen);
    let mut waits = agents
        .request(&asks("one", Some("get_status")))
        .unwrap()
        .unwrap();
    agents.closes_for_update();
    let why = waits.try_recv().unwrap().unwrap_err();
    assert!(why.contains("close you completely and open you again"));
    let later = agents.request(&asks("one", Some("get_status")));
    assert_eq!(later.map(|_| ()).unwrap_err(), why);

    // Also when the update isn't installed and this version starts again, the
    // agent has to be opened again.
    let again = Agents::default();
    again.open(&dir, "update".into());
    assert!(!again.connection(Agent::Claude).unwrap().seen);
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An update ends the helper an agent had, and it may need a restart to get
/// another.
#[test]
fn a_connected_agent_has_to_call_again_after_an_update() {
    let (dir, agents, _) = listening("version");
    assert!(agents.request(&asks("one", None)).is_ok());
    agents.set_on(false);
    let seen = || {
        let later = Agents::default();
        later.open(&dir, "version".into());
        later.connection(Agent::Claude).unwrap().seen
    };
    assert!(seen(), "the same version");
    let path = dir.join(RECORD);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["version"] = "0.0.1".into();
    std::fs::write(&path, record.to_string()).unwrap();
    assert!(!seen());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_channel_that_cannot_open_at_the_start_leaves_the_switch_off_and_says_so() {
    let (dir, agents, address) = listening("kept");
    let place = agents.place();
    let second = Arc::new(Agents::default());
    second.open(&dir, place);
    second.attach(|| {});
    assert!(!second.on() && second.kept_off());
    // Another copy of the app that comes and goes takes nothing away.
    let hello = channel::ask(&address, &asks("one", None), &Asked::now());
    assert_eq!(hello, Ok(Value::Null));
    agents.set_on(false);
    second.set_on(false);
    assert!(!second.kept_off(), "the person has seen it");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_choice_that_cannot_be_saved_counts_and_is_named() {
    let (dir, agents, _) = listening("unsaved");
    assert!(!agents.unsaved());
    // Nothing can be put in the place of a folder.
    let path = dir.join(RECORD);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    agents.set_on(false);
    assert!(!agents.on() && agents.unsaved());
    std::fs::remove_dir(&path).unwrap();
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "no second file"
    );
    agents.set_may_change(Agent::Claude, false);
    assert!(!agents.unsaved());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// As a virus scanner does it: it opens each new file at once, and lets nobody
/// move or remove it.
#[cfg(windows)]
#[test]
fn another_program_that_opens_the_files_keeps_none_from_being_saved() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    const READ_AND_WRITE: u32 = 3;
    let open = |path: &std::path::Path| {
        let mut open = std::fs::OpenOptions::new();
        open.read(true).share_mode(READ_AND_WRITE).open(path)
    };
    let dir = folder("held");
    let path = dir.join("settings.json");
    // Whatever is beside it: a new file, under a name of its own.
    let beside = || {
        let files = std::fs::read_dir(&dir).unwrap().flatten();
        files.map(|file| file.path()).find(|file| *file != path)
    };
    std::fs::write(&path, "old").unwrap();
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !over.load(Ordering::SeqCst) {
                drop(beside().map(|new| open(&new)));
            }
        });
        for at in 0..200 {
            file::replace(&path, format!("{at}").as_bytes()).unwrap();
            assert_eq!(beside(), None);
        }
        over.store(true, Ordering::SeqCst);
    });

    // The old file is held until the first try has failed.
    let held = open(&path).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while beside().is_none() {
                std::thread::yield_now();
            }
            drop(held);
        });
        file::replace(&path, b"last").unwrap();
    });
    assert_eq!(std::fs::read(&path).unwrap(), b"last");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn only_this_user_may_open_the_socket_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("agents-mode");
    let agents = Arc::new(Agents::default());
    agents.open(&dir, "mode".into());
    agents.attach(|| {});
    // An app that crashed left its own.
    let address = channel::address(&dir, "mode");
    drop(std::os::unix::net::UnixListener::bind(&address).unwrap());
    assert!(agents.set_on(true));
    let mode = std::fs::metadata(&address).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    agents.set_on(false);
    assert!(!address.exists());

    // Another copy's file isn't its own.
    assert!(agents.set_on(true));
    std::fs::remove_file(&address).unwrap();
    let another = std::os::unix::net::UnixListener::bind(&address).unwrap();
    agents.set_on(false);
    assert!(address.exists());
    drop(another);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A made-up home with Cursor in it, where an app at `program` with the
/// channel `place` connected it.
fn cursor_connected(
    dir: &std::path::Path,
    (program, place): (&std::path::Path, &str),
) -> (connect::Folders, Agents) {
    let home = dir.join("home");
    let folders = connect::Folders {
        home: home.clone(),
        settings: home.join("Roaming"),
        ..Default::default()
    };
    let file = home.join(".cursor/mcp.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(
        &file,
        r#"{"mcpServers": {"docs": {"url": "https://example.com"}}}"#,
    )
    .unwrap();
    let agents = Agents::default();
    agents.open(dir, place.into());
    let helper = connect::Helper {
        program: program.into(),
        place: place.into(),
        key: "0f".repeat(32),
    };
    agents.connected(Agent::Cursor, &helper.key);
    connect::add(Agent::Cursor, &folders, &helper).unwrap();
    let written = connect::Written::of(Agent::Cursor, &folders, &helper.place);
    agents.wrote(Agent::Cursor, &helper.key, written);
    (folders, agents)
}

fn servers(folders: &connect::Folders) -> Value {
    let text = std::fs::read_to_string(folders.home.join(".cursor/mcp.json")).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["mcpServers"].clone()
}

/// The app was moved, and gave the agent its new place at the start. The
/// record notes that, on the disk too, so that the uninstaller still knows
/// the entry as this app's and takes it out.
#[test]
fn moving_the_app_keeps_the_record_of_its_entry() {
    let dir = folder("agents-mended-record");
    let (folders, agents) = cursor_connected(&dir, (&dir.join("gone"), "ab12"));
    let new = dir.join("new");
    agents.mend(&folders, &new);
    let written = agents.connection(Agent::Cursor).unwrap().written.unwrap();
    assert_eq!(written.entries[0]["command"], *new.to_string_lossy());
    assert_eq!(
        servers(&folders)[connect::NAME]["command"],
        *new.to_string_lossy()
    );

    // As the uninstaller reads it.
    let again = Agents::default();
    again.open(&dir, String::new());
    let connection = again.connection(Agent::Cursor).unwrap();
    assert_eq!(connection.written.as_ref(), Some(&written));
    let ours = |key: &str| connection.has(key);
    let written = connection.written.as_ref();
    connect::remove_ours(Agent::Cursor, &folders, written, (&new, "ab12"), ours).unwrap();
    let servers = servers(&folders);
    assert!(servers.get(connect::NAME).is_none(), "{servers}");
    assert!(servers["docs"].is_object(), "{servers}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A Dev build before this one connected Cursor under the installed app's
/// name. At the start a Dev build gives that entry its own name; the installed
/// app leaves a Dev build's entry as it is.
#[test]
fn a_dev_build_takes_over_its_older_entry_at_the_start() {
    let other = match crate::build_identity::DEVELOPER {
        true => "eternalmonitor",
        false => "eternalmonitor-dev",
    };
    let dir = folder("agents-take-over");
    let program = dir.join("EternalMonitor-host");
    let (folders, agents) = cursor_connected(&dir, (&program, "ab12"));
    let file = folders.home.join(".cursor/mcp.json");
    let named = std::fs::read_to_string(&file).unwrap();
    let older = named.replace(&format!("\"{}\"", connect::NAME), &format!("\"{other}\""));
    std::fs::write(&file, &older).unwrap();
    let record = std::fs::read_to_string(dir.join(RECORD)).unwrap();
    agents.mend(&folders, &program);
    let now = std::fs::read_to_string(&file).unwrap();
    match crate::build_identity::DEVELOPER {
        true => assert_eq!(now, named),
        false => assert_eq!(now, older),
    }
    assert_eq!(std::fs::read_to_string(dir.join(RECORD)).unwrap(), record);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The app at `program` starts with the record in `dir`, as at the start.
fn started(dir: &std::path::Path, folders: &connect::Folders, program: &std::path::Path) -> Agents {
    let agents = Agents::default();
    agents.open(dir, channel::place_for(program, dir).unwrap());
    agents.mend(folders, program);
    agents
}

/// Takes the entry out as the uninstaller does, with the record on the disk.
fn uninstalled(
    dir: &std::path::Path,
    folders: &connect::Folders,
    program: &std::path::Path,
) -> bool {
    let agents = Agents::default();
    agents.open(dir, String::new());
    let connection = agents.connection(Agent::Cursor).unwrap();
    let place = channel::place_for(program, dir).unwrap();
    let ours = |key: &str| connection.has(key);
    let written = connection.written.as_ref();
    connect::remove_ours(Agent::Cursor, folders, written, (program, &place), ours).is_ok()
}

/// A second profile can contain a copy of the config. It is only a
/// relocation once the recorded file is gone and the entry still matches.
#[test]
fn a_moved_codex_profile_and_program_can_still_be_uninstalled() {
    let dir = folder("agents-moved-codex");
    let old = dir.join("old-host");
    let new = dir.join("new-host");
    let a = dir.join("profile-a");
    let b = dir.join("profile-b");
    let mut folders = connect::Folders {
        home: dir.clone(),
        codex: Some(a.clone()),
        ..Default::default()
    };
    let agent = Agent::Codex;
    let place = channel::place_for(&old, &dir).unwrap();
    let helper = connect::Helper {
        program: old.clone(),
        place: place.clone(),
        key: "17".repeat(32),
    };
    let original = "# personal settings\n[tools]\nkeep = true\n";
    std::fs::create_dir_all(&a).unwrap();
    std::fs::write(a.join("config.toml"), original).unwrap();
    let agents = Agents::default();
    agents.open(&dir, place);
    agents.connected(agent, &helper.key);
    connect::add(agent, &folders, &helper).unwrap();
    agents.wrote(
        agent,
        &helper.key,
        connect::Written::of(agent, &folders, &helper.place),
    );
    drop(agents);
    let saved = std::fs::read(dir.join(RECORD)).unwrap();
    let file = b.join("config.toml");
    std::fs::create_dir_all(&b).unwrap();
    let before = std::fs::read_to_string(a.join("config.toml")).unwrap();
    std::fs::write(&file, &before).unwrap();
    folders.codex = Some(b);
    let recorded = |agents: Agents| agents.connection(agent).unwrap().written.unwrap().files;
    assert_eq!(
        recorded(started(&dir, &folders, &new)),
        [a.join("config.toml")]
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        before,
        "a copy stays untouched"
    );
    std::fs::remove_dir_all(&a).unwrap();
    for edited in [
        before.replace(&helper.key, &"28".repeat(32)),
        format!("{before}\nenabled = false\n"),
    ] {
        std::fs::write(&file, &edited).unwrap();
        assert_eq!(
            recorded(started(&dir, &folders, &new)),
            [a.join("config.toml")]
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
    }
    std::fs::write(&file, &before).unwrap();
    std::fs::write(&old, "").unwrap();
    assert_eq!(
        recorded(started(&dir, &folders, &new)),
        [a.join("config.toml")]
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    std::fs::remove_file(&old).unwrap();
    let check = || {
        let files = recorded(started(&dir, &folders, &new));
        assert_eq!(files, std::slice::from_ref(&file));
        let config = std::fs::read_to_string(&file).unwrap();
        let document = toml_edit::Document::parse(&config).unwrap();
        let entry = &document["mcp_servers"][connect::NAME];
        assert_eq!(entry["command"].as_str(), new.to_str());
        let place = channel::place_for(&new, &dir).unwrap();
        assert_eq!(entry["args"][1].as_str(), Some(place.as_str()));
    };
    check();
    // The edit landed, but saving the new record was interrupted.
    std::fs::write(dir.join(RECORD), saved).unwrap();
    check();

    // Uninstall with yet another CODEX_HOME.
    folders.codex = Some(dir.join("uninstaller"));
    let again = Agents::default();
    again.open(&dir, String::new());
    let connection = again.connection(agent).unwrap();
    let place = channel::place_for(&new, &dir).unwrap();
    connect::remove_ours(
        agent,
        &folders,
        connection.written.as_ref(),
        (&new, &place),
        |key| connection.has(key),
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The app was moved and gave the agent its new place, but the record of
/// that couldn't be saved. At the next start the record notes it, so that the
/// uninstaller still takes the entry out.
#[test]
fn a_move_that_the_record_missed_is_noted_at_the_next_start() {
    let dir = folder("agents-unsaved-move");
    let gone = dir.join("gone/EternalMonitor-host");
    let place = channel::place_for(&gone, &dir).unwrap();
    let (folders, _) = cursor_connected(&dir, (&gone, &place));
    let path = dir.join(RECORD);
    let saved = std::fs::read_to_string(&path).unwrap();
    let new = dir.join("new/EternalMonitor-host");
    let moved = Agents::default();
    moved.open(&dir, channel::place_for(&new, &dir).unwrap());
    // Nothing can be put in the place of a folder.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    moved.mend(&folders, &new);
    assert!(moved.unsaved());
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, &saved).unwrap();
    let mended = servers(&folders);
    let command = &mended[connect::NAME]["command"];
    assert_eq!(
        *command,
        *new.to_string_lossy(),
        "the entry has the new place"
    );
    assert!(
        !uninstalled(&dir, &folders, &new),
        "the record didn't know it"
    );

    let again = started(&dir, &folders, &new);
    assert!(!again.unsaved());
    let written = again.connection(Agent::Cursor).unwrap().written.unwrap();
    assert_eq!(written.entries[0]["command"], *new.to_string_lossy());
    assert_ne!(std::fs::read_to_string(&path).unwrap(), saved);
    assert!(uninstalled(&dir, &folders, &new));
    let servers = servers(&folders);
    assert!(servers.get(connect::NAME).is_none(), "{servers}");
    assert!(servers["docs"].is_object(), "{servers}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// An older Dev build connected Cursor under the installed app's name, and
/// its program is gone: the app was moved. At the start a Dev build gives the
/// entry its own name and place, and the record follows. The installed app
/// leaves a Dev build's entry as it is.
#[test]
fn a_dev_build_takes_over_its_older_entry_of_a_program_that_is_gone() {
    let dev = crate::build_identity::DEVELOPER;
    let other = if dev {
        "eternalmonitor"
    } else {
        "eternalmonitor-dev"
    };
    let dir = folder("agents-take-over-moved");
    let gone = dir.join("gone/EternalMonitor-host");
    let place = channel::place_for(&gone, &dir).unwrap();
    let (folders, _) = cursor_connected(&dir, (&gone, &place));
    let file = folders.home.join(".cursor/mcp.json");
    let named = std::fs::read_to_string(&file).unwrap();
    let older = named.replace(&format!("\"{}\"", connect::NAME), &format!("\"{other}\""));
    std::fs::write(&file, &older).unwrap();
    let record = std::fs::read_to_string(dir.join(RECORD)).unwrap();
    let new = dir.join("new/EternalMonitor-host");
    let started = started(&dir, &folders, &new);
    let written = started.connection(Agent::Cursor).unwrap().written.unwrap();
    if !dev {
        assert_eq!(std::fs::read_to_string(&file).unwrap(), older);
        assert_eq!(std::fs::read_to_string(dir.join(RECORD)).unwrap(), record);
        std::fs::remove_dir_all(&dir).unwrap();
        return;
    }
    let servers = servers(&folders);
    assert!(servers.get(other).is_none(), "{servers}");
    let entry = &servers[connect::NAME];
    assert_eq!(entry["command"], *new.to_string_lossy(), "{servers}");
    let new_place = channel::place_for(&new, &dir).unwrap();
    assert_eq!(entry["args"][1], new_place, "{servers}");
    assert_eq!(written.entries[0]["command"], *new.to_string_lossy());
    assert!(uninstalled(&dir, &folders, &new));
    let servers = self::servers(&folders);
    assert!(servers.get(connect::NAME).is_none(), "{servers}");
    assert!(servers["docs"].is_object(), "{servers}");
    std::fs::remove_dir_all(&dir).unwrap();
}
