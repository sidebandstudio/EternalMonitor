//! The helper as an AI agent starts it: a process of its own, with the key
//! in its environment, that reaches the app through the real pipe or socket
//! file. This test is the app and, started again, the helper, as the real
//! program is both.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;

use eternal_host::agents::{bridge, channel, new_key, Agent, Agents};
use serde_json::{json, Value};

struct Helper {
    process: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Helper {
    fn start(place: &str, key: &str) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([bridge::ARG, place])
            .env(bridge::KEY, key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: process.stdin.take(),
            output: BufReader::new(process.stdout.take().unwrap()),
            process,
        }
    }

    fn say(&mut self, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.input.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn status(&mut self) -> Value {
        let said = self.say("tools/call", json!({"name": "get_status"}));
        said["result"].clone()
    }

    /// The agent goes, and the helper with it.
    fn leave(mut self) {
        drop(self.input.take());
        assert!(self.process.wait().unwrap().success());
        let mut rest = String::new();
        self.output.read_line(&mut rest).unwrap();
        assert_eq!(rest, "", "only answers are written");
    }
}

fn main() {
    bridge::run_if_requested();

    let dir = std::env::temp_dir().join(format!("eh{}", std::process::id()));
    std::env::set_var("APPDATA", &dir);
    let folder = eternal_host::settings::app_data_dir().unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let place = channel::place().unwrap();
    let key = new_key().unwrap();

    // The agent can start before the app.
    let mut helper = Helper::start(&place, &key);
    let params = json!({"protocolVersion": "2025-06-18", "capabilities": {}});
    let said = helper.say("initialize", params);
    assert_eq!(said["result"]["serverInfo"]["name"], "eternalmonitor");
    let closed = helper.status();
    assert_eq!(closed["isError"], true, "{closed}");

    let agents = Arc::new(Agents::default());
    agents.open(&folder, place.clone());
    agents.connected(Agent::ClaudeCode, &key);
    let (wake, woken) = mpsc::channel();
    agents.attach({
        let wake = std::sync::Mutex::new(wake);
        move || wake.lock().unwrap().send(()).unwrap()
    });
    assert!(agents.set_on(true));
    let window = Arc::clone(&agents);
    std::thread::spawn(move || {
        for () in woken {
            for call in window.calls() {
                let _ = call.reply.send(Ok(json!({"stream": "showing"})));
            }
        }
    });
    let open = helper.status();
    assert_eq!(open["isError"], false, "{open}");
    assert_eq!(open["structuredContent"]["stream"], "showing");
    assert!(agents.connection(Agent::ClaudeCode).unwrap().seen);

    let mut stranger = Helper::start(&place, "another key");
    let refused = stranger.status();
    assert_eq!(refused["isError"], true, "{refused}");
    stranger.leave();

    agents.disconnected(Agent::ClaudeCode);
    let gone = helper.status();
    assert_eq!(gone["isError"], true, "{gone}");
    helper.leave();
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
    println!("the helper passes requests on, for a connected agent only");
}
