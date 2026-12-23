use std::io::{BufReader, Write};
use std::sync::mpsc;
use std::sync::Arc;

use eternal_wire::v2::control::{
    ScreenState, Wish, MODE_MIRROR, MODE_SECOND_SCREEN, SCREEN_FIT, SCREEN_MODE, SCREEN_SIDE,
    SCREEN_TEXT, SIDE_BETWEEN, SIDE_LEFT, SIDE_RIGHT, TEXT_BIGGER,
};
use parking_lot::Mutex;
use serde_json::{json, Value};

use super::channel::Request;
use super::tools::{self, Ask};
use super::*;

/// What the helper says to `lines`, when the app answers with `ask`.
fn says(
    lines: &[Value],
    ask: impl Fn(Option<&str>, Value) -> Answer + Send + Sync + 'static,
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

fn not_asked(tool: Option<&str>, _: Value) -> Answer {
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
    assert_eq!(said[0]["result"]["serverInfo"]["name"], "eternalmonitor");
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
    let ask = |tool: Option<&str>, arguments: Value| match tool {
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
    let ask = move |tool: Option<&str>, _| {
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

#[test]
fn every_tool_can_be_asked_for_and_says_whether_it_changes_something() {
    for tool in tools::list().as_array().unwrap() {
        let name = tool["name"].as_str().unwrap();
        assert!(tools::exists(name));
        let arguments = match name {
            "change_screen" => json!({"mode": "mirror"}),
            _ => Value::Null,
        };
        let ask = tools::parse(name, &arguments).unwrap();
        assert_eq!(
            tool["annotations"]["readOnlyHint"],
            !ask.changes(),
            "{name}"
        );
        assert_eq!(tool["inputSchema"]["type"], "object");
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
        tools::screen(&state),
        json!({
            "now": {"mode": "second_screen", "side": "between"},
            "can_change_to": {
                "mode": ["second_screen", "mirror"],
                "side": ["left", "right", "above", "below"],
            },
            "changing": ["side"],
        })
    );
}

#[test]
fn a_name_reaches_an_agent_short_and_on_one_line() {
    let name = "My\niPad\u{202e} \u{1b}[31m\u{200b}ok";
    assert_eq!(tools::plain_name(name), "MyiPad [31mok");
    assert_eq!(tools::plain_name(&"x".repeat(500)).len(), 60);
    assert_eq!(tools::plain_name("جهاز Ali 平板"), "جهاز Ali 平板");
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
    assert!(agents
        .request(&asks("one", Some("change_screen")))
        .unwrap()
        .is_some());

    agents.set_may_change(Agent::Claude, false);
    for changes in ["change_screen", "undo_change"] {
        assert!(agents.request(&asks("one", Some(changes))).is_err());
    }
    assert!(agents.request(&asks("one", Some("get_status"))).is_ok());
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
    assert_eq!(recent.add(5, start), Ok(()), "all settings at once");
    assert_eq!(recent.add(1, after(20)), Ok(()));
    assert_eq!(recent.add(1, after(30)), Err(Duration::from_secs(30)));
    assert_eq!(
        recent.add(0, after(30)),
        Ok(()),
        "looking is always possible"
    );
    assert_eq!(recent.add(5, after(60)), Ok(()), "the first five are over");
    assert_eq!(recent.add(2, after(61)), Err(Duration::from_secs(59)));
    assert_eq!(recent.add(1, after(80)), Ok(()));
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

#[test]
fn undo_goes_backwards_through_the_changes_of_a_kind() {
    let agents = Agents::default();
    let side = |before, after| agents.note(Agent::Claude, 7, SCREEN_SIDE, before, after);
    let first = side(SIDE_BETWEEN, SIDE_LEFT);
    let second = side(SIDE_LEFT, SIDE_RIGHT);
    let mode = agents.note(
        Agent::Claude,
        7,
        SCREEN_MODE,
        MODE_MIRROR,
        MODE_SECOND_SCREEN,
    );
    let third = side(SIDE_RIGHT, SIDE_LEFT);
    let fit = agents.note(Agent::Claude, 7, SCREEN_FIT, 0, 2);
    let can = |id| can_undo(&agents.changes(), id);
    assert!(can(third) && can(mode));
    assert!(!can(second), "a newer one stands");
    assert!(!can(fit), "nobody had chosen before");
    agents.undone(third);
    assert!(can(second) && !can(third));
    agents.undone(second);
    assert!(!can(first), "it can't be put between the screens again");
    assert!(!can(99));
}

#[test]
fn the_list_keeps_the_newest_changes() {
    let agents = Agents::default();
    for _ in 0..KEPT + 5 {
        agents.note(Agent::Claude, 7, SCREEN_SIDE, SIDE_LEFT, SIDE_RIGHT);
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
    let ask = |key: &str, tool| channel::ask(&address, &asks(key, tool));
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
    std::fs::remove_dir_all(&dir).unwrap();
}
