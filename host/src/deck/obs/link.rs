//! The connection to OBS: finds it, gives it the password, and keeps what it
//! says about its scenes, its recording, its stream and its sound.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::prelude::{Engine, BASE64_STANDARD};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tracing::{debug, info, warn};

use super::socket::{Message, Sender, Socket};

/// Beside settings.json.
const FILE: &str = "obs.json";
/// The port OBS uses unless someone changed it there.
const PORT: u16 = 4455;
/// OBS closes the connection with this number when the password is wrong.
const WRONG_PASSWORD: u16 = 4009;
/// Between two tries to reach it.
const AGAIN: Duration = Duration::from_secs(1);
/// How long someone who looked at the buttons counts as looking.
const LOOKS: Duration = Duration::from_secs(3);
/// How long a press waits for OBS.
const ANSWERS: Duration = Duration::from_millis(1500);
/// OBS tells of itself, its settings, scenes, sound inputs and outputs.
const EVENTS: u32 = 1 | 2 | 4 | 8 | 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Stage {
    /// Nobody set it up here.
    #[default]
    Unused,
    /// Nobody answers: OBS is closed, or its server is off.
    Silent,
    /// OBS wants the password.
    Asks {
        /// The one it got wasn't right.
        wrong: bool,
    },
    Connected,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) enum Output {
    #[default]
    Off,
    Since(Instant),
    Paused,
    /// The service is gone, and OBS tries to reach it again. Nobody sees
    /// anything meanwhile.
    Lost,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Scene {
    /// Stays when it gets another name. Older versions of OBS have none.
    pub id: Option<String>,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Seen {
    pub stage: Stage,
    /// A password is being tried.
    pub trying: bool,
    /// The program runs, if it could be found out.
    pub runs: Option<bool>,
    /// In the order OBS shows them.
    pub scenes: Vec<Scene>,
    /// The name of the scene that is on air.
    pub on_air: String,
    pub recording: Output,
    pub live: Output,
    /// OBS gives the replay buffer no duration. None until we have an
    /// answer, or if this OBS profile has no replay output.
    pub replay: Option<bool>,
    pub replay_saved: Option<Instant>,
    /// What makes sound, by name, and whether it is muted.
    pub inputs: Vec<(String, bool)>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    port: u16,
    /// As [`super::seal`] made it.
    password: String,
}

struct State {
    file: Option<PathBuf>,
    port: u16,
    /// From when it is set up. Empty if OBS wants none.
    password: Option<String>,
    /// Typed just now.
    typed: Option<String>,
    /// The page for setting it up is open.
    setting_up: bool,
    looked: Option<Instant>,
    replay_checked: Option<Instant>,
    /// Nobody answered: the next try isn't sooner.
    again: Option<Instant>,
    /// How often it was forgotten. A visit that began before keeps nothing.
    forgotten: u32,
    seen: Seen,
    socket: Option<Sender>,
    asked: HashMap<String, mpsc::Sender<bool>>,
    number: u32,
    started: bool,
    over: bool,
}

pub(crate) struct Link {
    state: Mutex<State>,
    changed: Condvar,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                file: None,
                port: PORT,
                password: None,
                typed: None,
                setting_up: false,
                looked: None,
                replay_checked: None,
                again: None,
                forgotten: 0,
                seen: Seen::default(),
                socket: None,
                asked: HashMap::new(),
                number: 0,
                started: false,
                over: false,
            }),
            changed: Condvar::new(),
        }
    }
}

impl State {
    /// The password for the next try. None as long as there is nothing to
    /// try, or nobody who cares.
    fn try_with(&self) -> Option<Option<String>> {
        if let Some(typed) = &self.typed {
            return Some(Some(typed.clone()));
        }
        if matches!(self.seen.stage, Stage::Asks { .. }) {
            // The same again won't help.
            return None;
        }
        let looks = self.looked.is_some_and(|at| at.elapsed() < LOOKS);
        (self.setting_up || looks && self.password.is_some()).then(|| self.password.clone())
    }

    /// OBS took the password: it is kept from now on.
    fn keep(&mut self, password: String) {
        self.typed = None;
        if self.password.as_ref() == Some(&password) {
            return;
        }
        if let Some(file) = &self.file {
            let saved = super::seal(&password).map(|password| Saved {
                port: self.port,
                password,
            });
            let written = saved.and_then(|saved| {
                let text = serde_json::to_string_pretty(&saved).map_err(io::Error::other)?;
                super::write_private(file, &text)
            });
            if let Err(error) = written {
                warn!(%error, "OBS works, but has to be set up again after a restart");
            }
        }
        self.password = Some(password);
    }
}

impl Link {
    /// Where the tests have their OBS.
    #[cfg(test)]
    pub fn on(port: u16) -> Arc<Self> {
        let link = Self::default();
        link.state.lock().port = port;
        Arc::new(link)
    }

    /// Reads what an earlier start kept in `folder`, and keeps it there.
    pub fn open(&self, folder: &Path) {
        let mut state = self.state.lock();
        let file = folder.join(FILE);
        let saved = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str::<Saved>(&text).ok());
        if let Some(saved) = saved {
            state.port = saved.port;
            state.password = super::unseal(&saved.password);
            if state.password.is_some() {
                state.seen.stage = Stage::Silent;
            } else {
                warn!("What was kept about OBS can't be read any more; it has to be set up again");
            }
        }
        state.file = Some(file);
    }

    pub fn seen(&self) -> Seen {
        self.state.lock().seen.clone()
    }

    /// Someone sees the buttons.
    pub fn look(self: &Arc<Self>) {
        let mut state = self.state.lock();
        state.looked = Some(Instant::now());
        // Turning the output on in Settings needn't change profiles or
        // produce an event. Only retry an unavailable output while in view.
        if state.seen.replay.is_none()
            && state
                .replay_checked
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(5))
        {
            if let Some(socket) = &state.socket {
                let _ = send(socket, REPLAY.0, REPLAY.1, Value::Null);
                state.replay_checked = state.looked;
            }
        }
        if state.password.is_some() {
            self.start(&mut state);
        }
    }

    /// The page for setting it up is open, or no longer.
    pub fn set_up(self: &Arc<Self>, open: bool) {
        let mut state = self.state.lock();
        if open && !state.setting_up {
            // OBS may have changed its mind since.
            state.seen.stage = match state.seen.stage {
                Stage::Connected => Stage::Connected,
                _ => Stage::Silent,
            };
            state.again = None;
            self.start(&mut state);
        }
        if !open && state.setting_up && state.password.is_none() {
            state.seen.stage = Stage::Unused;
        }
        state.setting_up = open;
    }

    pub fn try_password(&self, password: &str) {
        let mut state = self.state.lock();
        state.typed = Some(password.trim().into());
        state.seen.trying = true;
        state.again = None;
        self.changed.notify_all();
    }

    /// Ends it, and forgets the password.
    pub fn forget(&self) {
        let mut state = self.state.lock();
        state.forgotten += 1;
        state.password = None;
        state.typed = None;
        if let Some(file) = &state.file {
            if let Err(error) = std::fs::remove_file(file) {
                debug!(%error, "Nothing was kept about OBS");
            }
        }
        if let Some(socket) = state.socket.take() {
            socket.close();
        }
        state.seen = Seen::default();
    }

    /// Asks OBS to do something and waits for its answer.
    pub fn ask(&self, what: &str, with: Value) -> Result<(), Failed> {
        let (tell, told) = mpsc::channel();
        {
            let mut state = self.state.lock();
            state.number += 1;
            let id = format!("press:{}", state.number);
            let socket = state.socket.as_ref().ok_or(Failed::Closed)?;
            let sent = send(socket, &id, what, with);
            sent.map_err(|_| Failed::Closed)?;
            state.asked.insert(id, tell);
        }
        match told.recv_timeout(ANSWERS) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Failed::Refused),
            // It was asked: it may have done it.
            Err(_) => Err(Failed::Silent),
        }
    }

    /// Shows this for ever, for pictures.
    pub(in crate::deck) fn pretend(&self, seen: Seen) {
        let mut state = self.state.lock();
        state.seen = seen;
        state.started = true;
    }

    pub(super) fn end(&self) {
        let mut state = self.state.lock();
        state.over = true;
        if let Some(socket) = state.socket.take() {
            socket.close();
        }
        self.changed.notify_all();
    }

    fn start(self: &Arc<Self>, state: &mut State) {
        if !std::mem::replace(&mut state.started, true) {
            let link = Arc::clone(self);
            std::thread::Builder::new()
                .name("obs".into())
                .spawn(move || link.run())
                .expect("a thread for OBS");
        }
        self.changed.notify_all();
    }

    fn run(&self) {
        loop {
            let (port, password, forgotten) = {
                let mut state = self.state.lock();
                loop {
                    if state.over {
                        return;
                    }
                    // Every look at the buttons wakes this.
                    let early = state.again.filter(|at| Instant::now() < *at);
                    match (state.try_with(), early) {
                        (Some(password), None) => {
                            break (state.port, password, state.forgotten);
                        }
                        (Some(_), Some(at)) => {
                            self.changed.wait_until(&mut state, at);
                        }
                        (None, _) => self.changed.wait(&mut state),
                    }
                }
            };
            let stage = match self.visit(port, password.as_ref(), forgotten) {
                Ok(stage) => stage,
                Err(error) => {
                    debug!(%error, "OBS doesn't answer");
                    Stage::Silent
                }
            };
            let runs = super::runs();
            let mut state = self.state.lock();
            state.socket = None;
            // Whoever still waits hears that it is gone.
            state.asked.clear();
            let unused = state.password.is_none() && !state.setting_up;
            // One typed during this visit is still to be tried.
            if matches!(stage, Stage::Asks { .. }) && state.typed == password {
                state.typed = None;
            }
            state.seen = Seen {
                stage: if unused { Stage::Unused } else { stage },
                trying: state.typed.is_some(),
                runs,
                ..Seen::default()
            };
            if stage == Stage::Silent && state.forgotten == forgotten {
                state.again = Some(Instant::now() + AGAIN);
            }
        }
    }

    /// Talks with OBS until one of them has enough. Says why it is over.
    fn visit(&self, port: u16, password: Option<&String>, forgotten: u32) -> io::Result<Stage> {
        let mut socket = Socket::connect(port)?;
        let sender = socket.sender();
        let hello = match socket.next()? {
            Message::Text(text) => serde_json::from_str::<Value>(&text)?,
            Message::Closed(_) => return Ok(Stage::Silent),
        };
        if hello["op"] != 0 || hello["d"]["rpcVersion"].is_null() {
            return Err(io::Error::other("something else is on the port of OBS"));
        }
        let mut about_us = json!({ "rpcVersion": 1, "eventSubscriptions": EVENTS });
        let lock = &hello["d"]["authentication"];
        if let (Some(challenge), Some(salt)) = (lock["challenge"].as_str(), lock["salt"].as_str()) {
            let Some(password) = password else {
                sender.close();
                return Ok(Stage::Asks { wrong: false });
            };
            about_us["authentication"] = proof(password, salt, challenge).into();
        }
        sender.text(&json!({ "op": 1, "d": about_us }).to_string())?;
        loop {
            let text = match socket.next()? {
                Message::Text(text) => text,
                Message::Closed(Some(WRONG_PASSWORD)) => {
                    info!("OBS didn't accept the password");
                    return Ok(Stage::Asks { wrong: true });
                }
                Message::Closed(code) => {
                    info!(?code, "OBS ended the connection");
                    return Ok(Stage::Silent);
                }
            };
            let message: Value = serde_json::from_str(&text)?;
            let about = &message["d"];
            let mut state = self.state.lock();
            if state.over || state.forgotten != forgotten {
                sender.close();
                return Ok(Stage::Silent);
            }
            match message["op"].as_u64() {
                Some(2) => {
                    info!(version = %hello["d"]["obsWebSocketVersion"], "OBS is connected");
                    socket.wait_for_ever()?;
                    state.keep(password.cloned().unwrap_or_default());
                    state.socket = Some(sender.clone());
                    state.replay_checked = Some(Instant::now());
                    state.seen = Seen {
                        stage: Stage::Connected,
                        ..Seen::default()
                    };
                    drop(state);
                    for (id, what) in [SCENES, RECORDING, LIVE, REPLAY, INPUTS] {
                        send(&sender, id, what, Value::Null)?;
                    }
                }
                Some(5) => {
                    let ask = state.seen.hear(&about["eventType"], &about["eventData"]);
                    if let Some((id, what)) = ask {
                        send(&sender, id, what, Value::Null)?;
                    }
                }
                Some(7) => {
                    let id = about["requestId"].as_str().unwrap_or_default();
                    let ok = about["requestStatus"]["result"] == true;
                    if let Some(tell) = state.asked.remove(id) {
                        if !ok {
                            // Its comment can name a scene or a microphone.
                            let code = about["requestStatus"]["code"].as_u64();
                            info!(code, "OBS refused");
                            if matches!(
                                about["requestType"].as_str(),
                                Some("StartReplayBuffer" | "StopReplayBuffer" | "SaveReplayBuffer")
                            ) {
                                state.seen.replay = None;
                                state.seen.replay_saved = None;
                                state.replay_checked = Some(Instant::now());
                                send(&sender, REPLAY.0, REPLAY.1, Value::Null)?;
                            }
                        }
                        let _ = tell.send(ok);
                    } else if ok {
                        for name in state.seen.learn(id, &about["responseData"]) {
                            let with = json!({ "inputName": name });
                            send(&sender, &format!("{MUTED}{name}"), "GetInputMute", with)?;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failed {
    /// It isn't there, so it was never asked.
    Closed,
    Refused,
    /// It was asked and didn't say what came of it.
    Silent,
}

/// What it asks OBS on its own, and the name of the answer.
type Ask = (&'static str, &'static str);
const SCENES: Ask = ("scenes", "GetSceneList");
const RECORDING: Ask = ("recording", "GetRecordStatus");
const LIVE: Ask = ("live", "GetStreamStatus");
const REPLAY: Ask = ("replay", "GetReplayBufferStatus");
const INPUTS: Ask = ("inputs", "GetInputList");
/// Before the name of an input. Those without sound have no answer.
const MUTED: &str = "muted:";

fn send(socket: &Sender, id: &str, what: &str, with: Value) -> io::Result<()> {
    let mut request = json!({ "requestType": what, "requestId": id });
    if !with.is_null() {
        request["requestData"] = with;
    }
    socket.text(&json!({ "op": 6, "d": request }).to_string())
}

/// Shows that this side knows the password without saying it.
fn proof(password: &str, salt: &str, challenge: &str) -> String {
    let hash = |text: String| {
        BASE64_STANDARD.encode(ring::digest::digest(&ring::digest::SHA256, text.as_bytes()))
    };
    hash(hash(format!("{password}{salt}")) + challenge)
}

fn text(of: &Value) -> Option<String> {
    of.as_str().map(String::from)
}

impl Output {
    /// Takes in what OBS says happened to it. Asked right then, OBS can still
    /// answer as if it ran, and nothing would ever correct that. Returns
    /// whether to ask for how long it has been running.
    fn hear(&mut self, about: &Value) -> bool {
        let state = about["outputState"].as_str().unwrap_or_default();
        let (now, ask) = match state.trim_start_matches("OBS_WEBSOCKET_OUTPUT_") {
            "STARTED" => (Self::Since(Instant::now()), false),
            "STOPPED" => (Self::Off, false),
            "PAUSED" => (Self::Paused, false),
            "RECONNECTING" => (Self::Lost, false),
            "RESUMED" | "RECONNECTED" => (Self::Since(Instant::now()), true),
            "STARTING" | "STOPPING" => return false,
            _ => return true,
        };
        *self = now;
        ask
    }

    /// Takes in what OBS answered. Just after it went on, the answer can
    /// still be the one from before.
    fn learn(&mut self, now: Self) {
        let before = matches!(self, Self::Since(_)) && matches!(now, Self::Paused | Self::Lost);
        if !before {
            *self = now;
        }
    }
}

impl Seen {
    /// Takes in an event. Returns what has to be asked now.
    fn hear(&mut self, event: &Value, about: &Value) -> Option<Ask> {
        match event.as_str()? {
            "CurrentProgramSceneChanged" => {
                self.on_air = text(&about["sceneName"])?;
                None
            }
            "SceneListChanged" | "SceneNameChanged" | "CurrentSceneCollectionChanged" => {
                Some(SCENES)
            }
            "RecordStateChanged" => self.recording.hear(about).then_some(RECORDING),
            "StreamStateChanged" => self.live.hear(about).then_some(LIVE),
            "CurrentProfileChanged" => {
                self.replay = None;
                self.replay_saved = None;
                Some(REPLAY)
            }
            "ReplayBufferStateChanged" => {
                self.replay = match about["outputState"].as_str() {
                    Some("OBS_WEBSOCKET_OUTPUT_STARTED") => Some(true),
                    Some("OBS_WEBSOCKET_OUTPUT_STOPPED") => Some(false),
                    Some("OBS_WEBSOCKET_OUTPUT_STARTING" | "OBS_WEBSOCKET_OUTPUT_STOPPING") => {
                        return None
                    }
                    _ => about["outputActive"].as_bool(),
                };
                self.replay_saved = None;
                self.replay.is_none().then_some(REPLAY)
            }
            "ReplayBufferSaved" => {
                // Do not retain the recording path.
                if self.replay == Some(true) {
                    self.replay_saved = Some(Instant::now());
                }
                None
            }
            "InputMuteStateChanged" => {
                let name = about["inputName"].as_str()?;
                let mut inputs = self.inputs.iter_mut();
                inputs.find(|(input, _)| input == name)?.1 = about["inputMuted"].as_bool()?;
                None
            }
            "InputCreated" | "InputRemoved" | "InputNameChanged" => Some(INPUTS),
            _ => None,
        }
    }

    /// Takes in an answer. Returns the inputs to ask about.
    fn learn(&mut self, id: &str, about: &Value) -> Vec<String> {
        let list = |name: &str| about[name].as_array().into_iter().flatten();
        let output = || {
            let ran = Duration::from_millis(about["outputDuration"].as_u64().unwrap_or(0));
            if about["outputReconnecting"] == true {
                return Output::Lost;
            }
            match (&about["outputActive"], &about["outputPaused"]) {
                (_, Value::Bool(true)) => Output::Paused,
                (Value::Bool(true), _) => {
                    Output::Since(Instant::now().checked_sub(ran).unwrap_or_else(Instant::now))
                }
                _ => Output::Off,
            }
        };
        match id {
            "scenes" => {
                // OBS counts from the bottom of its list.
                self.scenes = list("scenes")
                    .rev()
                    .filter_map(|scene| {
                        Some(Scene {
                            id: text(&scene["sceneUuid"]),
                            name: text(&scene["sceneName"])?,
                        })
                    })
                    .collect();
                self.on_air = text(&about["currentProgramSceneName"]).unwrap_or_default();
            }
            "recording" => self.recording.learn(output()),
            "live" => self.live.learn(output()),
            "replay" => {
                // A state event may already have overtaken this answer.
                if self.replay.is_none() {
                    self.replay = about["outputActive"].as_bool();
                }
            }
            "inputs" => {
                let inputs: Vec<_> = list("inputs")
                    .filter_map(|input| text(&input["inputName"]))
                    .collect();
                self.inputs.retain(|(input, _)| inputs.contains(input));
                return inputs;
            }
            _ => {
                let (Some(name), Some(muted)) =
                    (id.strip_prefix(MUTED), about["inputMuted"].as_bool())
                else {
                    return Vec::new();
                };
                match self.inputs.iter_mut().find(|(i, _)| i == name) {
                    Some((_, before)) => *before = muted,
                    None => {
                        self.inputs.push((name.into(), muted));
                        self.inputs.sort_by_cached_key(|(i, _)| i.to_lowercase());
                    }
                }
            }
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_status_and_late_saves_do_not_overwrite_replay_events() {
        let mut seen = Seen::default();
        let changed = json!("ReplayBufferStateChanged");
        seen.hear(&changed, &json!({"outputActive":true}));
        seen.learn(REPLAY.0, &json!({"outputActive":false}));
        assert_eq!(seen.replay, Some(true));
        seen.hear(&json!("ReplayBufferSaved"), &Value::Null);
        assert!(seen.replay_saved.is_some());
        seen.hear(&changed, &json!({"outputActive":false}));
        seen.hear(&json!("ReplayBufferSaved"), &Value::Null);
        assert!(seen.replay_saved.is_none());
        seen.hear(&json!("CurrentProfileChanged"), &Value::Null);
        seen.learn(REPLAY.0, &json!({"outputActive":true}));
        assert_eq!(seen.replay, Some(true));
    }
}
