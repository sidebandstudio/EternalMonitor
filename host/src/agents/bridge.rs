//! The helper an agent starts: the Model Context Protocol on the standard
//! streams, one JSON message a line.
//!
//! It serves both kinds of agent: those of the 2026-07-28 revision, which
//! send their version with every request, and older ones, which begin with
//! `initialize`. It lists the tools by itself, so that an agent that starts
//! before the app finds them, and passes each call on ([`super::channel`]).

use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use parking_lot::Mutex;
use serde_json::{json, Value};

use super::{channel, tools, Answer};

/// Before the name of the app's channel. The updater ends the processes started
/// with it.
pub const ARG: &str = eternal_updater::AGENT_HELPER;
/// Where the agent's settings keep its key: not among the arguments, which
/// other programs can list.
pub const KEY: &str = "ETERNAL_AGENT_KEY";

const MODERN: &str = "2026-07-28";
/// Revisions with `initialize`, the newest first.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER: &str = "io.modelcontextprotocol/serverInfo";
/// How long an agent may keep the list of tools, which only an update
/// changes.
const KEEP_MS: u64 = 60 * 60 * 1000;
/// Longer than any request an agent has for this server.
const LONGEST: u64 = 64 * 1024;

/// One request of an agent.
pub struct Asked {
    /// Since then it waits.
    pub at: Instant,
    cancelled: AtomicBool,
}

impl Asked {
    pub fn now() -> Self {
        Self {
            at: Instant::now(),
            cancelled: AtomicBool::new(false),
        }
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    /// The agent doesn't wait for it any more.
    pub fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Runs the helper instead of the app, if that is what was asked for.
pub fn run_if_requested() {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(ARG) {
        return;
    }
    let place = args.next().unwrap_or_default();
    let key = std::env::var(KEY).unwrap_or_default();
    let address = crate::settings::app_data_dir().map(|dir| channel::address(&dir, &place));
    let ask = move |tool: Option<&str>, arguments: Value, asked: &Asked| {
        let address = address
            .as_ref()
            .ok_or("EternalMonitor has no folder for this user.")?;
        let request = channel::Request {
            key: key.clone(),
            tool: tool.map(str::to_owned),
            arguments,
        };
        channel::ask(address, &request, asked)
    };
    serve(std::io::stdin().lock(), std::io::stdout(), ask);
    // The agent has gone: no answer has anywhere to go.
    std::process::exit(0);
}

/// Answers `input` until it ends. Tool calls run beside it, so that a slow
/// one holds nothing up; those still running are returned.
pub fn serve(
    mut input: impl BufRead,
    output: impl Write + Send + 'static,
    ask: impl Fn(Option<&str>, Value, &Asked) -> Answer + Send + Sync + 'static,
) -> Vec<JoinHandle<()>> {
    let output = Arc::new(Mutex::new(output));
    let ask = Arc::new(ask);
    let mut running = Vec::new();
    // The tool calls among them, by the agent's number for each.
    let mut calls: Vec<(Value, Arc<Asked>)> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        match std::io::Read::take(&mut input, LONGEST).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return running,
            Ok(_) => {}
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        match respond(&line) {
            Next::Nothing => {}
            Next::Cancel(id) => {
                for (_, asked) in calls.iter().filter(|(call, _)| *call == id) {
                    asked.cancel();
                }
            }
            Next::Say(answer) => say(&output, &answer),
            // Whether the app hears of it changes nothing for the agent.
            Next::Meet(answer) => {
                say(&output, &answer);
                let ask = Arc::clone(&ask);
                running.push(std::thread::spawn(move || {
                    let _ = ask(None, Value::Null, &Asked::now());
                }));
            }
            Next::Call(call) => {
                let (output, ask) = (Arc::clone(&output), Arc::clone(&ask));
                let asked = Arc::new(Asked::now());
                calls.retain(|(_, asked)| Arc::strong_count(asked) > 1);
                calls.push((call.id.clone(), Arc::clone(&asked)));
                running.push(std::thread::spawn(move || {
                    let answer = ask(Some(&call.tool), call.arguments.clone(), &asked);
                    if !asked.cancelled() {
                        say(&output, &call.answer(answer));
                    }
                }));
            }
        }
        running.retain(|thread| !thread.is_finished());
    }
}

fn say(output: &Mutex<impl Write>, message: &Value) {
    let mut output = output.lock();
    // An agent that no longer listens ends its input too.
    let _ = writeln!(output, "{message}").and_then(|()| output.flush());
}

enum Next {
    Nothing,
    /// The agent no longer waits for the request of this number.
    Cancel(Value),
    Say(Value),
    /// The agent introduced itself.
    Meet(Value),
    Call(Call),
}

struct Call {
    id: Value,
    modern: bool,
    tool: String,
    arguments: Value,
}

impl Call {
    fn answer(&self, answer: Answer) -> Value {
        let result = match answer {
            Ok(value) => json!({
                "content": [{"type": "text", "text": value.to_string()}],
                "structuredContent": value,
                "isError": false,
            }),
            Err(text) => json!({
                "content": [{"type": "text", "text": text}],
                "isError": true,
            }),
        };
        done(&self.id, self.modern, result)
    }
}

fn respond(line: &[u8]) -> Next {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Next::Say(failed(&Value::Null, -32700, "This is not JSON."));
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return Next::Say(failed(&Value::Null, -32600, "This is not a request."));
    };
    let none = Value::Null;
    let params = message.get("params").unwrap_or(&none);
    // Without a number it is a notification, which has no answer.
    let Some(id) = message.get("id") else {
        return match params.get("requestId") {
            Some(id) if method == "notifications/cancelled" => Next::Cancel(id.clone()),
            _ => Next::Nothing,
        };
    };
    if method == "initialize" {
        let asked = params.get("protocolVersion").and_then(Value::as_str);
        let version = LEGACY
            .into_iter()
            .find(|known| asked == Some(known))
            .unwrap_or(LEGACY[0]);
        return Next::Meet(done(
            id,
            false,
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": server(),
                "instructions": tools::INSTRUCTIONS,
            }),
        ));
    }
    let meta = params.get("_meta").unwrap_or(&none);
    let version = meta.get(VERSION);
    let modern = version.is_some();
    if let Some(version) = version {
        if version != MODERN {
            let mut answer = failed(id, -32022, "Unsupported protocol version");
            answer["error"]["data"] = json!({"supported": [MODERN], "requested": version});
            return Next::Say(answer);
        }
        if !meta.get(CAPABILITIES).is_some_and(Value::is_object) {
            return Next::Say(failed(id, -32602, "The client's capabilities are missing."));
        }
    }
    match method {
        "server/discover" if modern => Next::Meet(done(
            id,
            true,
            json!({
                "supportedVersions": [MODERN],
                "capabilities": {"tools": {}},
                "_meta": {SERVER: server()},
                "instructions": tools::INSTRUCTIONS,
                "ttlMs": KEEP_MS,
                "cacheScope": "public",
            }),
        )),
        "ping" if !modern => Next::Say(done(id, false, json!({}))),
        "tools/list" => {
            let mut list = json!({"tools": tools::list()});
            if modern {
                list["ttlMs"] = KEEP_MS.into();
                list["cacheScope"] = "public".into();
            }
            Next::Say(done(id, modern, list))
        }
        "tools/call" => match params.get("name").and_then(Value::as_str) {
            Some(tool) if tools::exists(tool) => Next::Call(Call {
                id: id.clone(),
                modern,
                tool: tool.to_owned(),
                arguments: params.get("arguments").cloned().unwrap_or_default(),
            }),
            _ => Next::Say(failed(id, -32602, "There is no such tool.")),
        },
        _ => Next::Say(failed(id, -32601, "This server doesn't know that method.")),
    }
}

fn server() -> Value {
    json!({
        "name": super::connect::NAME,
        "title": crate::build_identity::NAME,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

fn done(id: &Value, modern: bool, mut result: Value) -> Value {
    if modern {
        result["resultType"] = "complete".into();
    }
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn failed(id: &Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}
