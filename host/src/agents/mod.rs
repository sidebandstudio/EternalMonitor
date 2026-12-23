//! Lets the user's own AI agent see how the screen is set and change it.
//!
//! The agent starts this program with [`bridge::ARG`] and talks to it over
//! its standard streams (the Model Context Protocol). That helper passes each
//! request on to the open app over a channel only this user can open
//! ([`channel`]). The window answers it, with the functions behind its own
//! buttons, as it does for the iPad ([`crate::screen_controls`]).
//!
//! It is off until the user turns it on. What an agent can ask for is
//! [`tools::Ask`], and nothing else exists.

pub mod bridge;
pub mod channel;
pub mod connect;
pub mod tools;

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use subtle::ConstantTimeEq;
use tokio::sync::oneshot;
use tracing::{info, warn};

use tools::Ask;

/// In the app data folder: the switch, the connected agents and their changes.
pub const RECORD: &str = "agents.json";
/// Changes kept for the list.
const KEPT: usize = 50;
/// Requests that wait for the window at once.
const WAITING: usize = 8;
/// Settings all agents together may change in [`PACE`]. A change can make
/// every screen go dark for a moment, and an agent can be stuck in a loop.
const AT_MOST: usize = 6;
const PACE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    Claude,
    ClaudeCode,
}

impl Agent {
    pub const ALL: [Self; 2] = [Self::Claude, Self::ClaudeCode];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::ClaudeCode => "Claude Code",
        }
    }
}

/// One connected agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    /// The fingerprint of its key. The key itself is only in the agent's own
    /// settings.
    key: String,
    /// Off: it may only look.
    pub may_change: bool,
    /// It has called since it was connected.
    pub seen: bool,
}

/// A change an agent made. The numbers are those of
/// [`eternal_wire::v2::control::Wish`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Made {
    pub id: u64,
    /// Seconds since 1970.
    pub at: u64,
    pub agent: Agent,
    pub device: u64,
    pub kind: u8,
    pub before: u8,
    pub after: u8,
    pub undone: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    on: bool,
    agents: BTreeMap<Agent, Connection>,
    /// The oldest first.
    changes: Vec<Made>,
}

pub type Answer = Result<Value, String>;

/// A request the window has to answer.
pub struct Call {
    pub agent: Agent,
    pub ask: Ask,
    pub reply: oneshot::Sender<Answer>,
}

type Wake = Box<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub struct Agents(Mutex<State>);

#[derive(Default)]
struct State {
    record: Record,
    path: Option<PathBuf>,
    /// Names this app's channel.
    place: String,
    wake: Option<Wake>,
    calls: VecDeque<Call>,
    recent: Recent,
    listening: Option<channel::Listening>,
}

/// When the latest changes were asked for, the oldest first.
#[derive(Default)]
struct Recent(VecDeque<Instant>);

impl Recent {
    /// Notes `count` more, or says how long to wait before they are possible.
    fn add(&mut self, count: usize, now: Instant) -> Result<(), Duration> {
        self.0.retain(|at| now.duration_since(*at) < PACE);
        let over = (self.0.len() + count).saturating_sub(AT_MOST);
        if let Some(at) = over.checked_sub(1).and_then(|last| self.0.get(last)) {
            return Err(PACE - now.duration_since(*at));
        }
        self.0.extend(std::iter::repeat_n(now, count));
        Ok(())
    }
}

impl Agents {
    /// Reads the record in `dir`. `place` names the channel.
    pub fn open(&self, dir: &std::path::Path, place: String) {
        let path = dir.join(RECORD);
        let record = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                warn!(%error, "The record of AI agents can't be read, so none is connected");
                Record::default()
            }),
            Err(_) => Record::default(),
        };
        let mut state = self.0.lock();
        state.record = record;
        state.path = Some(path);
        state.place = place;
    }

    /// The window is there to answer. `wake` makes it look at once.
    pub fn attach(self: &Arc<Self>, wake: impl Fn() + Send + Sync + 'static) {
        self.0.lock().wake = Some(Box::new(wake));
        if self.on() && !self.listen() {
            self.0.lock().record.on = false;
        }
    }

    pub fn on(&self) -> bool {
        self.0.lock().record.on
    }

    /// False when it couldn't be turned on.
    pub fn set_on(self: &Arc<Self>, on: bool) -> bool {
        if on && !self.listen() {
            return false;
        }
        info!(on, "AI agents may use this app");
        let ended = {
            let mut state = self.0.lock();
            state.record.on = on;
            state.save();
            if on {
                None
            } else {
                state.calls.clear();
                state.listening.take()
            }
        };
        drop(ended);
        true
    }

    fn listen(self: &Arc<Self>) -> bool {
        let address = {
            let state = self.0.lock();
            if state.listening.is_some() {
                return true;
            }
            state.address()
        };
        let Some(address) = address else { return false };
        match channel::listen(Arc::clone(self), address) {
            Ok(listening) => {
                self.0.lock().listening = Some(listening);
                true
            }
            Err(error) => {
                warn!(%error, "Could not open the channel for AI agents");
                false
            }
        }
    }

    /// Names the channel, for the agent's settings.
    pub fn place(&self) -> String {
        self.0.lock().place.clone()
    }

    pub fn connection(&self, agent: Agent) -> Option<Connection> {
        self.0.lock().record.agents.get(&agent).cloned()
    }

    /// `agent` gets `key`, and an older one of its own no longer works.
    pub fn connected(&self, agent: Agent, key: &str) {
        let mut state = self.0.lock();
        let may_change = state
            .record
            .agents
            .get(&agent)
            .is_none_or(|before| before.may_change);
        let connection = Connection {
            key: fingerprint(key),
            may_change,
            seen: false,
        };
        state.record.agents.insert(agent, connection);
        state.save();
        info!(agent = agent.name(), "AI agent connected");
    }

    pub fn disconnected(&self, agent: Agent) {
        let mut state = self.0.lock();
        state.record.agents.remove(&agent);
        state.calls.retain(|call| call.agent != agent);
        state.save();
        info!(agent = agent.name(), "AI agent disconnected");
    }

    pub fn set_may_change(&self, agent: Agent, may_change: bool) {
        let mut state = self.0.lock();
        if let Some(connection) = state.record.agents.get_mut(&agent) {
            connection.may_change = may_change;
            state.save();
            info!(
                agent = agent.name(),
                may_change, "AI agent's permission changed"
            );
        }
    }

    /// Whether `agent` may change something right now.
    pub(crate) fn may_change(&self, agent: Agent) -> bool {
        let state = self.0.lock();
        let connection = state.record.agents.get(&agent);
        state.record.on && connection.is_some_and(|connection| connection.may_change)
    }

    /// Takes in a request from the channel. `None` when it only said hello.
    pub fn request(
        &self,
        request: &channel::Request,
    ) -> Result<Option<oneshot::Receiver<Answer>>, String> {
        let mut state = self.0.lock();
        let given = fingerprint(&request.key);
        let known =
            |connection: &Connection| bool::from(connection.key.as_bytes().ct_eq(given.as_bytes()));
        let agent = state
            .record
            .agents
            .iter()
            .find_map(|(agent, connection)| known(connection).then_some(*agent));
        let Some(agent) = agent.filter(|_| state.record.on) else {
            return Err("This agent isn't connected to EternalMonitor any more. The person can connect it again in EternalMonitor: Settings, Use with your AI agent.".into());
        };
        let mut may_change = false;
        let mut news = false;
        if let Some(connection) = state.record.agents.get_mut(&agent) {
            may_change = connection.may_change;
            news = !std::mem::replace(&mut connection.seen, true);
        }
        if news {
            state.save();
            state.wake();
        }
        let Some(tool) = &request.tool else {
            return Ok(None);
        };
        let ask = tools::parse(tool, &request.arguments)?;
        if ask.changes() && !may_change {
            return Err("This agent may only look, not change anything. The person can allow it in EternalMonitor: Settings, Use with your AI agent.".into());
        }
        if state.wake.is_none() {
            return Err("EternalMonitor has no window open to do this.".into());
        }
        if state.calls.len() >= WAITING {
            return Err(
                "EternalMonitor is still busy with earlier requests. Try again in a moment.".into(),
            );
        }
        let changes = match &ask {
            Ask::Change(wishes) => wishes.len(),
            Ask::Undo => 1,
            Ask::Status | Ask::Health => 0,
        };
        if let Err(wait) = state.recent.add(changes, Instant::now()) {
            info!(agent = agent.name(), "An AI agent changes too much at once");
            return Err(format!(
                "Please wait {} seconds: a change can make the person's screens go dark for a moment, so only {AT_MOST} settings can be changed in a minute. Nothing was changed.",
                wait.as_secs() + 1
            ));
        }
        info!(
            agent = agent.name(),
            tool = tool.as_str(),
            "An AI agent asks"
        );
        let (reply, answer) = oneshot::channel();
        state.calls.push_back(Call { agent, ask, reply });
        state.wake();
        Ok(Some(answer))
    }

    /// The requests that came since the last call.
    pub fn calls(&self) -> VecDeque<Call> {
        std::mem::take(&mut self.0.lock().calls)
    }

    /// The changes, the newest first.
    pub fn changes(&self) -> Vec<Made> {
        self.0.lock().record.changes.iter().rev().cloned().collect()
    }

    /// Notes a change, and gives its number.
    pub(crate) fn note(&self, agent: Agent, device: u64, kind: u8, before: u8, after: u8) -> u64 {
        let mut state = self.0.lock();
        let changes = &mut state.record.changes;
        let id = changes.last().map_or(1, |last| last.id + 1);
        if changes.len() >= KEPT {
            changes.remove(0);
        }
        let at = SystemTime::now().duration_since(UNIX_EPOCH);
        changes.push(Made {
            id,
            at: at.map_or(0, |at| at.as_secs()),
            agent,
            device,
            kind,
            before,
            after,
            undone: false,
        });
        state.save();
        id
    }

    pub(crate) fn undone(&self, id: u64) {
        let mut state = self.0.lock();
        if let Some(made) = state.record.changes.iter_mut().find(|made| made.id == id) {
            made.undone = true;
            state.save();
        }
    }
}

/// Whether the change `id` can be taken back: only the last one of its kind
/// that still stands, so that undoing goes backwards.
pub fn can_undo(changes: &[Made], id: u64) -> bool {
    let Some(made) = changes.iter().find(|made| made.id == id) else {
        return false;
    };
    !made.undone
        && tools::can_be_set(made.kind, made.before)
        && !changes.iter().any(|other| {
            other.id > id && !other.undone && (other.device, other.kind) == (made.device, made.kind)
        })
}

impl State {
    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    fn address(&self) -> Option<PathBuf> {
        Some(channel::address(self.path.as_ref()?.parent()?, &self.place))
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        let saved = serde_json::to_string_pretty(&self.record)
            .map_err(std::io::Error::other)
            .and_then(|text| replace_file(path, &text));
        if let Err(error) = saved {
            warn!(%error, "Could not save the record of AI agents");
        }
    }
}

/// Never leaves half a file.
fn replace_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    std::fs::write(&new, text)?;
    std::fs::rename(&new, path)
}

fn fingerprint(key: &str) -> String {
    hex(ring::digest::digest(&ring::digest::SHA256, key.as_bytes()).as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A new key for one agent.
pub fn new_key() -> Result<String, getrandom::Error> {
    let mut key = [0; 32];
    getrandom::fill(&mut key)?;
    Ok(hex(&key))
}

#[cfg(test)]
mod tests;
