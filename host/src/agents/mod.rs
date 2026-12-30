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
mod file;
pub mod tools;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use subtle::ConstantTimeEq;
use tokio::sync::oneshot;
use tracing::{info, warn};

use crate::deck::book::Changed;
use crate::deck::Rearranged;
use crate::picture::Picture;
use tools::Ask;

/// In the app data folder: the switch, the connected agents and their changes.
pub const RECORD: &str = "agents.json";
/// From when an agent asked until it hears what came of it. Agents wait a
/// minute at most, and nothing begins after they stopped waiting.
pub const ANSWERED_WITHIN: Duration = Duration::from_secs(50);
/// Changes kept for the list.
const KEPT: usize = 200;
/// Requests that wait for the window at once.
const WAITING: usize = 8;
/// Settings all agents together may change in [`PACE`]. A change can make
/// every screen go dark for a moment, and an agent can be stuck in a loop.
const AT_MOST: usize = 6;
/// The same for buttons, which disturb nobody.
const BUTTONS_AT_MOST: usize = 30;
const PACE: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    Claude,
    ClaudeCode,
    /// With ChatGPT's desktop app, which has the same settings.
    Codex,
    Cursor,
    VsCode,
    GeminiCli,
    Antigravity,
    /// One that isn't in this list. The person sets it up.
    Other,
}

impl Agent {
    pub const ALL: [Self; 8] = [
        Self::Claude,
        Self::ClaudeCode,
        Self::Codex,
        Self::Cursor,
        Self::VsCode,
        Self::GeminiCli,
        Self::Antigravity,
        Self::Other,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "ChatGPT, Codex",
            Self::Cursor => "Cursor",
            Self::VsCode => "VS Code",
            Self::GeminiCli => "Gemini CLI",
            Self::Antigravity => "Antigravity",
            Self::Other => "Another agent",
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
    /// It has called since it was connected, or since the last update, which
    /// ends the helper it had.
    pub seen: bool,
    /// Where its entry was written. None when this app didn't write it, or
    /// before a version that noted it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<connect::Written>,
    /// What a later version notes of it, kept as it was.
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl Connection {
    pub(crate) fn has(&self, key: &str) -> bool {
        bool::from(self.key.as_bytes().ct_eq(fingerprint(key).as_bytes()))
    }
}

/// A change an agent made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub id: u64,
    /// Seconds since 1970.
    pub at: u64,
    pub agent: Agent,
    #[serde(flatten)]
    pub what: What,
    pub undone: bool,
    /// Something else was chosen since, here or on the device. That stays.
    #[serde(default)]
    pub overruled: bool,
}

impl Made {
    fn stands(&self) -> bool {
        !self.undone && !self.overruled
    }
}

/// How something was and how it is now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum What {
    /// The numbers are those of [`eternal_wire::v2::control::Wish`].
    Screen {
        device: u64,
        kind: u8,
        before: u8,
        after: u8,
    },
    /// One of the device's own settings, as
    /// [`eternal_wire::v2::control::DeviceSetting`] has it.
    Device {
        device: u64,
        setting: u8,
        before: Vec<u8>,
        after: Vec<u8>,
    },
    Picture {
        picture_before: Picture,
        picture: Picture,
    },
    Buttons(Rearranged),
}

impl What {
    /// Both are about the same thing, so the later one has to be taken back
    /// first.
    pub(crate) fn meets(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Screen { device, kind, .. },
                Self::Screen {
                    device: device2,
                    kind: kind2,
                    ..
                },
            ) => (device, kind) == (device2, kind2),
            (
                Self::Device {
                    device, setting, ..
                },
                Self::Device {
                    device: device2,
                    setting: setting2,
                    ..
                },
            ) => (device, setting) == (device2, setting2),
            (Self::Picture { .. }, Self::Picture { .. }) => true,
            (Self::Buttons(one), Self::Buttons(two)) => {
                let theirs = |id| two.buttons.iter().any(|b| b.button == id && !b.settled);
                one.buttons.iter().any(|b| !b.settled && theirs(b.button))
            }
            _ => false,
        }
    }
}

pub(crate) const UPDATING: &str = "EternalMonitor is being updated and opens again by itself. If these tools don't answer after that, ask the person to close you completely and open you again.";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(from = "Raw", into = "Raw")]
struct Record {
    /// Of the app that wrote it.
    version: String,
    on: bool,
    agents: BTreeMap<Agent, Connection>,
    /// The oldest first.
    changes: Vec<Made>,
    /// Changes this version can't read, of a later version say. They stay as
    /// they were, in their place by their number.
    unknown_changes: Vec<Value>,
    // A later release can also extend a change we understand.
    change_fields: BTreeMap<u64, Map<String, Value>>,
    /// Agents this version can't read: a later version can know more. They
    /// stay as they were, and the others stay connected.
    unknown_agents: Map<String, Value>,
    /// The rest of what a later version wrote.
    rest: Map<String, Value>,
}

/// The record as it is on the disk.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Raw {
    version: String,
    on: bool,
    agents: Map<String, Value>,
    changes: Vec<Value>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl From<Raw> for Record {
    fn from(raw: Raw) -> Self {
        let mut agents = BTreeMap::new();
        let mut unknown_agents = Map::new();
        for (name, connection) in raw.agents {
            let agent = serde_json::from_value(Value::from(name.as_str()));
            match (agent, serde_json::from_value(connection.clone())) {
                (Ok(agent), Ok(known)) => {
                    agents.insert(agent, known);
                }
                _ => {
                    unknown_agents.insert(name, connection);
                }
            }
        }
        let mut changes = Vec::new();
        let mut unknown_changes = Vec::new();
        let mut change_fields = BTreeMap::new();
        for made in raw.changes {
            match serde_json::from_value::<Made>(made.clone()) {
                Ok(known) => {
                    if let (Value::Object(mut fields), Ok(Value::Object(ours))) =
                        (made, serde_json::to_value(&known))
                    {
                        fields.retain(|key, _| !ours.contains_key(key));
                        if !fields.is_empty() {
                            change_fields.insert(known.id, fields);
                        }
                    }
                    changes.push(known);
                }
                Err(_) => unknown_changes.push(made),
            }
        }
        Self {
            version: raw.version,
            on: raw.on,
            agents,
            changes,
            unknown_changes,
            change_fields,
            unknown_agents,
            rest: raw.rest,
        }
    }
}

impl From<Record> for Raw {
    fn from(record: Record) -> Self {
        let mut agents = record.unknown_agents;
        for (agent, connection) in record.agents {
            let name = serde_json::to_value(agent);
            if let (Ok(Value::String(name)), Ok(connection)) =
                (name, serde_json::to_value(connection))
            {
                agents.insert(name, connection);
            }
        }
        let mut changes: Vec<_> = record
            .changes
            .iter()
            .filter_map(|made| {
                let mut value = serde_json::to_value(made).ok()?;
                if let (Some(fields), Some(extra)) =
                    (value.as_object_mut(), record.change_fields.get(&made.id))
                {
                    fields.extend(extra.clone());
                }
                Some(value)
            })
            .collect();
        changes.extend(record.unknown_changes);
        changes.sort_by_key(number);
        Self {
            version: record.version,
            on: record.on,
            agents,
            changes,
            rest: record.rest,
        }
    }
}

pub type Answer = Result<Value, String>;

/// A request the window has to answer.
pub struct Call {
    pub agent: Agent,
    pub ask: Ask,
    pub asked: Instant,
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
    recent_buttons: Recent,
    listening: Option<channel::Listening>,
    /// It was on, but the channel couldn't be opened at this start.
    kept_off: bool,
    /// The record on disk is an older one.
    unsaved: bool,
    updating: bool,
}

/// The latest changes that were asked for, the oldest first.
#[derive(Default)]
struct Recent(VecDeque<Asked>);

#[derive(Clone, Copy)]
struct Asked {
    at: Instant,
    agent: Agent,
    /// Nothing came of it, so it takes nothing from the other agents.
    in_vain: bool,
}

impl Recent {
    /// Notes `count` more of `agent`, or says how long to wait before they are
    /// possible.
    fn add(
        &mut self,
        agent: Agent,
        count: usize,
        at_most: usize,
        now: Instant,
    ) -> Result<(), Duration> {
        self.0.retain(|asked| now.duration_since(asked.at) < PACE);
        let counts = |asked: &&Asked| !asked.in_vain || asked.agent == agent;
        let counted = self.0.iter().filter(counts).count();
        let over = (counted + count).saturating_sub(at_most);
        let last = over.checked_sub(1);
        if let Some(asked) = last.and_then(|last| self.0.iter().filter(counts).nth(last)) {
            return Err(PACE - now.duration_since(asked.at));
        }
        let asked = Asked {
            at: now,
            agent,
            in_vain: false,
        };
        self.0.extend(std::iter::repeat_n(asked, count));
        Ok(())
    }

    /// Of those `agent` asked for at `at` only `done` have changed something.
    fn came(&mut self, agent: Agent, at: Instant, done: usize) {
        let its = |asked: &&mut Asked| asked.agent == agent && asked.at == at;
        for asked in self.0.iter_mut().filter(its).skip(done) {
            asked.in_vain = true;
        }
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
        let mut record: Record = record;
        if record.version != env!("CARGO_PKG_VERSION") {
            record.version = env!("CARGO_PKG_VERSION").into();
            for connection in record.agents.values_mut() {
                connection.seen = false;
            }
        }
        let mut state = self.0.lock();
        state.record = record;
        state.path = Some(path);
        state.place = place;
    }

    /// The window is there to answer. `wake` makes it look at once.
    pub fn attach(self: &Arc<Self>, wake: impl Fn() + Send + Sync + 'static) {
        self.0.lock().wake = Some(Box::new(wake));
        if self.on() && !self.listen() {
            let mut state = self.0.lock();
            state.record.on = false;
            state.kept_off = true;
        }
    }

    pub fn on(&self) -> bool {
        self.0.lock().record.on
    }

    /// It was on when the app closed, and could not be turned on again.
    pub fn kept_off(&self) -> bool {
        self.0.lock().kept_off
    }

    /// The latest choice couldn't be saved, so the next start has an older one.
    pub fn unsaved(&self) -> bool {
        self.0.lock().unsaved
    }

    /// The app closes for an update. Who waits hears that, and so does
    /// everyone who asks from here on.
    pub fn closes_for_update(&self) {
        let calls = {
            let mut state = self.0.lock();
            state.updating = true;
            // The update ends their helpers, whether or not it is installed.
            for connection in state.record.agents.values_mut() {
                connection.seen = false;
            }
            if !state.record.agents.is_empty() {
                state.save();
            }
            std::mem::take(&mut state.calls)
        };
        for call in calls {
            let _ = call.reply.send(Err(UPDATING.into()));
        }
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
            state.kept_off = false;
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

    /// Whether any agent is connected, open or not.
    pub fn any_connected(&self) -> bool {
        !self.0.lock().record.agents.is_empty()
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
            written: None,
            rest: Map::new(),
        };
        state.record.agents.insert(agent, connection);
        state.save();
        info!(agent = agent.name(), "AI agent connected");
    }

    /// `agent`'s entry with `key` was written there. Not if it was
    /// disconnected meanwhile, or connected again.
    pub fn wrote(&self, agent: Agent, key: &str, written: connect::Written) {
        let mut state = self.0.lock();
        let connection = state.record.agents.get_mut(&agent);
        let Some(connection) = connection.filter(|connection| connection.has(key)) else {
            return;
        };
        connection.written = Some(written);
        state.save();
    }

    /// Gives connected agents this program's new place, if it was moved. A Dev
    /// build also takes over what an older one wrote under the installed app's
    /// name ([`connect::take_over`]). And where the app did that before, and
    /// the record of it couldn't be saved, the record notes the entry as it is
    /// now ([`connect::reconcile`]).
    pub fn mend(&self, folders: &connect::Folders, program: &std::path::Path) {
        let (agents, place, settings) = {
            let state = self.0.lock();
            let settings = state.path.as_ref().and_then(|path| path.parent());
            let settings = settings.map(std::path::Path::to_owned);
            (state.record.agents.clone(), state.place.clone(), settings)
        };
        // The channel the app had at another program.
        let was_at = |old: &std::path::Path| channel::place_for(old, settings.as_deref()?);
        let installed = (program, place.as_str());
        for (agent, connection) in agents {
            let ours = |key: &str| connection.has(key);
            let mut noted = connection.written.clone();
            if let Some(now) =
                connect::reconcile(agent, folders, noted.as_ref(), installed, &was_at, ours)
            {
                noted = Some(now);
            }
            if let Some(now) =
                connect::take_over(agent, folders, noted.as_ref(), installed, &was_at, ours)
            {
                noted = Some(now);
            }
            if let Some(now) = connect::mend(agent, folders, noted.as_ref(), installed, ours) {
                noted = Some(now);
            }
            if noted == connection.written {
                continue;
            }
            // The uninstaller still knows it. Not if it was disconnected
            // meanwhile, or connected again.
            let mut state = self.0.lock();
            let now = state.record.agents.get_mut(&agent);
            let Some(now) = now.filter(|now| now.key == connection.key) else {
                continue;
            };
            if now.written == connection.written {
                now.written = noted;
                state.save();
            }
        }
    }

    /// Connected agents that have lost what this app wrote into their
    /// settings. Somebody took it out, or the agent began anew.
    pub fn gone(&self, folders: &connect::Folders) -> Vec<Agent> {
        let agents = self.0.lock().record.agents.clone().into_iter();
        let gone = agents.filter(|(agent, connection)| {
            connect::is_gone(*agent, folders, |key| connection.has(key))
        });
        gone.map(|(agent, _)| agent).collect()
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
        let mut agents = state.record.agents.iter();
        let agent = agents.find(|(_, connection)| connection.has(&request.key));
        let agent = agent.map(|(agent, _)| *agent);
        let Some(agent) = agent.filter(|_| state.record.on) else {
            return Err("This agent isn't connected to EternalMonitor any more. The person can connect it again in EternalMonitor: Settings, Use with your AI agent.".into());
        };
        if state.updating {
            return Err(UPDATING.into());
        }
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
        if ask.changes().0 > 0 && !may_change {
            return Err("This agent may only look, not change anything. The person can allow it in EternalMonitor: Settings, Use with your AI agent.".into());
        }
        if state.wake.is_none() {
            return Err("EternalMonitor has no window open to do this.".into());
        }
        state.calls.retain(|call| !call.reply.is_closed());
        if state.calls.len() >= WAITING {
            return Err(
                "EternalMonitor is still busy with earlier requests. Try again in a moment.".into(),
            );
        }
        let asked = Instant::now();
        // What an Undo takes back is known once it is its turn.
        if ask != Ask::Undo {
            state.count(agent, ask.changes(), asked)?;
        }
        info!(
            agent = agent.name(),
            tool = tool.as_str(),
            "An AI agent asks"
        );
        let (reply, answer) = oneshot::channel();
        state.calls.push_back(Call {
            agent,
            ask,
            asked,
            reply,
        });
        state.wake();
        Ok(Some(answer))
    }

    /// The requests that came since the last call.
    pub fn calls(&self) -> VecDeque<Call> {
        std::mem::take(&mut self.0.lock().calls)
    }

    /// `agent` is about to undo so many buttons or settings now, or has to
    /// wait. The error is for the agent.
    pub(crate) fn count(
        &self,
        agent: Agent,
        changes: (usize, bool),
        now: Instant,
    ) -> Result<(), String> {
        self.0.lock().count(agent, changes, now)
    }

    /// Only `done` of what `agent` asked for at `asked` have changed something.
    pub(crate) fn came(&self, agent: Agent, asked: Instant, done: usize) {
        let mut state = self.0.lock();
        state.recent.came(agent, asked, done);
        state.recent_buttons.came(agent, asked, done);
    }

    /// The changes, the newest first.
    pub fn changes(&self) -> Vec<Made> {
        self.0.lock().record.changes.iter().rev().cloned().collect()
    }

    /// Notes a change, and gives its number.
    pub(crate) fn note(&self, agent: Agent, what: What) -> u64 {
        let mut state = self.0.lock();
        let record = &mut state.record;
        let (changes, unknown) = (&mut record.changes, &mut record.unknown_changes);
        let last = changes.last().map(|last| last.id);
        let id = unknown
            .iter()
            .map(number)
            .chain(last)
            .max()
            .map_or(1, |last| last + 1);
        if changes.len() + unknown.len() >= KEPT {
            // The oldest goes, whether this version can read it or not.
            let numbers = unknown.iter().map(number).enumerate();
            match numbers.min_by_key(|(_, id)| *id) {
                Some((at, id)) if changes.first().is_none_or(|first| id < first.id) => {
                    unknown.remove(at);
                }
                _ if !changes.is_empty() => {
                    changes.remove(0);
                }
                _ => {}
            }
        }
        let changes = &mut state.record.changes;
        let at = SystemTime::now().duration_since(UNIX_EPOCH);
        changes.push(Made {
            id,
            at: at.map_or(0, |at| at.as_secs()),
            agent,
            what,
            undone: false,
            overruled: false,
        });
        state.save();
        id
    }

    /// The change `id` didn't happen after all.
    pub(crate) fn forget(&self, id: u64) {
        let mut state = self.0.lock();
        state.record.changes.retain(|made| made.id != id);
        state.save();
    }

    /// The newest of the changes that stand of each setting: what they have set
    /// is how it should be. For the buttons see [`Self::settle_buttons`].
    pub(crate) fn standing(&self) -> Vec<Made> {
        let state = self.0.lock();
        let changes = &state.record.changes;
        let newest = |(at, made): &(usize, &Made)| {
            let mut later = changes[at + 1..].iter().filter(|later| later.stands());
            made.stands()
                && !matches!(made.what, What::Buttons(_))
                && !later.any(|later| later.what.meets(&made.what))
        };
        let changes = changes.iter().enumerate().filter(newest);
        changes.map(|(_, made)| made.clone()).collect()
    }

    /// Something else was chosen than the changes that are about the same as
    /// `what` have set, so none of them is there to be undone.
    pub(crate) fn overrule(&self, what: &What) {
        let mut state = self.0.lock();
        for made in &mut state.record.changes {
            if made.stands() && made.what.meets(what) {
                made.overruled = true;
            }
        }
        state.save();
    }

    /// Finds the buttons someone else has changed since: those in `touched`,
    /// and those that aren't as the newest change about them left them. Older
    /// changes say nothing about now, but can't be undone then either.
    pub(crate) fn settle_buttons(&self, touched: &[u32], as_left: impl Fn(&Changed) -> bool) {
        let mut state = self.0.lock();
        let mut news = false;
        let mut someone_elses = HashMap::new();
        for made in state.record.changes.iter_mut().rev() {
            let standing = made.stands();
            let What::Buttons(what) = &mut made.what else {
                continue;
            };
            if !standing {
                continue;
            }
            for changed in what.buttons.iter_mut().filter(|changed| !changed.settled) {
                let button = changed.button;
                let theirs = someone_elses.entry(button);
                if *theirs.or_insert_with(|| touched.contains(&button) || !as_left(changed)) {
                    changed.settled = true;
                    news = true;
                }
            }
            if what.buttons.iter().all(|changed| changed.settled) {
                made.overruled = true;
                news = true;
            }
        }
        if news {
            state.save();
        }
    }

    /// What the change `id` has set turned out to be `what`.
    pub(crate) fn correct(&self, id: u64, what: What) {
        let mut state = self.0.lock();
        if let Some(made) = state.record.changes.iter_mut().find(|made| made.id == id) {
            made.what = what;
            state.save();
        }
    }

    pub(crate) fn undone(&self, id: u64) {
        self.undone_buttons(id, &[]);
    }

    /// As [`Self::undone`]. Buttons that are there again have a new number,
    /// also for the changes before.
    pub(crate) fn undone_buttons(&self, id: u64, numbers: &[(u32, u32)]) {
        let mut state = self.0.lock();
        for made in &mut state.record.changes {
            if made.id == id {
                made.undone = true;
                continue;
            }
            let standing = made.stands();
            let What::Buttons(what) = &mut made.what else {
                continue;
            };
            for changed in what.buttons.iter_mut().filter(|_| standing) {
                let new = numbers.iter().find(|(old, _)| *old == changed.button);
                let Some((_, new)) = new else { continue };
                changed.button = *new;
                for placed in changed.before.iter_mut().chain(&mut changed.after) {
                    placed.button.id = *new;
                }
            }
        }
        state.save();
    }
}

/// The change that has to be undone before `made`, if there is one: undoing
/// goes backwards.
pub(crate) fn later<'a>(changes: &'a [Made], made: &Made) -> Option<&'a Made> {
    let mut later = changes.iter().filter(|other| other.id > made.id);
    later.find(|other| other.stands() && other.what.meets(&made.what))
}

/// Whether how it was before is known, so `made` can be taken back.
pub(crate) fn is_known(made: &Made) -> bool {
    match made.what {
        What::Screen { kind, before, .. } => tools::can_be_set(kind, before),
        _ => true,
    }
}

impl State {
    /// Counts so many settings, or buttons if it says so. The error is for the
    /// agent.
    fn count(
        &mut self,
        agent: Agent,
        (count, buttons): (usize, bool),
        now: Instant,
    ) -> Result<(), String> {
        let (recent, at_most) = match buttons {
            true => (&mut self.recent_buttons, BUTTONS_AT_MOST),
            false => (&mut self.recent, AT_MOST),
        };
        recent.add(agent, count, at_most, now).map_err(|wait| {
            info!(agent = agent.name(), "An AI agent changes too much at once");
            let wait = wait.as_secs() + 1;
            if buttons {
                format!("Please wait {wait} seconds: only {at_most} buttons can be changed in a minute. Nothing was changed.")
            } else {
                format!("Please wait {wait} seconds: a change can make the person's screens go dark for a moment, so only {at_most} settings can be changed in a minute. Nothing was changed.")
            }
        })
    }

    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    fn address(&self) -> Option<PathBuf> {
        Some(channel::address(self.path.as_ref()?.parent()?, &self.place))
    }

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let saved = serde_json::to_string_pretty(&self.record)
            .map_err(std::io::Error::other)
            .and_then(|text| file::replace(path, text.as_bytes()));
        self.unsaved = saved.is_err();
        if let Err(error) = saved {
            warn!(%error, "Could not save the record of AI agents");
        }
    }
}

/// The number of a change as it is on the disk. One without comes first.
fn number(made: &Value) -> u64 {
    made["id"].as_u64().unwrap_or(0)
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
