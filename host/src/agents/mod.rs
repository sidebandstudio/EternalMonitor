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

use crate::deck::Rearranged;
use crate::picture::Picture;
use tools::Ask;

/// In the app data folder: the switch, the connected agents and their changes.
pub const RECORD: &str = "agents.json";
/// From when an agent asked until it hears what came of it. Agents wait a
/// minute at most, and nothing begins after they stopped waiting.
pub const ANSWERED_WITHIN: Duration = Duration::from_secs(50);
/// Changes kept for the list.
const KEPT: usize = 50;
/// Requests that wait for the window at once.
const WAITING: usize = 8;
/// Settings all agents together may change in [`PACE`]. A change can make
/// every screen go dark for a moment, and an agent can be stuck in a loop.
const AT_MOST: usize = 6;
/// The same for buttons, which disturb nobody.
const BUTTONS_AT_MOST: usize = 30;
const PACE: Duration = Duration::from_secs(60);
/// Another program, a virus scanner say, can hold a file for a moment.
const HELD_FOR: Duration = Duration::from_secs(1);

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
            Self::Codex => "ChatGPT and Codex",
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
}

impl Connection {
    fn has(&self, key: &str) -> bool {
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
    fn meets(&self, other: &Self) -> bool {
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
#[serde(default)]
struct Record {
    /// Of the app that wrote it.
    version: String,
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

/// When the latest changes were asked for, the oldest first.
#[derive(Default)]
struct Recent(VecDeque<Instant>);

impl Recent {
    /// Notes `count` more, or says how long to wait before they are possible.
    fn add(&mut self, count: usize, at_most: usize, now: Instant) -> Result<(), Duration> {
        self.0.retain(|at| now.duration_since(*at) < PACE);
        let over = (self.0.len() + count).saturating_sub(at_most);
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

    /// Gives connected agents this program's new place, if it was moved.
    pub fn mend(&self, folders: &connect::Folders, program: &std::path::Path) {
        let (agents, place) = {
            let state = self.0.lock();
            (state.record.agents.clone(), state.place.clone())
        };
        for (agent, connection) in agents {
            connect::mend(agent, folders, (program, &place), |key| connection.has(key));
        }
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
        let State {
            record,
            recent,
            recent_buttons,
            ..
        } = &mut *state;
        let mut changes = record.changes.iter().rev();
        let last = changes.find(|made| made.agent == agent && !made.undone);
        let last = last.map(|made| &made.what);
        let (count, buttons) = match (&ask, last) {
            (Ask::Undo, Some(What::Buttons(what))) => (what.buttons.len(), true),
            _ => ask.changes(),
        };
        let (recent, at_most) = match buttons {
            true => (recent_buttons, BUTTONS_AT_MOST),
            false => (recent, AT_MOST),
        };
        if let Err(wait) = recent.add(count, at_most, Instant::now()) {
            info!(agent = agent.name(), "An AI agent changes too much at once");
            let wait = wait.as_secs() + 1;
            return Err(if buttons {
                format!("Please wait {wait} seconds: only {at_most} buttons can be changed in a minute. Nothing was changed.")
            } else {
                format!("Please wait {wait} seconds: a change can make the person's screens go dark for a moment, so only {at_most} settings can be changed in a minute. Nothing was changed.")
            });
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
            asked: Instant::now(),
            reply,
        });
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
    pub(crate) fn note(&self, agent: Agent, what: What) -> u64 {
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

    /// The newest of the changes that stand of each thing: what they have set
    /// is how it should be. Of buttons every one.
    pub(crate) fn standing(&self) -> Vec<Made> {
        let state = self.0.lock();
        let changes = &state.record.changes;
        let newest = |(at, made): &(usize, &Made)| {
            let mut later = changes[at + 1..].iter().filter(|later| later.stands());
            made.stands()
                && (matches!(made.what, What::Buttons(_))
                    || !later.any(|later| later.what.meets(&made.what)))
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

    /// Someone else has changed these buttons since. `stands` says whether
    /// anything of a change is still as it was left.
    pub(crate) fn settle_buttons(&self, touched: &[u32], stands: impl Fn(&Rearranged) -> bool) {
        let mut state = self.0.lock();
        let mut news = false;
        for made in &mut state.record.changes {
            let standing = made.stands();
            let What::Buttons(what) = &mut made.what else {
                continue;
            };
            if !standing {
                continue;
            }
            for changed in &mut what.buttons {
                if !changed.settled && touched.contains(&changed.button) {
                    changed.settled = true;
                    news = true;
                }
            }
            if !stands(what) {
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
        let mut state = self.0.lock();
        if let Some(made) = state.record.changes.iter_mut().find(|made| made.id == id) {
            made.undone = true;
            state.save();
        }
    }
}

/// Whether the change `id` can be taken back: only the last one about its
/// thing that still stands, so that undoing goes backwards.
pub fn can_undo(changes: &[Made], id: u64) -> bool {
    let Some(made) = changes.iter().find(|made| made.id == id) else {
        return false;
    };
    let known = match made.what {
        What::Screen { kind, before, .. } => tools::can_be_set(kind, before),
        _ => true,
    };
    let mut later = changes.iter().filter(|other| other.id > id);
    made.stands() && known && !later.any(|other| other.stands() && other.what.meets(&made.what))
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

    fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let saved = serde_json::to_string_pretty(&self.record)
            .map_err(std::io::Error::other)
            .and_then(|text| replace_file(path, text.as_bytes()));
        self.unsaved = saved.is_err();
        if let Err(error) = saved {
            warn!(%error, "Could not save the record of AI agents");
        }
    }
}

/// Never leaves half a file, nor a second one. Who may read and write `path`
/// stays as it is; a new file is only this user's.
fn replace_file(path: &std::path::Path, text: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let started = Instant::now();
    loop {
        match replace_once(path, text) {
            Err(_) if cfg!(windows) && started.elapsed() < HELD_FOR => {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

fn replace_once(path: &std::path::Path, text: &[u8]) -> std::io::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, rights::NEEDED);
    let mut file = options.open(&new)?;
    let was_there = path.exists();
    let mut replace = || {
        if was_there {
            #[cfg(unix)]
            file.set_permissions(std::fs::metadata(path)?.permissions())?;
            #[cfg(windows)]
            rights::copy(path, &file)?;
        }
        std::io::Write::write_all(&mut file, text)?;
        std::fs::rename(&new, path)
    };
    let replaced = replace();
    // The other copy is the only one left if a file system lost the old one.
    if replaced.is_err() && (!was_there || path.exists()) {
        let _ = std::fs::remove_file(&new);
    }
    replaced
}

#[cfg(windows)]
mod rights {
    use std::os::windows::io::AsRawHandle;

    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LocalFree, GENERIC_WRITE, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        GetNamedSecurityInfoW, SetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        GetSecurityDescriptorControl, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        UNPROTECTED_DACL_SECURITY_INFORMATION,
    };
    use windows::Win32::Storage::FileSystem::{DELETE, READ_CONTROL, WRITE_DAC};

    /// While a file is open for deleting, no other program can open it in a
    /// way that keeps it from being moved or removed.
    pub const NEEDED: u32 = GENERIC_WRITE.0 | DELETE.0 | READ_CONTROL.0 | WRITE_DAC.0;

    /// Whoever may read and write `from` may do the same with `to`.
    pub fn copy(from: &std::path::Path, to: &std::fs::File) -> std::io::Result<()> {
        unsafe {
            let mut list = std::ptr::null_mut();
            let mut all = PSECURITY_DESCRIPTOR::default();
            GetNamedSecurityInfoW(
                &HSTRING::from(from),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut list),
                None,
                &mut all,
            )
            .ok()?;
            let (mut control, mut revision) = (0, 0);
            let copied =
                GetSecurityDescriptorControl(all, &mut control, &mut revision).and_then(|()| {
                    // Whether it also takes the folder's.
                    let folder = match control & SE_DACL_PROTECTED.0 {
                        0 => UNPROTECTED_DACL_SECURITY_INFORMATION,
                        _ => PROTECTED_DACL_SECURITY_INFORMATION,
                    };
                    let what = DACL_SECURITY_INFORMATION | folder;
                    let to = HANDLE(to.as_raw_handle());
                    let nobody = PSID::default();
                    SetSecurityInfo(to, SE_FILE_OBJECT, what, nobody, nobody, Some(list), None).ok()
                });
            let _ = LocalFree(HLOCAL(all.0));
            Ok(copied?)
        }
    }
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
