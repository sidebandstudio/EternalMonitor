//! Puts this program into an agent's own settings, and takes it out again.
//!
//! Most read a file, where only this program's entry is touched. Claude Code
//! keeps its settings itself, so its own command changes them, except for the
//! uninstaller, which never starts it. Where each looks, and what it reads
//! there, is in docs/ai-agents.md.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tracing::{info, warn};

use super::file::{self, New, HALF_WRITTEN};
use super::{bridge, Agent};
use crate::build_identity::DEVELOPER;

mod codex;
mod entry;

/// Both builds can share an agent's settings without replacing each other's entry.
pub(crate) const NAME: &str = if DEVELOPER {
    "eternalmonitor-dev"
} else {
    "eternalmonitor"
};
/// The name a Dev build gave its entry before it had one of its own: the
/// installed app's. See [`take_over`].
const LEGACY: Option<&str> = if DEVELOPER {
    Some("eternalmonitor")
} else {
    None
};
/// Suffixes for this build's first and most recent backup of the agent's file.
const BEFORE: [&str; 2] = if DEVELOPER {
    [".before-eternalmonitor-dev", ".before-eternalmonitor-dev-2"]
} else {
    [".before-eternalmonitor", ".before-eternalmonitor-2"]
};
/// How often a change begins again when the agent writes its file meanwhile.
const ROUNDS: usize = 10;
/// An empty file younger than this is one that is being written.
const YOUNG: Duration = Duration::from_secs(3);
const COMMAND_TAKES: Duration = Duration::from_secs(20);

/// Where this user's programs keep their settings.
#[derive(Debug, Clone, Default)]
pub struct Folders {
    pub home: PathBuf,
    /// `%APPDATA%`, or `~/Library/Application Support`.
    pub settings: PathBuf,
    /// `%LOCALAPPDATA%`, only on Windows.
    pub local: Option<PathBuf>,
    /// Where commands are looked for.
    pub path: Vec<PathBuf>,
    /// Folders that someone moved, as the agents themselves find them.
    pub codex: Option<PathBuf>,
    pub copilot: Option<PathBuf>,
    pub gemini_home: Option<PathBuf>,
    pub claude_code: Option<PathBuf>,
}

impl Folders {
    pub fn of_this_user() -> Option<Self> {
        Self::from(|name| std::env::var_os(name))
    }

    /// `var` has the environment.
    fn from(var: impl Fn(&str) -> Option<OsString>) -> Option<Self> {
        let folder = |name| var(name).map(PathBuf::from);
        let moved = |name| folder(name).filter(|folder| folder.is_absolute());
        let home = folder(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
        let path = var("PATH").unwrap_or_default();
        Some(Self {
            settings: if cfg!(windows) {
                folder("APPDATA")?
            } else {
                home.join("Library/Application Support")
            },
            local: folder("LOCALAPPDATA").filter(|_| cfg!(windows)),
            path: std::env::split_paths(&path)
                .filter(|folder| folder.is_absolute())
                .collect(),
            codex: moved("CODEX_HOME"),
            copilot: moved("COPILOT_HOME"),
            gemini_home: moved("GEMINI_CLI_HOME"),
            claude_code: moved("CLAUDE_CONFIG_DIR"),
            home,
        })
    }

    /// Claude's settings folders. The one from the Microsoft Store has its
    /// own, and both can be there after a change from one to the other.
    fn claude(&self) -> Vec<PathBuf> {
        let packages = self.local.as_ref().map(|local| local.join("Packages"));
        let store = packages
            .and_then(|packages| std::fs::read_dir(packages).ok())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|package| package.file_name().to_string_lossy().starts_with("Claude_"))
            .map(|package| package.path().join("LocalCache/Roaming/Claude"));
        std::iter::once(self.settings.join("Claude"))
            .chain(store)
            .filter(|folder| folder.is_dir())
            .collect()
    }

    /// The command `name` that a terminal starts.
    fn command(&self, name: &str) -> Option<PathBuf> {
        let names = match cfg!(windows) {
            true => vec![format!("{name}.exe"), format!("{name}.cmd")],
            false => vec![name.to_owned()],
        };
        let usual = [self.home.join(".local/bin"), self.settings.join("npm")];
        let others = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
        usual
            .iter()
            .chain(&self.path)
            .chain(others.iter().filter(|_| cfg!(unix)))
            .flat_map(|folder| names.iter().map(|name| folder.join(name)))
            .find(|command| command.is_file())
    }

    /// The settings files of `agent`, there or to be made. None if it isn't on
    /// this computer, or keeps its settings itself.
    fn files(&self, agent: Agent) -> Vec<PathBuf> {
        let in_home = |folder: &str| self.home.join(folder);
        let there = |folder: &PathBuf| folder.is_dir();
        let file = match agent {
            Agent::Claude => {
                let folders = self.claude().into_iter();
                return folders
                    .map(|folder| folder.join("claude_desktop_config.json"))
                    .collect();
            }
            Agent::ClaudeCode | Agent::Other => None,
            // ChatGPT's app reads the same file.
            Agent::Codex => {
                let folder = self.codex.clone().unwrap_or_else(|| in_home(".codex"));
                Some(folder)
                    .filter(there)
                    .map(|folder| folder.join("config.toml"))
            }
            Agent::Cursor => Some(in_home(".cursor"))
                .filter(there)
                .map(|folder| folder.join("mcp.json")),
            // Copilot makes its folder when it is used first.
            Agent::VsCode => {
                let folder = self.copilot.clone().unwrap_or_else(|| in_home(".copilot"));
                (there(&folder) || there(&in_home(".vscode")))
                    .then(|| folder.join("mcp-config.json"))
            }
            // Antigravity has the same folder.
            Agent::GeminiCli => {
                let home = self.gemini_home.as_ref().unwrap_or(&self.home);
                let file = home.join(".gemini/settings.json");
                (file.is_file() || self.command("gemini").is_some()).then_some(file)
            }
            Agent::Antigravity => {
                let own = ["config", "antigravity", "antigravity-cli"];
                let folder = in_home(".gemini");
                own.iter()
                    .any(|own| there(&folder.join(own)))
                    .then(|| folder.join("config/mcp_config.json"))
            }
        };
        file.into_iter().collect()
    }

    /// Whether `agent` is on this computer.
    pub fn has(&self, agent: Agent) -> bool {
        match agent {
            Agent::ClaudeCode => self.command("claude").is_some(),
            _ => !self.files(agent).is_empty(),
        }
    }
}

/// Where [`add`] wrote an agent's entry. The app's record keeps it, so that
/// the uninstaller looks there, also when it was started with other folders in
/// its environment (another `CODEX_HOME`, say).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Written {
    /// Its settings files. For Claude Code the one its command writes.
    #[serde(default)]
    pub files: Vec<PathBuf>,
    /// `CLAUDE_CONFIG_DIR`, as Claude Code's command had it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_code: Option<PathBuf>,
    /// The entry in each of the files as this app left it, without its key:
    /// only that is the uninstaller's to take out. Null where it isn't all
    /// this app's. Empty before a version that noted it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<Value>,
    /// What a later version notes of it, kept as it was. Then this version
    /// can't tell what it means, and takes nothing out.
    #[serde(flatten)]
    pub(crate) rest: Map<String, Value>,
}

impl Written {
    /// Where [`add`] has just written `agent`'s entry, and how it is there.
    pub fn of(agent: Agent, folders: &Folders, place: &str) -> Self {
        let (files, claude_code) = match agent {
            Agent::ClaudeCode => (vec![claude_code_file(folders)], folders.claude_code.clone()),
            Agent::Other => return Self::default(),
            _ => (folders.files(agent), None),
        };
        let made = |file: &PathBuf| {
            let text = file::read(file)
                .ok()
                .flatten()
                .and_then(|text| String::from_utf8(text).ok());
            let entry = text.and_then(|text| whole(agent, &text));
            // Claude Code's command wrote all of it anew. Elsewhere what was
            // there before stays in it, and that is the person's.
            let own = entry.filter(|entry| as_made(agent, entry, place));
            own.map_or(Value::Null, |entry| unkeyed(&entry))
        };
        Self {
            entries: files.iter().map(made).collect(),
            files,
            claude_code,
            rest: Map::new(),
        }
    }

    /// Whether these are files `agent` reads, named as it names them, and
    /// on Unix this user's. The record is a file anybody could have changed.
    fn are_its(&self, agent: Agent) -> bool {
        let ends: &[&str] = match agent {
            Agent::Claude => &["Claude", "claude_desktop_config.json"],
            Agent::ClaudeCode => &[".claude.json"],
            Agent::Codex => &["config.toml"],
            Agent::Cursor => &[".cursor", "mcp.json"],
            Agent::VsCode => &["mcp-config.json"],
            Agent::GeminiCli => &[".gemini", "settings.json"],
            Agent::Antigravity => &[".gemini", "config", "mcp_config.json"],
            Agent::Other => return false,
        };
        let plain = |path: &Path| {
            path.is_absolute()
                && (path.components()).all(|part| {
                    matches!(
                        part,
                        Component::Prefix(_) | Component::RootDir | Component::Normal(_)
                    )
                })
        };
        let named =
            |file: &PathBuf| plain(file) && file.ends_with(ends.iter().collect::<PathBuf>());
        let claude_code = match (agent, &self.claude_code) {
            (Agent::ClaudeCode, Some(dir)) => self.files == [dir.join(".claude.json")],
            (_, dir) => dir.is_none(),
        };
        let files = &self.files;
        let entries = self.entries.is_empty() || self.entries.len() == files.len();
        !files.is_empty()
            && claude_code
            && entries
            && self.rest.is_empty()
            && files.iter().all(named)
            && files.iter().all(|f| own(f))
    }
}

/// Whether nobody but this user has made `file`, where it leads. One that
/// isn't there is nobody's.
fn own(file: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: it only reads who this process is.
        let me = unsafe { libc::geteuid() };
        match std::fs::metadata(file) {
            Ok(there) => there.uid() == me,
            Err(error) => error.kind() == ErrorKind::NotFound,
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        true
    }
}

/// What the agent starts.
#[derive(Clone)]
pub struct Helper {
    pub program: PathBuf,
    pub place: String,
    pub key: String,
}

impl Helper {
    fn entry(&self, agent: Agent) -> Value {
        let mut entry = json!({
            "command": self.program.to_string_lossy(),
            "args": [bridge::ARG, self.place],
            "env": {bridge::KEY: self.key},
        });
        if matches!(agent, Agent::Cursor | Agent::VsCode) {
            entry["type"] = "stdio".into();
        }
        if agent == Agent::VsCode {
            entry["tools"] = json!(["*"]);
        }
        entry
    }

    /// For Claude Code, after `claude`.
    fn command(&self) -> Vec<String> {
        let key = format!("{}={}", bridge::KEY, self.key);
        let program = self.program.to_string_lossy();
        [
            "mcp",
            "add",
            NAME,
            "--scope",
            "user",
            "--env",
            &key,
            "--",
            &program,
            bridge::ARG,
            &self.place,
        ]
        .map(str::to_owned)
        .into()
    }

    /// The same as one line for a terminal: PowerShell, the old command window
    /// or a Mac's. A path is the only part that can hold a space, and
    /// PowerShell takes away a bare `--` when `claude` is a script, as npm
    /// installs it.
    pub fn line(&self) -> String {
        let program = self.program.to_string_lossy();
        let args = self.command().into_iter().map(|arg| {
            if arg == program || arg == "--" {
                format!("\"{arg}\"")
            } else {
                arg
            }
        });
        std::iter::once("claude".to_owned())
            .chain(args)
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// For an agent this program doesn't know: the command it has to start, and
    /// what has to be in its environment.
    pub fn two_lines(&self) -> String {
        let program = self.program.to_string_lossy();
        let (arg, place) = (bridge::ARG, &self.place);
        format!("\"{program}\" {arg} {place}\n{}={}", bridge::KEY, self.key)
    }
}

/// Why an agent's settings weren't changed.
#[derive(Debug, PartialEq, Eq)]
pub enum Failed {
    /// Its file may not be written, and stays as it is.
    ReadOnly,
    /// Its file isn't as expected, and stays as it is. The reason is for the
    /// log.
    Unreadable(String),
    /// Its file is a link to a place that isn't there now.
    Unreachable,
    /// Another program holds its file, or writes it again and again.
    Busy,
    /// There is no room for a copy of its file, say. Nothing was changed.
    NoCopy(String),
    /// The reason is for the log.
    Other(String),
}

impl<T: std::fmt::Display> From<T> for Failed {
    fn from(why: T) -> Self {
        Self::Other(why.to_string())
    }
}

pub fn add(agent: Agent, folders: &Folders, helper: &Helper) -> Result<(), Failed> {
    match agent {
        Agent::ClaudeCode => {
            let claude = folders.command("claude").ok_or("no claude command")?;
            // It refuses a name it has.
            let _ = run(&claude, &folders.home, &removal());
            Ok(run(&claude, &folders.home, &helper.command())?)
        }
        Agent::Other => Ok(()),
        _ => add_to_files(agent, folders, helper),
    }
}

/// Fine, too, if this program isn't there any more, or the agent itself.
pub fn remove(agent: Agent, folders: &Folders) -> Result<(), Failed> {
    match agent {
        Agent::ClaudeCode => {
            let claude = folders.command("claude");
            let removed = claude
                .ok_or("no claude command".to_owned())
                .and_then(|claude| run(&claude, &folders.home, &removal()));
            match removed {
                Err(why) if in_claude_code(folders) => Err(why.into()),
                _ => Ok(()),
            }
        }
        // Nobody knows where its settings are.
        Agent::Other => Ok(()),
        _ => {
            let files = folders.files(agent).into_iter();
            // Whatever comes of one: an entry that stays is worth nothing.
            let gone: Vec<_> = files
                .map(|file| {
                    let file = Settings::at(agent, file, &folders.home)?;
                    file.change(|text| changed(agent, text, None))?;
                    file.tidy();
                    Ok(())
                })
                .collect();
            gone.into_iter().collect()
        }
    }
}

/// For the uninstaller: takes this installation's entry out of `agent`'s
/// settings, where `written` says it went. For a record of an older version,
/// that only noted the key, where the agent looks by default in this home:
/// the environment of the uninstaller says nothing of where the app wrote.
///
/// Only an entry with a key that is `ours`, that starts `program` and that is
/// as the app left it goes. One with neither key nor program is somebody
/// else's, another copy's say, and stays. Ok when this installation's entry is
/// no longer there. An error when it is, or when nobody can tell: then it is
/// for the person to look at. No program is started, also not Claude Code's
/// command: its file is changed as the others are.
///
/// A Dev build also takes out what an older one wrote under the installed
/// app's name ([`LEGACY`]), where it is, without naming it first: only where
/// the record notes it as the app left it, and it starts `program` with
/// `place`. The installed app's own entry stays, and one that may be this
/// installation's but isn't proven so leaves the record as it is.
pub fn remove_ours(
    agent: Agent,
    folders: &Folders,
    written: Option<&Written>,
    installed: (&Path, &str),
    ours: impl Fn(&str) -> bool,
) -> Result<(), Failed> {
    remove_from(agent, folders, written, installed, ours, LEGACY)
}

/// The same, where an older build of this one wrote `older`.
fn remove_from(
    agent: Agent,
    folders: &Folders,
    written: Option<&Written>,
    (program, place): (&Path, &str),
    ours: impl Fn(&str) -> bool,
    older: Option<&str>,
) -> Result<(), Failed> {
    let unclear = |why: &str| Err(Failed::Other(why.into()));
    let usual = Folders {
        codex: None,
        copilot: None,
        gemini_home: None,
        claude_code: None,
        ..folders.clone()
    };
    let (files, entries) = match written {
        Some(written) if written.are_its(agent) => (written.files.clone(), &written.entries[..]),
        Some(_) => return unclear("not the agent's files"),
        None if agent == Agent::ClaudeCode => (vec![claude_code_file(&usual)], &[][..]),
        None => (usual.files(agent), &[][..]),
    };
    if files.is_empty() {
        return unclear("nobody knows where its entry is");
    }
    let names: Vec<&str> = std::iter::once(NAME).chain(older).collect();
    let installed = (program, place);
    let found = |text: &str, name: &str, made: Option<&Value>| match name == NAME {
        true => found_named(agent, text, name, installed, &ours, made),
        false => found_older(agent, text, name, installed, &ours, made),
    };
    let is = |file: &Path, made: Option<&Value>| match file::read(file) {
        Ok(None) if file.is_symlink() => vec![Found::Unclear],
        Ok(None) => vec![Found::Nothing],
        Ok(Some(text)) => std::str::from_utf8(&text).map_or(vec![Found::Unclear], |text| {
            names.iter().map(|name| found(text, name, made)).collect()
        }),
        Err(_) => vec![Found::Unclear],
    };
    let gone: Vec<_> = files
        .into_iter()
        .enumerate()
        .map(|(at, file)| -> Result<(), Failed> {
            let made = entries.get(at);
            let there = is(&file, made);
            // An older record doesn't say where we wrote the entry. Finding
            // it under one of the names proves the file for both names.
            if written.is_none() && !there.contains(&Found::Ours) {
                return unclear("not proven");
            }
            if there.contains(&Found::Ours) {
                let settings = Settings::at(agent, file.clone(), &folders.home)?;
                // Only what is still ours when it is written.
                settings.change(|text| {
                    let mut new: Option<String> = None;
                    for (name, was) in names.iter().zip(&there) {
                        let now = new.as_deref().unwrap_or(text);
                        match (was, found(now, name, made)) {
                            (Found::Ours, Found::Ours) => {
                                new = removed_named(agent, now, name)?.or(new);
                            }
                            (Found::Ours, Found::Unclear) => {
                                return Err("it changed meanwhile".into());
                            }
                            _ => {}
                        }
                    }
                    Ok(new)
                })?;
                settings.tidy();
            }
            // Recheck both names after a write, including any concurrent edit.
            if is(&file, made)
                .iter()
                .all(|found| matches!(found, Found::Nothing | Found::Theirs))
            {
                Ok(())
            } else {
                unclear("not proven")
            }
        })
        .collect();
    gone.into_iter().collect()
}

/// What a settings file has of this installation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// No entry of this program's name.
    Nothing,
    /// This installation's: its key, it starts this program, and it is as the
    /// app left it.
    Ours,
    /// One with this program's name, but with another key and another
    /// program.
    Theirs,
    /// Ours with a change someone made, or a file nobody can read.
    Unclear,
}

/// What the entry called `name` is. `made` is the entry as the app left it,
/// without its key. None for a record that didn't note it: then only an entry
/// with nothing but what the app writes is ours. Ours only if it can be taken
/// out.
fn found_named(
    agent: Agent,
    text: &str,
    name: &str,
    (program, place): (&Path, &str),
    ours: impl Fn(&str) -> bool,
    made: Option<&Value>,
) -> Found {
    if removed_named(agent, text, name).is_err() {
        return Found::Unclear;
    }
    let Some(entry) = whole_named(agent, text, name) else {
        return Found::Nothing;
    };
    let key = entry["env"][bridge::KEY].as_str().is_some_and(ours);
    let command = entry["command"].as_str();
    let command = command.is_some_and(|command| same(Path::new(command), program));
    let as_left = match made {
        Some(made) => !made.is_null() && *made == unkeyed(&entry),
        None => as_made(agent, &entry, place),
    };
    match (key, command) {
        (true, true) if as_left => Found::Ours,
        (false, false) => Found::Theirs,
        _ => Found::Unclear,
    }
}

/// The same of the entry `name` an older Dev build wrote: ours only where the
/// record notes it as the app left it, and it starts this program with
/// `place`. A record without the entry proves nothing.
fn found_older(
    agent: Agent,
    text: &str,
    name: &str,
    (program, place): (&Path, &str),
    ours: impl Fn(&str) -> bool,
    made: Option<&Value>,
) -> Found {
    let made = made.unwrap_or(&Value::Null);
    let found = found_named(agent, text, name, (program, place), ours, Some(made));
    let here = |entry: Value| as_made(agent, &entry, place);
    match found {
        Found::Ours if !whole_named(agent, text, name).is_some_and(here) => Found::Unclear,
        found => found,
    }
}

/// `text` without the entry called `name`. None when there is none.
fn removed_named(agent: Agent, text: &str, name: &str) -> Result<Option<String>, String> {
    match agent {
        Agent::Codex => codex::removed(text, name),
        _ => entry::removed(text, name, comments(agent)),
    }
}

/// This program's entry in the settings `text`, all of it. For Codex
/// [`entry_of`] has only what this app reads of it.
fn whole(agent: Agent, text: &str) -> Option<Value> {
    whole_named(agent, text, NAME)
}

/// The same of the entry called `name`.
fn whole_named(agent: Agent, text: &str, name: &str) -> Option<Value> {
    if agent != Agent::Codex {
        return entry::named(text, name, comments(agent));
    }
    let settings = toml_edit::Document::parse(text).ok()?;
    // codex::SERVERS
    let entry = settings.get("mcp_servers")?.as_table_like()?.get(name)?;
    Some(json_of(entry))
}

/// The TOML `item` as JSON. Null for what JSON doesn't have, a date say.
fn json_of(item: &toml_edit::Item) -> Value {
    use toml_edit::Value as Toml;
    if let Some(table) = item.as_table_like() {
        let members = table.iter().map(|(name, item)| (name, json_of(item)));
        return members.collect();
    }
    match item.as_value() {
        Some(Toml::String(text)) => text.value().as_str().into(),
        Some(Toml::Integer(number)) => (*number.value()).into(),
        Some(Toml::Float(number)) => json!(*number.value()),
        Some(Toml::Boolean(yes)) => (*yes.value()).into(),
        Some(Toml::Array(array)) => array
            .iter()
            .map(|value| json_of(&toml_edit::Item::Value(value.clone())))
            .collect(),
        _ => Value::Null,
    }
}

/// Whether `entry` has nothing but what this app writes, or Claude Code's
/// command for it: what someone added stays theirs.
fn as_made(agent: Agent, entry: &Value, place: &str) -> bool {
    let Some(command) = entry["command"].as_str() else {
        return false;
    };
    let helper = Helper {
        program: command.into(),
        place: place.into(),
        key: String::new(),
    };
    let mut expected = helper.entry(agent);
    if agent == Agent::ClaudeCode {
        expected["type"] = "stdio".into();
    }
    unkeyed(&expected) == unkeyed(entry)
}

/// `entry` without its key, as the app's record keeps it.
fn unkeyed(entry: &Value) -> Value {
    let mut entry = entry.clone();
    let env = entry.get_mut("env");
    if let Some(key) = env.and_then(|env| env.get_mut(bridge::KEY)) {
        *key = Value::Null;
    }
    entry
}

/// Whether `command` is `program`, also by another name.
fn same(command: &Path, program: &Path) -> bool {
    let named = command == program
        || cfg!(windows)
            && command
                .as_os_str()
                .eq_ignore_ascii_case(program.as_os_str());
    let real = |path| std::fs::canonicalize(path).ok();
    named || real(command).is_some_and(|command| Some(command) == real(program))
}

/// Where Claude Code keeps what its command adds for this user.
fn claude_code_file(folders: &Folders) -> PathBuf {
    let folder = folders.claude_code.as_ref().unwrap_or(&folders.home);
    folder.join(".claude.json")
}

/// Whether this program is in Claude Code's settings, or could be: its command
/// says the same when it finds nothing and when it can't do it.
fn in_claude_code(folders: &Folders) -> bool {
    let agent = Agent::ClaudeCode;
    let file = claude_code_file(folders);
    match file::read(&file) {
        Ok(None) => file.is_symlink(),
        Ok(Some(text)) => !std::str::from_utf8(&text).is_ok_and(|text| {
            changed(agent, text, None).is_ok() && entry_of(agent, text).is_none()
        }),
        Err(_) => true,
    }
}

/// All of the agent's files have the entry then, or none.
fn add_to_files(agent: Agent, folders: &Folders, helper: &Helper) -> Result<(), Failed> {
    let mut done = Vec::new();
    let files = folders.files(agent);
    if files.is_empty() {
        return Err("no settings folder of this agent".into());
    }
    let added = files.into_iter().try_for_each(|file| {
        let file = Settings::at(agent, file, &folders.home)?;
        match file.change(|text| changed(agent, text, Some(helper))) {
            Ok(was) => done.extend(was.map(|was| (file, was))),
            Err(why) => return Err(why),
        }
        Ok(())
    });
    if added.is_err() {
        for (file, was) in done {
            file.back_to(&was);
        }
    }
    added
}

/// Where this program isn't any more in `agent`'s settings, it gets its new
/// place. `ours` says whether a key is the one the agent got. A program that is
/// still where an entry says is left there: it can be another copy.
///
/// `written` is what the record notes of the entries. What it gives back is
/// that with the new place, for an entry that was as the app left it, so that
/// the uninstaller still knows it as this app's. None when nothing in it
/// changes. An entry someone changed stays theirs, there as in the record.
pub(super) fn mend(
    agent: Agent,
    folders: &Folders,
    written: Option<&Written>,
    (program, place): (&Path, &str),
    ours: impl Fn(&str) -> bool,
) -> Option<Written> {
    let mut noted = written.filter(|written| written.are_its(agent)).cloned();
    let mut renewed = false;
    let mended = |text: &str| {
        let entry = entry_of(agent, text).unwrap_or_default();
        let (Some(command), Some(key)) = (
            entry["command"].as_str(),
            entry["env"][bridge::KEY].as_str(),
        ) else {
            return Ok(None);
        };
        if same(Path::new(command), program) || !certainly_gone(Path::new(command)) || !ours(key) {
            return Ok(None);
        }
        let helper = Helper {
            program: program.into(),
            place: place.into(),
            key: key.into(),
        };
        changed(agent, text, Some(&helper))
    };
    for path in folders.files(agent) {
        // A copy in another profile may have the same key. Only repair
        // a recorded connection where we can also update its record.
        if written.is_some() && !noted.as_ref().is_some_and(|n| n.files.contains(&path)) {
            continue;
        }
        let file = Settings::at(agent, path.clone(), &folders.home);
        match file.and_then(|file| file.change(mended)) {
            Ok(None) => {}
            Ok(Some(was)) => {
                info!(agent = agent.name(), "The AI agent has the new place");
                let made = noted.as_mut().and_then(|noted| {
                    let at = noted.files.iter().position(|file| *file == path)?;
                    noted.entries.get_mut(at)
                });
                if let Some(made) = made {
                    if let Some(now) = as_mended(agent, &was, made, (program, place)) {
                        *made = now;
                        renewed = true;
                    }
                }
            }
            Err(error) => warn!(
                agent = agent.name(),
                ?error,
                "The AI agent can have the old place"
            ),
        }
    }
    noted.filter(|_| renewed)
}

/// What the record notes of an entry that [`mend`] changed as `was` says,
/// without its key. None unless the record had it as it was before, and the
/// change is only the program and its place.
fn as_mended(
    agent: Agent,
    was: &Was,
    made: &Value,
    (program, place): (&Path, &str),
) -> Option<Value> {
    let entry = |text: &[u8]| whole(agent, std::str::from_utf8(text).ok()?);
    let before = entry(was.before.as_deref()?)?;
    let after = entry(&was.after)?;
    if made.is_null() || unkeyed(&before) != *made {
        return None;
    }
    let expected = moved_to(made, (program, place));
    (unkeyed(&after) == expected).then_some(expected)
}

/// The entry `made` notes, as the app gives it a new program and place.
fn moved_to(made: &Value, (program, place): (&Path, &str)) -> Value {
    let mut moved = made.clone();
    moved["command"] = program.to_string_lossy().into();
    moved["args"] = json!([bridge::ARG, place]);
    moved
}

/// Whether there is nothing at `program`, for certain: no file, no link, and
/// not a place that can't be reached now.
fn certainly_gone(program: &Path) -> bool {
    let missing = std::fs::symlink_metadata(program);
    program.is_absolute() && missing.is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

/// Whether the entry the record notes as `made` was this app's when it was
/// at another program that is gone now: its channel was the one `was_at`
/// gives that program. Never one of a program that is still there, another
/// copy's say, or of this one.
fn of_a_program_gone(
    agent: Agent,
    made: &Value,
    program: &Path,
    was_at: &dyn Fn(&Path) -> Option<String>,
) -> bool {
    let Some(old) = made["command"].as_str().map(Path::new) else {
        return false;
    };
    let channel = || was_at(old).is_some_and(|place| as_made(agent, made, &place));
    !made.is_null() && !same(old, program) && certainly_gone(old) && channel()
}

/// The files of the record that `agent` reads with the profile the app has
/// now. Those of another profile stay.
fn of_this_profile(agent: Agent, folders: &Folders, written: &Written) -> Vec<PathBuf> {
    match agent {
        Agent::ClaudeCode if written.claude_code == folders.claude_code => {
            vec![claude_code_file(folders)]
        }
        Agent::ClaudeCode | Agent::Other => Vec::new(),
        _ => folders.files(agent),
    }
}

/// Follow a single profile file when it moved with its registration.
/// The first location must be gone, and the new file must hold the exact
/// recorded entry and key, or the verified result of a prior repair.
/// A copy, an edited command or an ambiguous choice stays where it is.
fn moved_profile(
    agent: Agent,
    written: &Written,
    now: &[PathBuf],
    (program, place): (&Path, &str),
    was_at: &dyn Fn(&Path) -> Option<String>,
    ours: &dyn Fn(&str) -> bool,
) -> Option<Written> {
    let ([before], [after], [made]) = (&written.files[..], now, &written.entries[..]) else {
        return None;
    };
    if before == after || made.is_null() || !certainly_gone(before) {
        return None;
    }
    let mut moved = written.clone();
    moved.files[0] = after.clone();
    if !moved.are_its(agent) || !std::fs::symlink_metadata(after).ok()?.is_file() {
        return None;
    }
    let bytes = file::look(after).ok()??;
    let text = std::str::from_utf8(&bytes).ok()?;
    let gone = of_a_program_gone(agent, made, program, was_at);
    for name in std::iter::once(NAME).chain(LEGACY) {
        removed_named(agent, text, name).ok()?;
        let Some(entry) = whole_named(agent, text, name) else {
            continue;
        };
        if !entry["env"][bridge::KEY].as_str().is_some_and(ours) {
            continue;
        }
        let here = entry["command"]
            .as_str()
            .is_some_and(|s| same(Path::new(s), program))
            && as_made(agent, &entry, place);
        let left = unkeyed(&entry);
        if (here || gone) && left == *made {
            return Some(moved);
        }
        if name == NAME && here && gone && left == moved_to(made, (program, place)) {
            moved.entries[0] = left;
            return Some(moved);
        }
    }
    None
}

/// The app gave an entry its new place ([`mend`], [`take_over`]), and the
/// record of that couldn't be saved. The entry is then just as the app made
/// it, of this program, and the record still notes it as it was. What it gives
/// back notes the entry as it is, for the uninstaller; None when nothing in
/// the record changes. Only where all of this holds: the file is one the
/// record notes, of this profile; the entry has the key of `ours`, starts
/// `program` with `place`, and is what the noted one becomes with them; the
/// program it noted is gone, and its channel was that program's.
pub(super) fn reconcile(
    agent: Agent,
    folders: &Folders,
    written: Option<&Written>,
    (program, place): (&Path, &str),
    was_at: &dyn Fn(&Path) -> Option<String>,
    ours: impl Fn(&str) -> bool,
) -> Option<Written> {
    let written =
        written.filter(|written| written.are_its(agent) && !written.entries.is_empty())?;
    let now = of_this_profile(agent, folders, written);
    if let Some(moved) = moved_profile(agent, written, &now, (program, place), was_at, &ours) {
        return Some(moved);
    }
    let mut noted = written.clone();
    let mut renewed = false;
    for (file, made) in noted.files.iter().zip(&mut noted.entries) {
        if !now.contains(file) || !of_a_program_gone(agent, made, program, was_at) {
            continue;
        }
        let there = file::look(file).ok().flatten();
        let text = there
            .as_deref()
            .and_then(|text| std::str::from_utf8(text).ok());
        let Some(entry) = text.and_then(|text| whole(agent, text)) else {
            continue;
        };
        let key = entry["env"][bridge::KEY].as_str().is_some_and(&ours);
        let command = entry["command"].as_str();
        let command = command.is_some_and(|command| same(Path::new(command), program));
        let expected = moved_to(made, (program, place));
        if key && command && as_made(agent, &entry, place) && unkeyed(&entry) == expected {
            info!(
                agent = agent.name(),
                "The record has the AI agent's new place"
            );
            *made = expected;
            renewed = true;
        }
    }
    renewed.then_some(noted)
}

/// A Dev build before this one called its entry as the installed app does
/// ([`LEGACY`]). Such an entry gets this build's name, where it is proven to be
/// this installation's, and the installed app's entry is never touched. Nothing
/// in a build that isn't a Dev build. What it gives back is as [`mend`] gives
/// it.
pub(super) fn take_over(
    agent: Agent,
    folders: &Folders,
    written: Option<&Written>,
    installed: (&Path, &str),
    was_at: &dyn Fn(&Path) -> Option<String>,
    ours: impl Fn(&str) -> bool,
) -> Option<Written> {
    let legacy = LEGACY?;
    take_over_from(agent, folders, written, installed, was_at, ours, legacy).1
}

/// Gives the entry `from` this program's name, only where all of this says it
/// is this installation's: the file is one the record notes, of the profile
/// the app has now; the entry has the key of `ours` and is as the app left it
/// there; it starts `program` with `place`, or a program that is gone with
/// the channel `was_at` gives that one ([`of_a_program_gone`]). Then it also
/// gets this program and place, as [`mend`] does it. Not if this program has
/// an entry there already. Only the entry changes, each file for itself, and no
/// copy is made: the file was never without this program. How many files
/// changed, and the record with the new place, if one was given.
fn take_over_from(
    agent: Agent,
    folders: &Folders,
    written: Option<&Written>,
    (program, place): (&Path, &str),
    was_at: &dyn Fn(&Path) -> Option<String>,
    ours: impl Fn(&str) -> bool,
    from: &str,
) -> (usize, Option<Written>) {
    let noted = written.filter(|written| written.are_its(agent) && !written.entries.is_empty());
    let Some(written) = noted else {
        return (0, None);
    };
    let now = of_this_profile(agent, folders, written);
    let mut renamed = 0;
    let mut record = written.clone();
    let mut renewed = false;
    for (file, made) in record.files.iter().zip(&mut record.entries) {
        if made.is_null() || !now.contains(file) {
            continue;
        }
        let gone = of_a_program_gone(agent, made, program, was_at);
        // Its key, if it is ours as it was left, and whether it moves.
        let is_ours = |text: &str| -> Option<(String, bool)> {
            let entry = whole_named(agent, text, from)?;
            let key = entry["env"][bridge::KEY]
                .as_str()
                .filter(|&key| ours(key))?;
            let command = entry["command"].as_str()?;
            let here = same(Path::new(command), program) && as_made(agent, &entry, place);
            let left = unkeyed(&entry) == *made;
            (left && (here || gone)).then(|| (key.to_owned(), !here))
        };
        let make = |text: &str| -> Result<Option<String>, String> {
            let Some((key, moves)) = is_ours(text) else {
                return Ok(None);
            };
            let Some(named) = renamed_in(agent, text, from)? else {
                return Ok(None);
            };
            if !moves {
                return Ok(Some(named));
            }
            let helper = Helper {
                program: program.into(),
                place: place.into(),
                key,
            };
            Ok(Some(
                changed(agent, &named, Some(&helper))?.unwrap_or(named),
            ))
        };
        let there = file::look(file).ok().flatten();
        let text = there
            .as_deref()
            .and_then(|text| std::str::from_utf8(text).ok());
        match text.map(&make) {
            None | Some(Ok(None)) => continue,
            Some(Err(why)) => {
                warn!(agent = agent.name(), %why, "An older entry of this app stays");
                continue;
            }
            Some(Ok(Some(_))) => {}
        }
        // Only if it is still ours when it is written.
        let settings = Settings::at(agent, file.clone(), &folders.home);
        match settings.and_then(|settings| settings.change_alone(make)) {
            Ok(None) => {}
            Ok(Some(was)) => {
                info!(
                    agent = agent.name(),
                    "An older entry of this app has its name"
                );
                renamed += 1;
                let after = std::str::from_utf8(&was.after).ok();
                let after = after.and_then(|after| whole(agent, after));
                let moved = moved_to(made, (program, place));
                if after.is_some_and(|after| unkeyed(&after) == moved) && moved != *made {
                    *made = moved;
                    renewed = true;
                }
            }
            Err(error) => warn!(
                agent = agent.name(),
                ?error,
                "An older entry of this app stays"
            ),
        }
    }
    (renamed, renewed.then_some(record))
}

/// The settings `text` with the entry `from` called as this program's.
fn renamed_in(agent: Agent, text: &str, from: &str) -> Result<Option<String>, String> {
    match agent {
        Agent::Codex => codex::renamed(text, from),
        _ => entry::renamed(text, from, comments(agent)),
    }
}

/// Whether the entry with the key of `ours` is gone from the agent's settings,
/// though it was there. False where this program can't tell.
pub(super) fn is_gone(agent: Agent, folders: &Folders, ours: impl Fn(&str) -> bool) -> bool {
    let without = |file: &PathBuf| match file::look(file) {
        Ok(None) => !file.is_symlink(),
        Ok(Some(text)) => std::str::from_utf8(&text).is_ok_and(|text| {
            let entry = entry_of(agent, text).unwrap_or_default();
            changed(agent, text, None).is_ok()
                && !entry["env"][bridge::KEY].as_str().is_some_and(&ours)
        }),
        Err(_) => false,
    };
    let files = folders.files(agent);
    !files.is_empty() && files.iter().all(without)
}

fn removal() -> Vec<String> {
    ["mcp", "remove", NAME, "--scope", "user"]
        .map(str::to_owned)
        .into()
}

/// Whether `agent` reads a file with comments in it. The others read none, or
/// don't say.
fn comments(agent: Agent) -> bool {
    agent == Agent::GeminiCli
}

/// The settings `text` with the entry of `helper`, or without one. `None` when
/// nothing changes.
fn changed(agent: Agent, text: &str, helper: Option<&Helper>) -> Result<Option<String>, String> {
    match agent {
        Agent::Codex => codex::changed(text, helper),
        _ => {
            let entry = helper.map(|helper| helper.entry(agent));
            entry::changed(text, entry.as_ref(), comments(agent))
        }
    }
}

/// This program's entry in the settings `text`.
fn entry_of(agent: Agent, text: &str) -> Option<Value> {
    match agent {
        Agent::Codex => codex::of(text),
        _ => entry::of(text, comments(agent)),
    }
}

/// One settings file of an agent, which writes it whenever it likes.
struct Settings {
    agent: Agent,
    /// Behind any links, which stay links.
    file: PathBuf,
    /// Where it is kept as it was: the first is never written over.
    copies: [PathBuf; 2],
}

/// What a change has made of a file.
struct Was {
    before: Option<Vec<u8>>,
    after: Vec<u8>,
    copies: Copies,
}

/// The copies one change has made, and what they were before.
type Copies = Vec<(PathBuf, Option<Vec<u8>>)>;

impl Settings {
    fn at(agent: Agent, path: PathBuf, home: &Path) -> Result<Self, Failed> {
        let file = match std::fs::canonicalize(&path) {
            Ok(file) => file,
            Err(_) if path.is_symlink() => return Err(Failed::Unreachable),
            Err(_) => path.clone(),
        };
        let beside = beside_links(&path, home);
        let copies = BEFORE.map(|added| {
            let mut copy = beside.clone().into_os_string();
            copy.push(added);
            copy.into()
        });
        Ok(Self {
            agent,
            file,
            copies,
        })
    }

    /// Writes what `make` makes of the text in the file, if it makes
    /// something. What the agent saves meanwhile is not lost: then it begins
    /// again with that. If it gives up, its copies go again.
    fn change(
        &self,
        make: impl Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Option<Was>, Failed> {
        let mut copies = Copies::new();
        let changed = self.try_to_change(make, Some(&mut copies));
        if changed.is_err() {
            self.without(&copies);
        }
        Ok(changed?.map(|was| Was { copies, ..was }))
    }

    /// The same without a copy, for a change that only renames this
    /// program's entry: the file was never without it.
    fn change_alone(
        &self,
        make: impl Fn(&str) -> Result<Option<String>, String>,
    ) -> Result<Option<Was>, Failed> {
        self.try_to_change(make, None)
    }

    /// Notes in `copies` those it makes, also when it gives up. None: it
    /// makes none.
    fn try_to_change(
        &self,
        make: impl Fn(&str) -> Result<Option<String>, String>,
        mut copies: Option<&mut Copies>,
    ) -> Result<Option<Was>, Failed> {
        let mut was_there = false;
        for _ in 0..ROUNDS {
            let before = file::read(&self.file).map_err(held)?;
            // Some programs take the old file away before the new one comes.
            if before.is_none() && was_there {
                std::thread::sleep(HALF_WRITTEN);
                continue;
            }
            was_there = before.is_some();
            // Nor is there anything to keep if what follows is lost.
            if before.as_ref().is_some_and(Vec::is_empty) && is_young(&self.file) {
                std::thread::sleep(HALF_WRITTEN);
                continue;
            }
            let text = std::str::from_utf8(before.as_deref().unwrap_or_default());
            let made = text
                .map_err(|error| error.to_string())
                .and_then(|text| make(text).map(|made| (text, made)));
            let whole = made.as_ref().is_ok_and(|(text, _)| !text.trim().is_empty());
            // Or they are in the middle of writing it.
            if was_there && !whole && self.goes_on(&before)? {
                continue;
            }
            let (text, after) = made.map_err(Failed::Unreadable)?;
            let Some(after) = after.filter(|after| after != text) else {
                return Ok(None);
            };
            // Replacing a file works also where writing to it doesn't.
            let writes = std::fs::OpenOptions::new().append(true).open(&self.file);
            if writes.is_err_and(|error| error.kind() == ErrorKind::PermissionDenied) {
                return Err(Failed::ReadOnly);
            }
            let of = |text| entry_of(self.agent, text);
            let first = !text.is_empty() && of(text).is_none() && of(&after).is_some();
            if let Some(copies) = copies.as_mut().filter(|_| first) {
                self.keep(text.as_bytes(), copies)
                    .map_err(|error| Failed::NoCopy(error.to_string()))?;
            }
            let after = after.into_bytes();
            let new = New::beside(&self.file, &after, Some(&self.file))?;
            if after.is_empty() {
                // Nobody is writing this one, should the person connect again.
                new.was_written(SystemTime::now() - YOUNG)?;
            }
            let still = || Ok(file::look(&self.file)?.is_none());
            let done = match &before {
                Some(before) => new.replaces(&self.file, before, |text| self.saved_whole(text)),
                None => new.takes_the_place_of(&self.file, still),
            };
            if done.map_err(held)? {
                return Ok(Some(Was {
                    before,
                    after,
                    copies: Copies::new(),
                }));
            }
        }
        Err(Failed::Busy)
    }

    /// Whether the file, which was `now`, changes within half a second. A slow
    /// computer needs that long for the second half of it.
    fn goes_on(&self, now: &Option<Vec<u8>>) -> Result<bool, Failed> {
        for _ in 0..5 {
            std::thread::sleep(HALF_WRITTEN);
            if file::read(&self.file).map_err(held)? != *now {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether what the agent has saved is the whole of it. Codex can read half
    /// a file too, so there nobody knows.
    fn saved_whole(&self, text: &[u8]) -> bool {
        let reads = |text: &str| changed(self.agent, text, None).is_ok();
        self.agent != Agent::Codex
            && std::str::from_utf8(text).is_ok_and(|text| !text.trim().is_empty() && reads(text))
    }

    /// Keeps `text`, how the file is without this program's entry, and notes
    /// in `copies` what that changes.
    fn keep(&self, text: &[u8], copies: &mut Copies) -> std::io::Result<()> {
        if self.copies.iter().any(|copy| has(copy, text)) {
            return Ok(());
        }
        let [first, second] = &self.copies;
        let free = || first.symlink_metadata().is_err();
        let copy = if free() { first } else { second };
        // On a Mac only this user reads it, whoever may read the file.
        let like = cfg!(windows).then_some(&*self.file);
        let new = New::beside(copy, text, like)?;
        let was = file::look(copy).ok().flatten();
        match new.takes_the_place_of(copy, || Ok(copy == second || free()))? {
            true => {
                copies.push((copy.clone(), was));
                Ok(())
            }
            false => Err(ErrorKind::AlreadyExists.into()),
        }
    }

    /// Makes the copies what they were before `made`, unless they may be the
    /// only whole ones there are.
    fn without(&self, made: &Copies) {
        let Ok(Some(now)) = file::look(&self.file) else {
            return;
        };
        if !self.saved_whole(&now) && !made.iter().any(|(copy, _)| has(copy, &now)) {
            return;
        }
        for (copy, was) in made.iter().rev() {
            let gone = match was {
                Some(was) => New::beside(copy, was, Some(copy))
                    .and_then(|old| old.takes_the_place_of(copy, || Ok(true)).map(drop)),
                None => std::fs::remove_file(copy),
            };
            if let Err(error) = gone {
                warn!(agent = self.agent.name(), %error, "A copy of an AI agent's settings stays");
            }
        }
    }

    /// A copy that is what the file is now helps nobody.
    fn tidy(&self) {
        let Ok(Some(now)) = file::look(&self.file) else {
            return;
        };
        for copy in self.copies.iter().filter(|copy| has(copy, &now)) {
            let _ = std::fs::remove_file(copy);
        }
    }

    /// Takes a change back. If the agent has written the file since, only this
    /// program's entry goes.
    fn back_to(&self, was: &Was) {
        let still = || Ok(file::look(&self.file)?.as_ref() == Some(&was.after));
        let back = match &was.before {
            Some(before) => New::beside(&self.file, before, Some(&self.file)).and_then(|old| {
                old.replaces(&self.file, &was.after, |text| self.saved_whole(text))
            }),
            None => still().and_then(|still| match still {
                true => std::fs::remove_file(&self.file).map(|()| true),
                false => Ok(false),
            }),
        };
        if !matches!(back, Ok(true)) {
            if let Err(error) = self.change(|text| changed(self.agent, text, None)) {
                warn!(
                    agent = self.agent.name(),
                    ?error,
                    "The AI agent's settings keep an entry that is worth nothing"
                );
            }
        }
        self.without(&was.copies);
    }
}

/// Whether `file` was written in the last few seconds, by a clock that can be
/// a little ahead of this one.
fn is_young(file: &Path) -> bool {
    let written = std::fs::metadata(file).and_then(|file| file.modified());
    written.is_ok_and(|written| match written.elapsed() {
        Ok(age) => age < YOUNG,
        Err(ahead) => ahead.duration() < YOUNG,
    })
}

fn has(copy: &Path, text: &[u8]) -> bool {
    !copy.is_symlink() && matches!(file::look(copy), Ok(Some(there)) if there == text)
}

/// On Windows a file can't be replaced while a program keeps others from it.
fn held(error: std::io::Error) -> Failed {
    match cfg!(windows) && error.kind() != ErrorKind::NotFound {
        true => Failed::Busy,
        false => error.into(),
    }
}

/// `path`, or if a folder of this user it goes through is a link, a name beside
/// that link: people keep what is behind one in a folder that is shared.
fn beside_links(path: &Path, home: &Path) -> PathBuf {
    let folders = path.ancestors().skip(1).enumerate();
    let own = folders
        .take_while(|(at, folder)| *at == 0 || folder.starts_with(home) && *folder != home)
        .map(|(_, folder)| folder);
    let Some(link) = own.filter(|folder| folder.is_symlink()).last() else {
        return path.to_owned();
    };
    let within = link.parent().and_then(|dir| path.strip_prefix(dir).ok());
    let names = within
        .unwrap_or(path)
        .iter()
        .map(|name| name.to_string_lossy());
    link.with_file_name(names.collect::<Vec<_>>().join("-"))
}

/// Runs `program` without a window, and waits for it.
fn run(program: &Path, home: &Path, args: &[String]) -> Result<(), String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let started = Instant::now();
    loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(status) => return Err(format!("claude ended with {status}")),
            None if started.elapsed() > COMMAND_TAKES => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("claude took too long".into());
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn helper() -> Helper {
        Helper {
            program: r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe".into(),
            place: "ab12".into(),
            key: "0f".repeat(32),
        }
    }

    fn parsed(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    fn folder(name: &str) -> (PathBuf, Folders) {
        let dir = std::env::temp_dir().join(format!("em-{name}-{}", std::process::id()));
        let folders = Folders {
            home: dir.clone(),
            settings: dir.join("Roaming"),
            local: Some(dir.join("Local")),
            ..Default::default()
        };
        (dir, folders)
    }

    #[test]
    fn both_kinds_of_claude_are_found_and_changed() {
        let (dir, folders) = folder("connect");
        assert!(!folders.has(Agent::Claude));
        assert!(add(Agent::Claude, &folders, &helper()).is_err());
        let plain = dir.join("Roaming/Claude");
        let store = dir.join("Local/Packages/Claude_test/LocalCache/Roaming/Claude");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(
            store.join("claude_desktop_config.json"),
            r#"{"theme":"dark"}"#,
        )
        .unwrap();
        assert!(folders.has(Agent::Claude));

        add(Agent::Claude, &folders, &helper()).unwrap();
        for folder in [&plain, &store] {
            let text = std::fs::read_to_string(folder.join("claude_desktop_config.json")).unwrap();
            assert!(parsed(&text)["mcpServers"][NAME].is_object());
        }
        remove(Agent::Claude, &folders).unwrap();
        let text = std::fs::read_to_string(store.join("claude_desktop_config.json")).unwrap();
        assert_eq!(parsed(&text), json!({"theme": "dark", "mcpServers": {}}));
        assert_eq!(add(Agent::Other, &folders, &helper()), Ok(()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Everyone whose file this program changes: a file its agent has when it
    /// is there, with what may be in it.
    fn everyone() -> [(Agent, &'static str, &'static str); 6] {
        const JSON: &str = "{\n  \"x\": [1.10],\n  \"mcpServers\": {\n    \"docs\": {\n      \"url\": \"https://example.com\"\n    }\n  }\n}\n";
        const TOML: &str =
            "model = \"x\" # mine\n\n[mcp_servers.docs]\nurl = \"https://example.com\"\n";
        [
            (
                Agent::Claude,
                "Roaming/Claude/claude_desktop_config.json",
                JSON,
            ),
            (Agent::Codex, ".codex/config.toml", TOML),
            (Agent::Cursor, ".cursor/mcp.json", JSON),
            (Agent::VsCode, ".copilot/mcp-config.json", JSON),
            (Agent::GeminiCli, ".gemini/settings.json", JSON),
            (Agent::Antigravity, ".gemini/config/mcp_config.json", JSON),
        ]
    }

    fn written(agent: Agent, file: &Path) -> Option<Value> {
        entry_of(agent, &std::fs::read_to_string(file).unwrap())
    }

    fn copy_of(file: &Path, which: usize) -> PathBuf {
        let mut copy = file.as_os_str().to_owned();
        copy.push(BEFORE[which]);
        copy.into()
    }

    /// A made-up home with a file of Cursor's in it.
    fn cursor(name: &str, text: &str) -> (PathBuf, Folders, PathBuf) {
        let (dir, folders) = folder(name);
        let file = dir.join(".cursor/mcp.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        (dir, folders, file)
    }

    fn files_in(folder: &Path) -> Vec<String> {
        let files = std::fs::read_dir(folder).unwrap().flatten();
        let mut names: Vec<_> = files
            .map(|file| file.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    const DOCS: &str = "{\"mcpServers\": {\"docs\": {\"env\": {\"KEY\": \"secret\"}}}}";

    /// The agent saves its file while this program reads and writes it.
    #[test]
    fn what_the_agent_saves_meanwhile_is_kept() {
        let (dir, folders, file) = cursor("connect-meanwhile", DOCS);
        let settings = || Settings::at(Agent::Cursor, file.clone(), &folders.home).unwrap();
        let saves = std::cell::Cell::new(3u32);
        let saved = |left: u32| format!("{{\"n\": {left}, \"mcpServers\": {{\"docs\": {{}}}}}}");
        let made = |entry: Option<Helper>| {
            let saves = &saves;
            let file = &file;
            move |text: &str| {
                // After it was read, and before the other is in its place.
                if let Some(left) = saves.get().checked_sub(1) {
                    saves.set(left);
                    std::fs::write(file, saved(left)).unwrap();
                }
                changed(Agent::Cursor, text, entry.as_ref())
            }
        };
        let added = settings().change(made(Some(helper()))).unwrap();
        assert!(added.is_some());
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(parsed(&text)["n"], 0, "{text}");
        assert!(parsed(&text)["mcpServers"]["docs"].is_object(), "{text}");
        assert!(written(Agent::Cursor, &file).is_some());

        // One that never stops keeps its file as it wrote it.
        std::fs::write(&file, DOCS).unwrap();
        saves.set(1_000);
        let added = settings().change(made(Some(helper())));
        assert!(matches!(added, Err(Failed::Busy)));
        let left = 1_000 - ROUNDS as u32;
        assert_eq!(saves.get(), left);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved(left));
        let names = files_in(file.parent().unwrap());
        assert!(
            !names.iter().any(|name| name.ends_with(".tmp")),
            "{names:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// It takes the old file away before the new one comes, or is in the
    /// middle of writing it.
    #[test]
    fn a_file_that_is_being_written_is_not_taken_for_an_empty_one() {
        let (dir, folders, file) = cursor("connect-half", DOCS);
        let settings = Settings::at(Agent::Cursor, file.clone(), &folders.home).unwrap();
        let first = std::cell::Cell::new(true);
        for half in [None, Some(""), Some("{\"mcpServers\": {\"do")] {
            first.set(true);
            std::fs::write(&file, DOCS).unwrap();
            std::thread::scope(|scope| {
                let made = |text: &str| {
                    if first.replace(false) {
                        match half {
                            None => std::fs::remove_file(&file).unwrap(),
                            Some(half) => std::fs::write(&file, half).unwrap(),
                        }
                        let file = &file;
                        scope.spawn(move || {
                            std::thread::sleep(HALF_WRITTEN / 2);
                            std::fs::write(file, DOCS).unwrap();
                        });
                    }
                    changed(Agent::Cursor, text, Some(&helper()))
                };
                settings.change(made).unwrap();
            });
            let text = std::fs::read_to_string(&file).unwrap();
            let docs = &parsed(&text)["mcpServers"]["docs"];
            assert!(docs.is_object(), "{half:?} {text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// It has emptied its file, and takes long to write the new text.
    #[test]
    fn an_empty_file_is_only_taken_when_nobody_is_writing_it() {
        let (dir, folders, file) = cursor("connect-empty", "");
        assert_eq!(
            add(Agent::Cursor, &folders, &helper()),
            Err(Failed::Busy),
            "nothing comes"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
        std::thread::scope(|scope| {
            std::fs::write(&file, "").unwrap();
            let added = scope.spawn(|| add(Agent::Cursor, &folders, &helper()));
            std::thread::sleep(HALF_WRITTEN * 3);
            std::fs::write(&file, DOCS).unwrap();
            assert_eq!(added.join().unwrap(), Ok(()));
        });
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(parsed(&text)["mcpServers"]["docs"].is_object(), "{text}");
        // One that has long been empty is as good as none, and so is one that
        // is empty without this program's entry.
        let codex = dir.join(".codex/config.toml");
        std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
        for _ in 0..2 {
            assert_eq!(add(Agent::Codex, &folders, &helper()), Ok(()));
            assert_eq!(remove(Agent::Codex, &folders), Ok(()));
            assert_eq!(std::fs::read_to_string(&codex).unwrap(), "");
        }
        std::fs::write(&file, "").unwrap();
        let old = std::fs::File::options().append(true).open(&file).unwrap();
        old.set_modified(SystemTime::now() - 2 * YOUNG).unwrap();
        drop(old);
        assert_eq!(add(Agent::Cursor, &folders, &helper()), Ok(()));
        assert!(written(Agent::Cursor, &file).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Nobody looks for the copies of a try that came to nothing.
    #[test]
    fn a_try_that_failed_leaves_the_copies_as_they_were() {
        let (dir, folders, file) = cursor("connect-gave-up", DOCS);
        let settings = Settings::at(Agent::Cursor, file.clone(), &folders.home).unwrap();
        let gives_up = || {
            let saves = std::cell::Cell::new(0);
            let went = settings.change(|text| {
                saves.set(saves.get() + 1);
                std::fs::write(&file, format!("{{\"n\": {}}}", saves.get())).unwrap();
                changed(Agent::Cursor, text, Some(&helper()))
            });
            assert!(matches!(went, Err(Failed::Busy)));
        };
        gives_up();
        assert_eq!(files_in(file.parent().unwrap()), ["mcp.json"]);
        for (which, older) in ["first", "second"].into_iter().enumerate() {
            std::fs::write(copy_of(&file, which), older).unwrap();
            gives_up();
            assert_eq!(files_in(file.parent().unwrap()).len(), 2 + which);
            let copy = std::fs::read_to_string(copy_of(&file, which));
            assert_eq!(copy.unwrap(), older);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The first of two files has the entry already when the other fails.
    #[test]
    fn going_back_keeps_what_the_agent_saved_since() {
        let (dir, folders, file) = cursor("connect-back", DOCS);
        let settings = Settings::at(Agent::Cursor, file.clone(), &folders.home).unwrap();
        let add = || {
            let added = settings.change(|text| changed(Agent::Cursor, text, Some(&helper())));
            added.unwrap().unwrap()
        };
        let now = || std::fs::read_to_string(&file).unwrap();
        let was = add();
        let mut saved = parsed(&now());
        saved["mcpServers"]["new"] = json!({"command": "n"});
        std::fs::write(&file, saved.to_string()).unwrap();
        settings.back_to(&was);
        saved["mcpServers"].as_object_mut().unwrap().remove(NAME);
        assert_eq!(parsed(&now()), saved);
        assert_eq!(files_in(file.parent().unwrap()), ["mcp.json"]);

        // There was no file, and the agent has made one of its own since.
        std::fs::remove_file(&file).unwrap();
        let was = add();
        std::fs::write(&file, "{\"mine\": 1}").unwrap();
        settings.back_to(&was);
        assert_eq!(now(), "{\"mine\": 1}");

        // Nobody has touched it.
        std::fs::remove_file(&file).unwrap();
        settings.back_to(&add());
        assert!(!file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The agent has its file open, as most programs do it, and saves into it
    /// while this one waits.
    #[cfg(windows)]
    #[test]
    fn what_an_agent_saves_into_its_open_file_is_kept() {
        use std::io::Write;
        use std::os::windows::fs::OpenOptionsExt;
        const READ_AND_WRITE: u32 = 3;
        let (dir, folders, file) = cursor("connect-open", DOCS);
        for _ in 0..10 {
            std::fs::write(&file, DOCS).unwrap();
            let mut open = std::fs::OpenOptions::new();
            open.read(true).write(true).share_mode(READ_AND_WRITE);
            let mut held = open.open(&file).unwrap();
            std::thread::scope(|scope| {
                let added = scope.spawn(|| add(Agent::Cursor, &folders, &helper()));
                // It has tried and waits.
                while files_in(file.parent().unwrap()).len() < 3 {
                    std::thread::yield_now();
                }
                held.write_all(b"{\"new\": 1, \"mcpServers\": {\"docs\": {\"saved\": \"since\"}}}")
                    .unwrap();
                drop(held);
                assert_eq!(added.join().unwrap(), Ok(()));
            });
            let text = std::fs::read_to_string(&file).unwrap();
            assert_eq!(parsed(&text)["new"], 1, "{text}");
            assert!(written(Agent::Cursor, &file).is_some());
            remove(Agent::Cursor, &folders).unwrap();
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The agent opened its file before this program's came, and saves into it
    /// right after.
    #[test]
    fn what_an_agent_saves_into_the_file_that_was_there_is_kept() {
        use std::io::Write;
        const SAVED: &str = "{\"new\": 1, \"mcpServers\": {\"docs\": {\"saved\": \"since\"}}}";
        let (dir, folders, file) = cursor("connect-was-open", DOCS);
        let mut held = std::fs::File::options().write(true).open(&file).unwrap();
        std::thread::scope(|scope| {
            let added = scope.spawn(|| add(Agent::Cursor, &folders, &helper()));
            while std::fs::read_to_string(&file).unwrap() == DOCS && !added.is_finished() {
                std::thread::yield_now();
            }
            held.set_len(0).unwrap();
            held.write_all(SAVED.as_bytes()).unwrap();
            drop(held);
            assert_eq!(added.join().unwrap(), Ok(()));
        });
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(parsed(&text)["new"], 1, "{text}");
        assert!(written(Agent::Cursor, &file).is_some(), "{text}");
        let beside = files_in(file.parent().unwrap());
        assert!(
            !beside.iter().any(|name| name.ends_with(".tmp")),
            "{beside:?}"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `agent` empties its file, which it had open before this program's came,
    /// and writes `parts` with a pause before the second. How the file and the
    /// copy are then.
    fn saved_in_parts(
        agent: Agent,
        (folders, file): (&Folders, &Path),
        parts: [&str; 2],
        pause: Duration,
    ) -> (String, Option<String>) {
        use std::io::Write;
        let before = std::fs::read_to_string(file).unwrap();
        let mut held = std::fs::File::options().write(true).open(file).unwrap();
        std::thread::scope(|scope| {
            let added = scope.spawn(|| add(agent, folders, &helper()));
            while std::fs::read_to_string(file).unwrap() == before && !added.is_finished() {
                std::thread::yield_now();
            }
            held.set_len(0).unwrap();
            held.write_all(parts[0].as_bytes()).unwrap();
            std::thread::sleep(pause);
            held.write_all(parts[1].as_bytes()).unwrap();
            drop(held);
            assert_eq!(added.join().unwrap(), Ok(()));
        });
        let copy = std::fs::read_to_string(copy_of(file, 0)).ok();
        (std::fs::read_to_string(file).unwrap(), copy)
    }

    /// The second part comes while this program looks, or long after that.
    #[test]
    fn a_save_in_two_parts_leaves_a_whole_file() {
        const PARTS: [&str; 2] = [
            "{\"new\": 1, \"mcpServers\": {\"docs\": ",
            "{\"saved\": \"since\"}}}",
        ];
        for (name, pause, kept) in [("soon", 350, true), ("late", 2_500, false)] {
            let (dir, folders, file) = cursor(&format!("connect-parts-{name}"), DOCS);
            let at = (&folders, &*file);
            let (text, copy) =
                saved_in_parts(Agent::Cursor, at, PARTS, Duration::from_millis(pause));
            assert!(written(Agent::Cursor, &file).is_some(), "{name}: {text}");
            assert_eq!(parsed(&text)["new"] == 1, kept, "{name}: {text}");
            let docs = &parsed(&text)["mcpServers"]["docs"];
            let expected = match kept {
                true => json!({"saved": "since"}),
                false => parsed(DOCS)["mcpServers"]["docs"].clone(),
            };
            assert_eq!(*docs, expected, "{name}: {text}");
            assert_eq!(copy.as_deref(), Some(DOCS), "{name}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Half of Codex's file reads like a whole one.
    #[test]
    fn half_of_codexs_file_never_takes_the_place_of_it() {
        const TOML: &str = "model = \"x\"\n\n[mcp_servers.docs]\nurl = \"https://example.com\"\n";
        let (dir, folders) = folder("connect-parts-codex");
        std::fs::create_dir_all(dir.join(".codex")).unwrap();
        let file = dir.join(".codex/config.toml");
        std::fs::write(&file, TOML).unwrap();
        let parts = ["model = \"y\"\n", "\n[mcp_servers.docs]\nurl = \"n\"\n"];
        assert!(changed(Agent::Codex, parts[0], None).is_ok());
        let at = (&folders, &*file);
        let (text, copy) = saved_in_parts(Agent::Codex, at, parts, Duration::from_millis(1_500));
        assert!(text.starts_with(TOML), "{text}");
        assert!(written(Agent::Codex, &file).is_some(), "{text}");
        assert_eq!(copy.as_deref(), Some(TOML));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The agent writes its file anew, and this program gives up in the middle.
    #[test]
    fn the_copy_stays_while_the_file_is_half_written() {
        let (dir, folders, file) = cursor("connect-gives-up-half", DOCS);
        let settings = Settings::at(Agent::Cursor, file.clone(), &folders.home).unwrap();
        let went = settings.change(|text| {
            std::fs::write(&file, "{\"mcpServers\": {").unwrap();
            changed(Agent::Cursor, text, Some(&helper()))
        });
        let went = went.map(|was| was.is_some());
        assert!(matches!(went, Err(Failed::Unreadable(_))), "{went:?}");
        let copy = std::fs::read_to_string(copy_of(&file, 0));
        assert_eq!(copy.unwrap(), DOCS);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_first_copy_stays_and_a_later_one_has_a_name_of_its_own() {
        let (dir, folders, file) = cursor("connect-copies", DOCS);
        let [first, second] = [0, 1].map(|which| copy_of(&file, which));
        let read = |path: &Path| std::fs::read_to_string(path).unwrap();
        add(Agent::Cursor, &folders, &helper()).unwrap();
        // Something begins the file anew, twice.
        for (at, anew) in ["{\"a\": 1}", "{\"b\": 2}"].iter().enumerate() {
            std::fs::write(&file, anew).unwrap();
            add(Agent::Cursor, &folders, &helper()).unwrap();
            assert_eq!(read(&first), DOCS, "{at}");
            assert_eq!(read(&second), *anew);
        }
        // It is again as the second one has it, but for an empty object.
        remove(Agent::Cursor, &folders).unwrap();
        assert!(first.exists() && second.exists());
        // What is again what a copy has needs none.
        std::fs::write(&file, DOCS).unwrap();
        add(Agent::Cursor, &folders, &helper()).unwrap();
        assert_eq!(read(&second), "{\"b\": 2}");
        remove(Agent::Cursor, &folders).unwrap();
        assert_eq!(read(&file), DOCS);
        assert!(!first.exists(), "it is what the file is now");
        assert!(second.exists(), "it differs");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn without_a_copy_nothing_is_changed() {
        let (dir, folders, file) = cursor("connect-no-copy", DOCS);
        // Folders with things in them where both would go.
        for which in 0..2 {
            std::fs::create_dir_all(copy_of(&file, which).join("full")).unwrap();
        }
        let added = add(Agent::Cursor, &folders, &helper());
        assert!(matches!(added, Err(Failed::NoCopy(_))), "{added:?}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), DOCS);
        assert_eq!(files_in(file.parent().unwrap()).len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Nothing of somebody else's is written over, whatever it is called.
    #[test]
    fn what_lies_beside_the_file_stays() {
        let (dir, folders, file) = cursor("connect-beside", DOCS);
        for name in ["mcp.json.new", "mcp.json.tmp", "mcp.json.bak"] {
            std::fs::write(file.with_file_name(name), name).unwrap();
        }
        add(Agent::Cursor, &folders, &helper()).unwrap();
        remove(Agent::Cursor, &folders).unwrap();
        for name in ["mcp.json.new", "mcp.json.tmp", "mcp.json.bak"] {
            let text = std::fs::read_to_string(file.with_file_name(name));
            assert_eq!(text.unwrap(), name);
        }
        assert_eq!(files_in(file.parent().unwrap()).len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// People keep these files in a folder that is shared, and link to them.
    #[cfg(unix)]
    #[test]
    fn a_copy_lies_beside_the_link_and_not_where_it_leads() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (dir, folders, file) = cursor("connect-links", DOCS);
        let shared = dir.join("shared");
        std::fs::create_dir_all(&shared).unwrap();
        let real = shared.join("mcp.json");
        std::fs::rename(&file, &real).unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
        symlink(&real, &file).unwrap();
        let both = |folder: &Path, copy: &Path| {
            add(Agent::Cursor, &folders, &helper()).unwrap();
            assert!(written(Agent::Cursor, &real).is_some());
            assert_eq!(files_in(&shared), ["mcp.json"]);
            assert!(folder.is_symlink(), "a link stays one");
            assert_eq!(std::fs::read_to_string(copy).unwrap(), DOCS);
            let mode = std::fs::metadata(copy).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "it holds keys");
            remove(Agent::Cursor, &folders).unwrap();
            assert_eq!(std::fs::read_to_string(&real).unwrap(), DOCS);
            assert!(!copy.exists());
        };
        both(&file, &copy_of(&file, 0));

        // The whole folder is a link.
        std::fs::remove_file(&file).unwrap();
        let its = dir.join(".cursor");
        std::fs::remove_dir(&its).unwrap();
        symlink(&shared, &its).unwrap();
        both(&its, &dir.join(format!(".cursor-mcp.json{}", BEFORE[0])));

        // A folder further up is one.
        let other = dir.join("other");
        std::fs::create_dir_all(other.join("config")).unwrap();
        std::fs::write(other.join("config/mcp_config.json"), DOCS).unwrap();
        symlink(&other, dir.join(".gemini")).unwrap();
        add(Agent::Antigravity, &folders, &helper()).unwrap();
        let copy = dir.join(format!(".gemini-config-mcp_config.json{}", BEFORE[0]));
        assert_eq!(std::fs::read_to_string(copy).unwrap(), DOCS);
        assert_eq!(files_in(&other.join("config")), ["mcp_config.json"]);
        assert_eq!(files_in(&other), ["config"]);

        // To a place that isn't there now.
        std::fs::remove_file(&its).unwrap();
        std::fs::create_dir(&its).unwrap();
        let away = dir.join("away/mcp.json");
        symlink(&away, &file).unwrap();
        for changed in [
            add(Agent::Cursor, &folders, &helper()),
            remove(Agent::Cursor, &folders),
        ] {
            assert_eq!(changed, Err(Failed::Unreachable));
        }
        assert_eq!(std::fs::read_link(&file).unwrap(), away);
        assert_eq!(files_in(&its), ["mcp.json"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What someone has set in this program's entry is theirs.
    #[test]
    fn a_new_place_or_key_leaves_what_the_person_set() {
        let (dir, folders, file) = cursor("connect-own-fields", "{}");
        let codex = dir.join(".codex/config.toml");
        std::fs::create_dir_all(codex.parent().unwrap()).unwrap();
        std::fs::write(&codex, "a = 1\n").unwrap();
        let mut gone = helper();
        gone.program = dir.join("gone");
        for agent in [Agent::Cursor, Agent::Codex] {
            add(agent, &folders, &gone).unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let text = text.replacen("\"args\"", "\"disabled\": true,\n      \"args\"", 1);
        let json = text.replacen("\"env\": {", "\"env\": {\"MINE\": \"1\", ", 1);
        std::fs::write(&file, &json).unwrap();
        let text = std::fs::read_to_string(&codex).unwrap();
        let toml = format!("{text}enabled = false # for now\n\n[mcp_servers.{NAME}.tools.remove_button]\napproval_mode = \"prompt\"\n");
        std::fs::write(&codex, &toml).unwrap();
        let old = Value::from(gone.program.to_string_lossy()).to_string();
        let new = dir.join("new");
        let written = Value::from(new.to_string_lossy()).to_string();
        for agent in [Agent::Cursor, Agent::Codex] {
            super::mend(agent, &folders, None, (&new, "cd34"), |_| true);
        }
        let renewed = |text: &str| text.replace(&old, &written).replace("ab12", "cd34");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), renewed(&json));
        let now = std::fs::read_to_string(&codex).unwrap();
        assert!(now.contains("cd34") && !now.contains("ab12"), "{now}");
        for theirs in ["enabled = false # for now", "approval_mode = \"prompt\""] {
            assert!(now.contains(theirs), "{now}");
        }
        assert_eq!(now.lines().count(), toml.lines().count());

        // Connected again, with another key.
        let mut again = helper();
        again.key = "ee".repeat(32);
        for (agent, file) in [(Agent::Cursor, &file), (Agent::Codex, &codex)] {
            add(agent, &folders, &again).unwrap();
            let text = std::fs::read_to_string(file).unwrap();
            assert!(text.contains(&again.key) && !text.contains(&gone.key));
            assert!(text.contains("disabled") || text.contains("enabled = false"));
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Claude has two folders, and the second file can't be written.
    #[test]
    fn if_one_of_several_files_fails_the_others_are_as_before() {
        let (dir, folders) = folder("connect-two");
        let plain = dir.join("Roaming/Claude/claude_desktop_config.json");
        let store = dir
            .join("Local/Packages/Claude_x/LocalCache/Roaming/Claude/claude_desktop_config.json");
        for file in [&plain, &store] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, DOCS).unwrap();
        }
        let read = |file: &Path| std::fs::read_to_string(file).unwrap();
        std::fs::write(&store, "not json").unwrap();
        for before in [Some(DOCS), None] {
            if before.is_none() {
                std::fs::remove_file(&plain).unwrap();
            }
            let added = add(Agent::Claude, &folders, &helper());
            assert!(matches!(added, Err(Failed::Unreadable(_))), "{added:?}");
            assert_eq!(std::fs::read_to_string(&plain).ok().as_deref(), before);
            let there = files_in(plain.parent().unwrap()).len();
            assert_eq!(there, usize::from(before.is_some()));
        }
        // On the way out each is for itself.
        std::fs::write(&store, DOCS).unwrap();
        std::fs::write(&plain, DOCS).unwrap();
        add(Agent::Claude, &folders, &helper()).unwrap();
        std::fs::write(&plain, "not json").unwrap();
        let gone = remove(Agent::Claude, &folders);
        assert!(matches!(gone, Err(Failed::Unreadable(_))), "{gone:?}");
        assert_eq!(read(&store), DOCS);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_entry_that_somebody_took_out_is_noticed() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-gone-{at}"));
            let file = dir.join(file);
            let gone = |ours: bool| is_gone(agent, &folders, |_| ours);
            assert!(!gone(true), "no folder: it may be anywhere");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, before).unwrap();
            assert!(gone(true), "{agent:?}");
            add(agent, &folders, &helper()).unwrap();
            assert!(!gone(true) && gone(false), "{agent:?}");
            std::fs::write(&file, "{ \"a\": ").unwrap();
            assert!(!gone(true), "nobody can tell");
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let (_, folders) = folder("connect-gone-none");
        for unknown in [Agent::ClaudeCode, Agent::Other] {
            assert!(!is_gone(unknown, &folders, |_| true));
        }
    }

    /// Nothing to take out is not a failure, whoever took it out before.
    #[test]
    fn an_agent_that_is_gone_is_disconnected() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-removed-{at}"));
            assert_eq!(remove(agent, &folders), Ok(()), "{agent:?}: no folder");
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            assert_eq!(remove(agent, &folders), Ok(()), "{agent:?}: no file");
            assert!(!file.exists());
            std::fs::write(&file, before).unwrap();
            assert_eq!(remove(agent, &folders), Ok(()), "{agent:?}: no entry");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
            std::fs::write(&file, "{ \"a\": ").unwrap();
            assert!(remove(agent, &folders).is_err(), "nobody can tell");
            std::fs::remove_dir_all(&dir).unwrap();
        }

        let (dir, mut folders) = folder("connect-removed-code");
        assert!(!in_claude_code(&folders));
        std::fs::create_dir_all(dir.join("moved")).unwrap();
        let entry = json!({"mcpServers": {NAME: {"command": "x"}}}).to_string();
        let entry = entry.as_str();
        for (text, there) in [
            ("{}", false),
            (r#"{"mcpServers":{"docs":{}}}"#, false),
            (entry, true),
            ("{ \"a\": ", true),
        ] {
            std::fs::write(dir.join(".claude.json"), text).unwrap();
            assert_eq!(in_claude_code(&folders), there, "{text}");
        }
        folders.claude_code = Some(dir.join("moved"));
        assert!(!in_claude_code(&folders));
        std::fs::write(dir.join("moved/.claude.json"), entry).unwrap();
        assert!(in_claude_code(&folders));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// As each agent itself finds its folder.
    #[test]
    fn a_folder_that_was_moved_is_read_from_the_environment() {
        let (dir, _) = folder("connect-environment");
        let var = |moved: bool| {
            let dir = dir.clone();
            move |name: &str| {
                let folder = match name {
                    "HOME" | "USERPROFILE" => dir.clone(),
                    "APPDATA" => dir.join("Roaming"),
                    "CODEX_HOME" | "COPILOT_HOME" | "GEMINI_CLI_HOME" if moved => dir.join(name),
                    // One that isn't a whole path is none.
                    "CODEX_HOME" | "COPILOT_HOME" => "there".into(),
                    _ => return None,
                };
                Some(folder.into_os_string())
            }
        };
        let usual = Folders::from(var(false)).unwrap();
        assert_eq!(
            (usual.codex, usual.copilot, usual.gemini_home),
            (None, None, None)
        );
        let folders = Folders::from(var(true)).unwrap();
        for (agent, folder) in [
            (Agent::Codex, "CODEX_HOME"),
            (Agent::VsCode, "COPILOT_HOME"),
        ] {
            assert!(!folders.has(agent));
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            assert_eq!(folders.files(agent)[0].parent().unwrap(), dir.join(folder));
        }
        assert_eq!(folders.gemini_home, Some(dir.join("GEMINI_CLI_HOME")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Copilot offers no tool of a server that doesn't name them.
    #[test]
    fn each_agent_gets_the_fields_it_wants() {
        for agent in Agent::ALL {
            let entry = helper().entry(agent);
            let tools = (agent == Agent::VsCode).then(|| json!(["*"]));
            assert_eq!(entry.get("tools"), tools.as_ref(), "{agent:?}");
            let kind = [Agent::Cursor, Agent::VsCode].contains(&agent);
            assert_eq!(entry.get("type").is_some(), kind, "{agent:?}");
        }
    }

    #[test]
    fn every_agent_gets_its_entry_and_loses_it_again() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-every-{at}"));
            let file = dir.join(file);
            assert!(!folders.has(agent), "{agent:?}");
            assert!(add(agent, &folders, &helper()).is_err());
            assert!(!dir.exists(), "nothing is made for one that isn't there");

            let its = file.parent().unwrap();
            std::fs::create_dir_all(its).unwrap();
            std::fs::write(&file, before).unwrap();
            assert!(folders.has(agent), "{agent:?}");
            add(agent, &folders, &helper()).unwrap();
            add(agent, &folders, &helper()).unwrap();
            let entry = written(agent, &file).unwrap();
            assert_eq!(
                entry["command"],
                r"C:\Program Files\EternalMonitor\EternalMonitor-host.exe"
            );
            assert_eq!(entry["env"][bridge::KEY], helper().key);
            let copy = copy_of(&file, 0);
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), before);

            remove(agent, &folders).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
            remove(agent, &folders).unwrap();
            assert_eq!(std::fs::read_dir(its).unwrap().count(), 1, "no copy");

            // It is there and has no file yet. Gemini CLI is known by it.
            if agent != Agent::GeminiCli {
                std::fs::remove_file(&file).unwrap();
                add(agent, &folders, &helper()).unwrap();
                assert!(written(agent, &file).is_some(), "{agent:?}");
                assert!(!copy.exists(), "there was nothing to keep");
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_broken_file_is_named_as_that_and_stays() {
        for (at, (agent, file, _)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-broken-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            for broken in [&b"{ \"a\": "[..], b"a = 1\na = ", b"\xff\xfe{\0}\0"] {
                std::fs::write(&file, broken).unwrap();
                for changed in [add(agent, &folders, &helper()), remove(agent, &folders)] {
                    assert!(
                        matches!(changed, Err(Failed::Unreadable(_))),
                        "{agent:?} {changed:?}"
                    );
                }
                assert_eq!(std::fs::read(&file).unwrap(), broken);
            }
            let files = std::fs::read_dir(file.parent().unwrap()).unwrap().count();
            assert_eq!(files, 1);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_folder_that_was_moved_is_the_one_that_counts() {
        let (dir, mut folders) = folder("connect-moved");
        for usual in [".codex", ".copilot", ".gemini"] {
            std::fs::create_dir_all(dir.join(usual)).unwrap();
        }
        let new = dir.join("elsewhere");
        std::fs::create_dir_all(new.join(".gemini")).unwrap();
        std::fs::write(new.join(".gemini/settings.json"), "{}").unwrap();
        folders.codex = Some(new.clone());
        folders.copilot = Some(new.clone());
        folders.gemini_home = Some(new.clone());
        for (agent, file) in [
            (Agent::Codex, "config.toml"),
            (Agent::VsCode, "mcp-config.json"),
            (Agent::GeminiCli, ".gemini/settings.json"),
        ] {
            add(agent, &folders, &helper()).unwrap();
            assert!(written(agent, &new.join(file)).is_some(), "{agent:?}");
        }
        for usual in [".codex", ".copilot", ".gemini"] {
            assert_eq!(std::fs::read_dir(dir.join(usual)).unwrap().count(), 0);
        }
        // Moved to where nothing is.
        folders.codex = Some(dir.join("gone"));
        assert!(!folders.has(Agent::Codex));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// VS Code is there before Copilot has a folder, and Antigravity is no
    /// Gemini CLI.
    #[test]
    fn an_agent_is_found_by_what_is_its_own() {
        let (dir, folders) = folder("connect-found");
        let found = |own: &str| {
            std::fs::create_dir_all(dir.join(own)).unwrap();
            let found = Agent::ALL.into_iter().filter(|agent| folders.has(*agent));
            let found: Vec<_> = found.collect();
            std::fs::remove_dir_all(&dir).unwrap();
            // A command somewhere on this computer.
            let commands = [Agent::ClaudeCode, Agent::GeminiCli];
            found.into_iter().filter(move |a| !commands.contains(a))
        };
        assert!(found(".vscode").eq([Agent::VsCode]));
        assert!(found(".gemini/antigravity-cli").eq([Agent::Antigravity]));
        assert!(found(".gemini").eq([]));
        assert!(found("Desktop").eq([]));
    }

    /// As a Mac's app that someone drags to another folder.
    #[test]
    fn a_program_that_was_moved_is_found_again() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-mend-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, before).unwrap();
            let new = dir.join("new");
            let here = |program: &Path| {
                let entry = written(agent, &file).unwrap();
                entry["command"] == *program.to_string_lossy()
                    && entry["env"][bridge::KEY] == helper().key
            };
            let mend = |ours: bool| super::mend(agent, &folders, None, (&new, "cd34"), |_| ours);
            mend(true);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);

            // Another copy that is still there keeps it, and so does a key
            // that is somebody else's.
            let mut there = helper();
            there.program = file.clone();
            add(agent, &folders, &there).unwrap();
            mend(true);
            assert!(here(&file), "{agent:?}");
            let mut gone = helper();
            gone.program = dir.join("gone");
            add(agent, &folders, &gone).unwrap();
            mend(false);
            assert!(here(&gone.program), "{agent:?}");
            mend(true);
            assert!(here(&new), "{agent:?}");
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(text.contains("cd34") && !text.contains("ab12"), "{text}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn a_file_that_may_not_be_written_stays_and_nothing_is_left_beside_it() {
        let (dir, folders) = folder("connect-read-only");
        let claude = dir.join("Roaming/Claude");
        std::fs::create_dir_all(&claude).unwrap();
        let file = claude.join("claude_desktop_config.json");
        let text = r#"{"mcpServers":{"other":{"env":{"KEY":"secret"}}}}"#;
        std::fs::write(&file, text).unwrap();
        let old = std::fs::metadata(&file).unwrap().permissions();
        let mut read_only = old.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&file, read_only).unwrap();
        let added = add(Agent::Claude, &folders, &helper());
        assert_eq!(added, Err(Failed::ReadOnly));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert!(std::fs::metadata(&file).unwrap().permissions().readonly());
        std::fs::set_permissions(&file, old).unwrap();

        // In use by a program that lets nobody replace it.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const READ_AND_WRITE: u32 = 3;
            let mut open = std::fs::OpenOptions::new();
            let held = open
                .read(true)
                .share_mode(READ_AND_WRITE)
                .open(&file)
                .unwrap();
            let added = add(Agent::Claude, &folders, &helper());
            assert_eq!(added, Err(Failed::Busy));
            drop(held);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
        // Nor a copy: it would be what the file still is.
        assert_eq!(files_in(&claude).len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn who_may_read_the_file_stays_as_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, folders) = folder("connect-rights");
        let claude = dir.join("Roaming/Claude");
        std::fs::create_dir_all(&claude).unwrap();
        let file = claude.join("claude_desktop_config.json");
        let rights = || std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        add(Agent::Claude, &folders, &helper()).unwrap();
        assert_eq!(rights(), 0o600, "a new one holds a key");
        for mode in [0o600, 0o644, 0o640] {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            add(Agent::Claude, &folders, &helper()).unwrap();
            assert_eq!(rights(), mode);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Its rights are its own, not those a new file in the folder gets.
    #[cfg(windows)]
    #[test]
    fn who_may_read_the_file_stays_as_it_is() {
        let (dir, folders) = folder("connect-rights");
        let claude = dir.join("Roaming/Claude");
        std::fs::create_dir_all(&claude).unwrap();
        let file = claude.join("claude_desktop_config.json");
        std::fs::write(&file, "{}").unwrap();
        let icacls = |args: &[&str]| {
            let ran = Command::new("icacls")
                .arg(&file)
                .args(args)
                .output()
                .unwrap();
            assert!(ran.status.success(), "{ran:?}");
            String::from_utf8_lossy(&ran.stdout).into_owned()
        };
        // The well-known group "Everyone", which no folder of a user lets in.
        icacls(&["/grant", "*S-1-1-0:(R)"]);
        let before = icacls(&[]);
        add(Agent::Claude, &folders, &helper()).unwrap();
        assert_eq!(icacls(&[]), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The folder lets everyone read, the file only its owner.
    #[cfg(windows)]
    #[test]
    fn the_copy_is_read_by_no_more_people_than_the_file() {
        let (dir, folders, file) = cursor("connect-copy-rights", DOCS);
        let icacls = |of: &Path, args: &[&str]| {
            let ran = Command::new("icacls").arg(of).args(args).output().unwrap();
            assert!(ran.status.success(), "{ran:?}");
            let said = String::from_utf8_lossy(&ran.stdout).into_owned();
            said.replace(&*of.to_string_lossy(), "")
        };
        icacls(file.parent().unwrap(), &["/grant", "*S-1-1-0:(OI)(CI)(R)"]);
        let me = std::env::var("USERNAME").unwrap();
        icacls(&file, &["/inheritance:r", "/grant", &format!("{me}:F")]);
        let words = |said: String| said.split_whitespace().collect::<Vec<_>>().join(" ");
        let before = words(icacls(&file, &[]));
        add(Agent::Cursor, &folders, &helper()).unwrap();
        assert_eq!(words(icacls(&copy_of(&file, 0), &[])), before);
        assert_eq!(words(icacls(&file, &[])), before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_line_to_copy_is_the_command_the_app_runs() {
        assert_eq!(
            helper().line(),
            format!(
                "claude mcp add {NAME} --scope user --env ETERNAL_AGENT_KEY={} \"--\" \"C:\\Program Files\\EternalMonitor\\EternalMonitor-host.exe\" --agent ab12",
                "0f".repeat(32)
            )
        );
    }

    /// The other build's name: the installed app's beside a Dev build, and the
    /// Dev build's beside the installed app.
    const OTHER: &str = if DEVELOPER {
        "eternalmonitor"
    } else {
        "eternalmonitor-dev"
    };
    const OTHER_BEFORE: &str = if DEVELOPER {
        ".before-eternalmonitor"
    } else {
        ".before-eternalmonitor-dev"
    };

    #[test]
    fn each_build_has_a_name_and_copies_of_its_own() {
        let (name, before) = match DEVELOPER {
            true => ("eternalmonitor-dev", ".before-eternalmonitor-dev"),
            false => ("eternalmonitor", ".before-eternalmonitor"),
        };
        assert_eq!(NAME, name);
        assert_eq!(BEFORE[0], before);
        assert_eq!(BEFORE[1], format!("{before}-2"));
        assert!(!BEFORE.contains(&OTHER_BEFORE));
        // What Claude Code is told, and the line the person copies.
        assert_eq!(helper().command()[..3], ["mcp", "add", NAME]);
        assert_eq!(removal(), ["mcp", "remove", NAME, "--scope", "user"]);
        let line = helper().line();
        assert!(
            line.starts_with(&format!("claude mcp add {NAME} ")),
            "{line}"
        );
        assert!(!line.split(' ').any(|word| word == OTHER), "{line}");
    }

    /// `before` with the other build's entry, as another installation of it
    /// left it.
    fn with_the_other_build(agent: Agent, before: &str) -> String {
        let other = Helper {
            program: "/opt/other/EternalMonitor-host".into(),
            place: "cd34".into(),
            key: "ee".repeat(32),
        };
        let text = changed(agent, before, Some(&other)).unwrap().unwrap();
        let theirs = renamed(&text);
        assert!(entry_of(agent, &theirs).is_none(), "{theirs}");
        theirs
    }

    /// `text` with this build's entry named as the other build names its.
    fn renamed(text: &str) -> String {
        let json = |name: &str| format!("\"{name}\"");
        let toml = |name: &str| format!("[mcp_servers.{name}]");
        let text = text.replace(&json(NAME), &json(OTHER));
        text.replace(&toml(NAME), &toml(OTHER))
    }

    /// The other build's entry in `file`, all of it.
    fn the_other_builds(agent: Agent, file: &Path) -> Value {
        let text = std::fs::read_to_string(file).unwrap();
        if agent != Agent::Codex {
            return parsed(&text)["mcpServers"][OTHER].clone();
        }
        let settings = toml_edit::Document::parse(text.as_str()).unwrap();
        let servers = settings
            .get("mcp_servers")
            .and_then(|item| item.as_table_like());
        servers
            .and_then(|servers| servers.get(OTHER))
            .map_or(Value::Null, json_of)
    }

    /// The installed app and a Dev build are both connected. Connecting,
    /// connecting again, a program that moved and disconnecting leave the
    /// other's entry and its copy as they were.
    #[test]
    fn the_other_builds_entry_and_copy_stay_side_by_side() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-side-by-side-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let theirs = with_the_other_build(agent, before);
            std::fs::write(&file, &theirs).unwrap();
            // As the file is now: one with this build's name would be tidied.
            let mut their_copy = file.clone().into_os_string();
            their_copy.push(OTHER_BEFORE);
            let their_copy = PathBuf::from(their_copy);
            std::fs::write(&their_copy, &theirs).unwrap();
            let kept = the_other_builds(agent, &file);
            assert!(kept.is_object(), "{agent:?} {theirs}");
            let read = |file: &Path| std::fs::read_to_string(file).unwrap();
            let stays = |when: &str| {
                assert_eq!(the_other_builds(agent, &file), kept, "{agent:?} {when}");
                assert_eq!(read(&their_copy), theirs, "{agent:?} {when}");
            };

            add(agent, &folders, &helper()).unwrap();
            assert_eq!(
                written(agent, &file).unwrap()["env"][bridge::KEY],
                helper().key
            );
            assert_eq!(read(&copy_of(&file, 0)), theirs, "{agent:?}");
            stays("connected");

            let mut again = helper();
            again.program = dir.join("gone");
            again.key = "dd".repeat(32);
            again.place = "ef56".into();
            add(agent, &folders, &again).unwrap();
            assert_eq!(
                written(agent, &file).unwrap()["env"][bridge::KEY],
                again.key
            );
            stays("connected again");

            let new = dir.join("new");
            super::mend(agent, &folders, None, (&new, "ef56"), |_| true);
            let command = &written(agent, &file).unwrap()["command"];
            assert_eq!(*command, *new.to_string_lossy(), "{agent:?}");
            stays("moved");
            // The other's key isn't this build's entry.
            let their_key = |key: &str| key == "ee".repeat(32);
            assert!(is_gone(agent, &folders, their_key), "{agent:?}");

            remove(agent, &folders).unwrap();
            assert_eq!(read(&file), theirs, "{agent:?}");
            assert!(
                !copy_of(&file, 0).exists(),
                "{agent:?}: it is what the file is"
            );
            stays("disconnected");
            remove(agent, &folders).unwrap();
            assert_eq!(read(&file), theirs, "{agent:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// The uninstaller's way out, where the other build's entry is just like
    /// this one's but for its name. Beside a Dev build the installed app's has
    /// its own key and program too: one with this connection's key is an older
    /// Dev build's, which goes as well
    /// ([`the_uninstaller_takes_out_an_older_entry_where_the_record_says`]).
    #[test]
    fn the_uninstaller_takes_out_only_this_builds_entry() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-side-by-side-out-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, before).unwrap();
            let mut ours = helper();
            ours.program = dir.join("EternalMonitor-host");
            add(agent, &folders, &ours).unwrap();
            let written = Written::of(agent, &folders, &ours.place);
            let text = std::fs::read_to_string(&file).unwrap();
            let installed_apps = Helper {
                program: "/opt/other/EternalMonitor-host".into(),
                place: "cd34".into(),
                key: "ee".repeat(32),
            };
            let same = match DEVELOPER {
                true => renamed(
                    &changed(agent, &text, Some(&installed_apps))
                        .unwrap()
                        .unwrap(),
                ),
                false => renamed(&text),
            };
            let both = match agent {
                Agent::Codex => {
                    let table = same.find(&format!("[mcp_servers.{OTHER}]")).unwrap();
                    format!("{text}\n{}", &same[table..])
                }
                _ => {
                    let mut both = parsed(&text);
                    let theirs = parsed(&same)["mcpServers"][OTHER].clone();
                    both["mcpServers"][OTHER] = theirs;
                    both.to_string()
                }
            };
            std::fs::write(&file, &both).unwrap();
            let kept = the_other_builds(agent, &file);
            assert!(kept.is_object(), "{agent:?} {both}");
            let is_ours = |key: &str| key == ours.key;
            let installed = (&*ours.program, ours.place.as_str());
            for record in [Some(&written), None] {
                std::fs::write(&file, &both).unwrap();
                remove_ours(agent, &folders, record, installed, is_ours).unwrap();
                let now = std::fs::read_to_string(&file).unwrap();
                assert!(entry_of(agent, &now).is_none(), "{agent:?} {now}");
                assert_eq!(the_other_builds(agent, &file), kept, "{agent:?} {now}");
                // Without a recorded location or our entry, the remaining
                // registration proves nothing about the original profile.
                assert!(remove_ours(agent, &folders, None, installed, is_ours).is_err());
                assert_eq!(std::fs::read_to_string(&file).unwrap(), now);
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// Claude Code keeps its settings itself: its command only ever hears
    /// this build's name.
    #[cfg(unix)]
    #[test]
    fn claude_codes_command_names_only_this_build() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, folders) = folder("connect-claude-code-name");
        let bin = dir.join(".local/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let claude = bin.join("claude");
        std::fs::write(&claude, "#!/bin/sh\necho \"$@\" >> seen.txt\n").unwrap();
        std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
        add(Agent::ClaudeCode, &folders, &helper()).unwrap();
        remove(Agent::ClaudeCode, &folders).unwrap();
        let seen = std::fs::read_to_string(dir.join("seen.txt")).unwrap();
        let said: Vec<Vec<&str>> = seen
            .lines()
            .map(|line| line.split(' ').take(3).collect())
            .collect();
        let removes = ["mcp", "remove", NAME];
        assert_eq!(said, [removes, ["mcp", "add", NAME], removes], "{seen}");
        assert!(!seen.split_whitespace().any(|word| word == OTHER), "{seen}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn text_of(file: &Path) -> String {
        std::fs::read_to_string(file).unwrap()
    }

    /// Claude Code's own file, with what it keeps besides.
    const CLAUDE_CODE: &str = "{\n  \"numStartups\": 3,\n  \"mcpServers\": {\n    \"docs\": {\n      \"type\": \"http\",\n      \"url\": \"https://example.com\"\n    }\n  },\n  \"projects\": {\n    \"/work\": {\n      \"mcpServers\": {}\n    }\n  }\n}\n";

    /// A made-up home where an older Dev build connected an agent, before it
    /// had a name of its own.
    struct Older {
        dir: PathBuf,
        folders: Folders,
        file: PathBuf,
        ours: Helper,
        /// The record of it.
        written: Written,
        /// The file with the entry under this build's name.
        named: String,
        /// The same with the other build's name, as it is now.
        legacy: String,
        /// The copy the older build made, with the other build's name.
        copy: Option<PathBuf>,
    }

    impl Older {
        fn installed(&self) -> (&Path, &str) {
            (&*self.ours.program, self.ours.place.as_str())
        }

        fn ours(&self) -> impl Fn(&str) -> bool + Copy + '_ {
            |key: &str| key == self.ours.key
        }

        /// The channel of the program that connected it, as the app finds it.
        fn was_at(&self) -> impl Fn(&Path) -> Option<String> + '_ {
            |old: &Path| (old == self.ours.program).then(|| self.ours.place.clone())
        }

        /// The entry was taken over: as this build writes it, and nothing more.
        fn taken_over(&self, agent: Agent) -> usize {
            let written = Some(&self.written);
            let taken = take_over_from(
                agent,
                &self.folders,
                written,
                self.installed(),
                &self.was_at(),
                self.ours(),
                OTHER,
            );
            assert_eq!(taken.1, None, "{agent:?}: the record stays as it is");
            taken.0
        }
    }

    /// `agent` connected as the app does it, in a file that was `before`:
    /// Claude Code's command as it writes its file. Then named as the other
    /// build names it.
    fn older(agent: Agent, name: &str, file: &str, before: &str) -> Older {
        let (dir, folders) = folder(name);
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, before).unwrap();
        let mut ours = helper();
        ours.program = dir.join("EternalMonitor-host");
        // It is still there.
        std::fs::write(&ours.program, "").unwrap();
        if agent == Agent::ClaudeCode {
            let text = changed(agent, before, Some(&ours)).unwrap().unwrap();
            let mut settings = parsed(&text);
            settings["mcpServers"][NAME]["type"] = "stdio".into();
            let text = serde_json::to_string_pretty(&settings).unwrap();
            std::fs::write(&file, text).unwrap();
        } else {
            add(agent, &folders, &ours).unwrap();
        }
        let written = Written::of(agent, &folders, &ours.place);
        assert_eq!(written.files, std::slice::from_ref(&file), "{agent:?}");
        assert!(written.entries[0].is_object(), "{agent:?}");
        // The person's comment beside it.
        let note = if comments(agent) { "// mine\n" } else { "" };
        let named = format!("{note}{}", text_of(&file));
        let legacy = renamed(&named);
        assert!(entry_of(agent, &legacy).is_none(), "{legacy}");
        assert!(whole_named(agent, &legacy, OTHER).is_some(), "{legacy}");
        std::fs::write(&file, &legacy).unwrap();
        let mut copy = None;
        if copy_of(&file, 0).exists() {
            let mut theirs = file.clone().into_os_string();
            theirs.push(OTHER_BEFORE);
            std::fs::rename(copy_of(&file, 0), &theirs).unwrap();
            copy = Some(theirs.into());
        }
        Older {
            dir,
            folders,
            file,
            ours,
            written,
            named,
            legacy,
            copy,
        }
    }

    fn with_claude_code() -> Vec<(Agent, &'static str, &'static str)> {
        let mut all = everyone().to_vec();
        all.push((Agent::ClaudeCode, ".claude.json", CLAUDE_CODE));
        all
    }

    /// An older Dev build wrote its entry under the installed app's name. It
    /// gets this build's, and nothing else changes: no comment, no copy, not
    /// where it is. Then the uninstaller still takes it out.
    #[test]
    fn an_older_entry_that_is_proven_ours_gets_this_builds_name() {
        for (at, (agent, file, before)) in with_claude_code().into_iter().enumerate() {
            let older = older(agent, &format!("connect-take-over-{at}"), file, before);
            let folder = older.file.parent().unwrap();
            let beside = files_in(folder);
            assert_eq!(older.taken_over(agent), 1, "{agent:?}");
            assert_eq!(text_of(&older.file), older.named, "{agent:?}");
            assert_eq!(files_in(folder), beside, "{agent:?}: no copy");
            if let Some(copy) = &older.copy {
                assert_eq!(text_of(copy), before, "{agent:?}: the older copy stays");
            }
            assert_eq!(older.taken_over(agent), 0, "{agent:?}: once");
            assert_eq!(text_of(&older.file), older.named, "{agent:?}");

            let (written, ours) = (Some(&older.written), older.ours());
            remove_ours(agent, &older.folders, written, older.installed(), ours).unwrap();
            let now = text_of(&older.file);
            assert!(entry_of(agent, &now).is_none(), "{agent:?} {now}");
            assert!(whole_named(agent, &now, OTHER).is_none(), "{agent:?} {now}");
            if agent == Agent::ClaudeCode {
                let (now, before) = (parsed(&now), parsed(before));
                assert_eq!(now["projects"], before["projects"]);
                assert_eq!(now["numStartups"], before["numStartups"]);
                assert_eq!(now["mcpServers"]["docs"], before["mcpServers"]["docs"]);
            } else {
                let note = if comments(agent) { "// mine\n" } else { "" };
                assert_eq!(now, format!("{note}{before}"), "{agent:?}");
            }
            if let Some(copy) = &older.copy {
                assert_eq!(text_of(copy), before, "{agent:?}: the older copy stays");
            }
            std::fs::remove_dir_all(&older.dir).unwrap();
        }
    }

    /// Where anything says the entry may not be this installation's, as it left
    /// it, the file stays letter for letter: the installed app's entry, another
    /// copy's, one someone changed, another profile's, and one beside which
    /// this build has one already.
    #[test]
    fn an_older_entry_that_may_not_be_ours_keeps_its_name() {
        let agents = [
            (Agent::Cursor, ".cursor/mcp.json", DOCS),
            everyone()[1],
            everyone()[4],
            (Agent::ClaudeCode, ".claude.json", CLAUDE_CODE),
        ];
        for (at, (agent, file, before)) in agents.into_iter().enumerate() {
            let older = older(agent, &format!("connect-not-taken-{at}"), file, before);
            let folder = older.file.parent().unwrap();
            let stays = |why: &str,
                         text: &str,
                         folders: &Folders,
                         written: Option<&Written>,
                         (program, place): (&Path, &str),
                         ours: &dyn Fn(&str) -> bool| {
                std::fs::write(&older.file, text).unwrap();
                let beside = files_in(folder);
                let was_at = older.was_at();
                let installed = (program, place);
                let taken =
                    take_over_from(agent, folders, written, installed, &was_at, ours, OTHER);
                assert_eq!(taken, (0, None), "{agent:?}: {why}");
                assert_eq!(text_of(&older.file), text, "{agent:?}: {why}");
                assert_eq!(files_in(folder), beside, "{agent:?}: {why}");
            };
            let (legacy, folders, written) = (&older.legacy, &older.folders, &older.written);
            let ours = older.ours();
            let installed = older.installed();

            stays(
                "the installed app's key",
                legacy,
                folders,
                Some(written),
                installed,
                &|_: &str| false,
            );
            let elsewhere = older.dir.join("Other/EternalMonitor-host");
            let program = (&*elsewhere, installed.1);
            stays(
                "another copy's program",
                legacy,
                folders,
                Some(written),
                program,
                &ours,
            );
            let place = (installed.0, "zz99");
            stays(
                "another copy's place",
                legacy,
                folders,
                Some(written),
                place,
                &ours,
            );
            stays("no record", legacy, folders, None, installed, &ours);
            let nothing = Written {
                entries: vec![Value::Null],
                ..written.clone()
            };
            stays(
                "not as the app left it",
                legacy,
                folders,
                Some(&nothing),
                installed,
                &ours,
            );
            let older_record = Written {
                entries: Vec::new(),
                ..written.clone()
            };
            stays(
                "an older record",
                legacy,
                folders,
                Some(&older_record),
                installed,
                &ours,
            );
            let mut later = written.clone();
            later.rest.insert("more".into(), json!(1));
            stays(
                "a later record",
                legacy,
                folders,
                Some(&later),
                installed,
                &ours,
            );
            let mut another_file = written.clone();
            let elsewhere = older.dir.join("Elsewhere").join(file);
            another_file.files = vec![elsewhere];
            stays(
                "another file",
                legacy,
                folders,
                Some(&another_file),
                installed,
                &ours,
            );

            let mut moved = folders.clone();
            let profile = older.dir.join("Profile");
            std::fs::create_dir_all(&profile).unwrap();
            moved.codex = Some(profile.clone());
            moved.gemini_home = Some(profile.clone());
            moved.claude_code = Some(profile);
            if agent != Agent::Cursor {
                stays(
                    "another profile",
                    legacy,
                    &moved,
                    Some(written),
                    installed,
                    &ours,
                );
            }

            let changed = if agent == Agent::Codex {
                format!("{legacy}enabled = false\n")
            } else {
                let plain = legacy.trim_start_matches("// mine\n");
                let mut settings = parsed(plain);
                settings["mcpServers"][OTHER]["disabled"] = true.into();
                serde_json::to_string_pretty(&settings).unwrap()
            };
            stays(
                "someone changed it",
                &changed,
                folders,
                Some(written),
                installed,
                &ours,
            );

            let both = if agent == Agent::Codex {
                format!("{legacy}\n[mcp_servers.{NAME}]\ncommand = \"x\"\n")
            } else {
                let plain = legacy.trim_start_matches("// mine\n");
                let mut settings = parsed(plain);
                settings["mcpServers"][NAME] = json!({"command": "x"});
                serde_json::to_string_pretty(&settings).unwrap()
            };
            stays(
                "this build has one",
                &both,
                folders,
                Some(written),
                installed,
                &ours,
            );

            // The program that connected it is gone now, and the app is
            // elsewhere: still nothing that isn't proven goes along.
            std::fs::remove_file(&older.ours.program).unwrap();
            let new = older.dir.join("New/EternalMonitor-host");
            let elsewhere = (&*new, "cd34");
            type Case<'a> = (
                &'a str,
                &'a String,
                &'a Folders,
                &'a Written,
                &'a dyn Fn(&str) -> bool,
            );
            let theirs = |_: &str| false;
            let cases: [Case; 6] = [
                ("the installed app's key", legacy, folders, written, &theirs),
                ("not as the app left it", legacy, folders, &nothing, &ours),
                ("an older record", legacy, folders, &older_record, &ours),
                ("a later record", legacy, folders, &later, &ours),
                ("someone changed it", &changed, folders, written, &ours),
                ("this build has one", &both, folders, written, &ours),
            ];
            for (why, text, folders, written, ours) in cases {
                let why = format!("{why}, the program gone");
                stays(&why, text, folders, Some(written), elsewhere, ours);
            }
            if agent != Agent::Cursor {
                let why = "another profile, the program gone";
                stays(why, legacy, &moved, Some(written), elsewhere, &ours);
            }
            // Its channel wasn't the one of the program that is gone.
            for channel in [None, Some("zz99")] {
                std::fs::write(&older.file, legacy).unwrap();
                let was_at = |_: &Path| channel.map(str::to_owned);
                let ours = older.ours();
                let taken = take_over_from(
                    agent,
                    folders,
                    Some(written),
                    elsewhere,
                    &was_at,
                    ours,
                    OTHER,
                );
                assert_eq!(taken, (0, None), "{agent:?}: {channel:?}");
                assert_eq!(text_of(&older.file), *legacy, "{agent:?}: {channel:?}");
            }
            std::fs::remove_dir_all(&older.dir).unwrap();
        }
    }

    /// Only a Dev build takes over the installed app's name: when it connects,
    /// and when it is uninstalled. The installed app leaves a Dev build's
    /// entry as it is.
    #[test]
    fn only_a_dev_build_takes_over_the_installed_apps_name() {
        assert_eq!(LEGACY, DEVELOPER.then_some(OTHER));
        assert_eq!(LEGACY, DEVELOPER.then_some("eternalmonitor"));
        for (at, (agent, file, before)) in with_claude_code().into_iter().enumerate() {
            let older = older(
                agent,
                &format!("connect-take-over-build-{at}"),
                file,
                before,
            );
            let (folders, written) = (&older.folders, Some(&older.written));
            let taken = take_over(
                agent,
                folders,
                written,
                older.installed(),
                &older.was_at(),
                older.ours(),
            );
            assert_eq!(taken, None, "{agent:?}: the record stays as it is");
            let now = text_of(&older.file);
            let expected = if DEVELOPER {
                &older.named
            } else {
                &older.legacy
            };
            assert_eq!(now, *expected, "{agent:?}");

            std::fs::write(&older.file, &older.legacy).unwrap();
            remove_ours(agent, folders, written, older.installed(), older.ours()).unwrap();
            let now = text_of(&older.file);
            assert!(entry_of(agent, &now).is_none(), "{agent:?} {now}");
            let left = whole_named(agent, &now, OTHER).is_some();
            assert_eq!(left, !DEVELOPER, "{agent:?} {now}");
            std::fs::remove_dir_all(&older.dir).unwrap();
        }
    }

    /// The agent saves its file while the entry gets its name: what it saved
    /// stays, and no copy is made.
    #[test]
    fn a_new_name_keeps_what_the_agent_saves_meanwhile() {
        let older = older(
            Agent::Cursor,
            "connect-take-over-meanwhile",
            ".cursor/mcp.json",
            DOCS,
        );
        let folder = older.file.parent().unwrap();
        let beside = files_in(folder);
        let settings = Settings::at(Agent::Cursor, older.file.clone(), &older.folders.home);
        let mut theirs = parsed(&older.legacy);
        theirs["new"] = 1.into();
        let theirs = theirs.to_string();
        let saved = std::cell::Cell::new(false);
        let went = settings.unwrap().change_alone(|text| {
            if !saved.replace(true) {
                std::fs::write(&older.file, &theirs).unwrap();
            }
            renamed_in(Agent::Cursor, text, OTHER)
        });
        assert!(went.unwrap().is_some());
        let now = parsed(&text_of(&older.file));
        assert_eq!(now["new"], 1, "{now}");
        assert!(now["mcpServers"][NAME].is_object(), "{now}");
        assert!(now["mcpServers"].get(OTHER).is_none(), "{now}");
        assert_eq!(files_in(folder), beside);
        std::fs::remove_dir_all(&older.dir).unwrap();
    }

    /// The app was moved and gave the agent its new place. What the record
    /// notes moves along, so that the uninstaller still takes the entry out.
    #[test]
    fn a_mended_entry_is_still_the_apps_for_the_uninstaller() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-mended-record-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, before).unwrap();
            let mut gone = helper();
            gone.program = dir.join("gone");
            add(agent, &folders, &gone).unwrap();
            let written = Written::of(agent, &folders, &gone.place);
            let new = dir.join("new");
            let ours = |key: &str| key == gone.key;
            let mended = super::mend(agent, &folders, Some(&written), (&new, "cd34"), ours);
            let mended = mended.unwrap_or_else(|| panic!("{agent:?}"));
            assert_eq!(mended.files, written.files);
            let made = &mended.entries[0];
            assert_eq!(made["command"], *new.to_string_lossy(), "{agent:?}");
            assert_eq!(made["args"], json!([bridge::ARG, "cd34"]), "{agent:?}");
            assert_eq!(
                made["env"][bridge::KEY],
                Value::Null,
                "no key in the record"
            );
            assert_eq!(*made, unkeyed(&whole(agent, &text_of(&file)).unwrap()));
            // Nothing more to mend.
            let again = super::mend(agent, &folders, Some(&mended), (&new, "cd34"), ours);
            assert_eq!(again, None, "{agent:?}");

            let installed = (&*new, "cd34");
            let stale = remove_ours(agent, &folders, Some(&written), installed, ours);
            assert!(stale.is_err(), "{agent:?}: the old record didn't know it");
            assert!(entry_of(agent, &text_of(&file)).is_some());
            remove_ours(agent, &folders, Some(&mended), installed, ours).unwrap();
            assert_eq!(text_of(&file), before, "{agent:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// What someone changed in the entry stays theirs when the app is moved:
    /// the record doesn't take it in, and the uninstaller leaves it.
    #[test]
    fn a_mended_entry_that_someone_changed_stays_theirs() {
        for (at, (agent, file, before)) in [everyone()[1], everyone()[2]].into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-mended-theirs-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, before).unwrap();
            let mut gone = helper();
            gone.program = dir.join("gone");
            add(agent, &folders, &gone).unwrap();
            let record = Written::of(agent, &folders, &gone.place);
            let text = text_of(&file);
            let changed = match agent {
                Agent::Codex => format!("{text}enabled = false\n"),
                _ => {
                    let mut settings = parsed(&text);
                    settings["mcpServers"][NAME]["disabled"] = true.into();
                    settings.to_string()
                }
            };
            std::fs::write(&file, &changed).unwrap();
            let (new, ours) = (dir.join("new"), |key: &str| key == gone.key);
            let mended = super::mend(agent, &folders, Some(&record), (&new, "cd34"), ours);
            assert_eq!(mended, None, "{agent:?}");
            let entry = written(agent, &file).unwrap();
            assert_eq!(
                entry["command"],
                *new.to_string_lossy(),
                "{agent:?}: mended"
            );
            let left = remove_ours(agent, &folders, Some(&record), (&new, "cd34"), ours);
            assert!(left.is_err(), "{agent:?}");
            assert!(entry_of(agent, &text_of(&file)).is_some(), "{agent:?}");

            // A record that noted nothing of it, of another file, or none.
            std::fs::write(&file, &text).unwrap();
            let nothing = Written {
                entries: vec![Value::Null],
                ..record.clone()
            };
            let another = Written {
                files: vec![dir.join("Elsewhere").join(file.file_name().unwrap())],
                ..record.clone()
            };
            for noted in [Some(&nothing), Some(&another), None] {
                std::fs::write(&file, &text).unwrap();
                let mended = super::mend(agent, &folders, noted, (&new, "cd34"), ours);
                assert_eq!(mended, None, "{agent:?} {noted:?}");
                let entry = written(agent, &file).unwrap();
                let expected = if noted == Some(&another) {
                    &gone.program
                } else {
                    &new
                };
                assert_eq!(entry["command"], *expected.to_string_lossy(), "{agent:?}");
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// `now` is `before` again, with the person's note beside it. Claude
    /// Code's file is written as JSON writes it, with what it keeps besides.
    fn is_as_before(agent: Agent, now: &str, before: &str) {
        if agent == Agent::ClaudeCode {
            let (now, before) = (parsed(now), parsed(before));
            for kept in ["projects", "numStartups", "mcpServers"] {
                assert_eq!(now[kept], before[kept], "{kept}");
            }
        } else {
            let note = if comments(agent) { "// mine\n" } else { "" };
            assert_eq!(now, format!("{note}{before}"), "{agent:?}");
        }
    }

    /// `text` with an entry of this build's name for `helper`, as the app
    /// writes it, or Claude Code's command.
    fn with_entry(agent: Agent, text: &str, helper: &Helper) -> String {
        let text = changed(agent, text, Some(helper)).unwrap().unwrap();
        if agent != Agent::ClaudeCode {
            return text;
        }
        let mut settings = parsed(&text);
        settings["mcpServers"][NAME]["type"] = "stdio".into();
        serde_json::to_string_pretty(&settings).unwrap()
    }

    /// An older Dev build's entry goes where the record says, without being
    /// named as this build's first: also when the uninstaller has another
    /// profile than the app, before the app was started again, and where this
    /// build has an entry of its own beside it. The installed app's stays.
    #[test]
    fn the_uninstaller_takes_out_an_older_entry_where_the_record_says() {
        for (at, (agent, file, before)) in with_claude_code().into_iter().enumerate() {
            let older = older(agent, &format!("connect-out-older-{at}"), file, before);
            let folder = older.file.parent().unwrap();
            let (legacy, written) = (&older.legacy, Some(&older.written));
            let out = |text: &str, folders: &Folders| {
                std::fs::write(&older.file, text).unwrap();
                let beside = files_in(folder);
                let installed = older.installed();
                let gone = remove_from(
                    agent,
                    folders,
                    written,
                    installed,
                    older.ours(),
                    Some(OTHER),
                );
                assert_eq!(gone, Ok(()), "{agent:?}");
                assert_eq!(files_in(folder), beside, "{agent:?}: no copy");
                let now = text_of(&older.file);
                assert!(whole_named(agent, &now, OTHER).is_none(), "{agent:?} {now}");
                let docs = |text: &str| whole_named(agent, text, "docs");
                assert_eq!(docs(&now), docs(before), "{agent:?} {now}");
                now
            };
            let mut elsewhere = older.folders.clone();
            let profile = older.dir.join("Profile");
            std::fs::create_dir_all(&profile).unwrap();
            elsewhere.codex = Some(profile.clone());
            elsewhere.gemini_home = Some(profile.clone());
            elsewhere.claude_code = Some(profile);
            for folders in [&older.folders, &elsewhere] {
                let now = out(legacy, folders);
                is_as_before(agent, &now, before);
            }

            // This build's name has the installed app's entry, or this
            // installation's as well.
            let installed_apps = Helper {
                program: older.dir.join("Installed/EternalMonitor-host"),
                place: "cd34".into(),
                key: "ee".repeat(32),
            };
            let theirs = with_entry(agent, legacy, &installed_apps);
            let now = out(&theirs, &older.folders);
            assert_eq!(whole(agent, &now), whole(agent, &theirs), "{agent:?}");
            let both = with_entry(agent, legacy, &older.ours);
            let now = out(&both, &older.folders);
            assert_eq!(whole(agent, &now), None, "{agent:?} {now}");
            if let Some(copy) = &older.copy {
                assert_eq!(text_of(copy), before, "{agent:?}: the older copy stays");
            }
            std::fs::remove_dir_all(&older.dir).unwrap();
        }
    }

    /// Where an older Dev build's entry may be this installation's, but isn't
    /// proven so, or can't be taken out, it stays letter for letter and the
    /// record with it. The installed app's own entry stays, and that is no
    /// failure.
    #[test]
    fn an_older_entry_that_is_not_proven_ours_stays_with_the_record() {
        for (at, (agent, file, before)) in with_claude_code().into_iter().enumerate() {
            let older = older(agent, &format!("connect-out-not-older-{at}"), file, before);
            let folder = older.file.parent().unwrap();
            let folders = &older.folders;
            let (legacy, written) = (&older.legacy, &older.written);
            let ours = older.ours();
            let out = |text: &str,
                       written: Option<&Written>,
                       installed: (&Path, &str),
                       ours: &dyn Fn(&str) -> bool| {
                std::fs::write(&older.file, text).unwrap();
                let beside = files_in(folder);
                let gone = remove_from(agent, folders, written, installed, ours, Some(OTHER));
                assert_eq!(text_of(&older.file), text, "{agent:?}");
                assert_eq!(files_in(folder), beside, "{agent:?}");
                gone
            };
            let installed = older.installed();
            let other_program = older.dir.join("Other/EternalMonitor-host");
            let other = (&*other_program, installed.1);
            let theirs = out(legacy, Some(written), other, &|_: &str| false);
            assert_eq!(theirs, Ok(()), "{agent:?}: the installed app's");

            if agent != Agent::Codex {
                for name in [NAME, OTHER] {
                    let text = if name == NAME { &older.named } else { legacy };
                    let key = format!("\"{name}\"");
                    let first = format!(r#"{key}: {{"command":"another program"}}, {key}"#);
                    let hidden = text.replacen(&key, &first, 1);
                    assert_ne!(&hidden, text);
                    assert!(out(&hidden, Some(written), installed, &ours).is_err());
                    // A duplicate cannot be classified as someone else's either.
                    assert!(out(&hidden, Some(written), other, &|_| false).is_err());
                }
            }

            let changed = if agent == Agent::Codex {
                format!("{legacy}enabled = false\n")
            } else {
                let plain = legacy.trim_start_matches("// mine\n");
                let mut settings = parsed(plain);
                settings["mcpServers"][OTHER]["disabled"] = true.into();
                serde_json::to_string_pretty(&settings).unwrap()
            };
            let nothing = Written {
                entries: vec![Value::Null],
                ..written.clone()
            };
            let older_record = Written {
                entries: Vec::new(),
                ..written.clone()
            };
            let new_program = older.dir.join("New/EternalMonitor-host");
            let moved = (&*new_program, "cd34");
            for (why, text, written, installed) in [
                ("someone changed it", &changed, Some(written), installed),
                ("another copy's program", legacy, Some(written), other),
                (
                    "another copy's place",
                    legacy,
                    Some(written),
                    (installed.0, "zz99"),
                ),
                ("not as the app left it", legacy, Some(&nothing), installed),
                ("an older record", legacy, Some(&older_record), installed),
                ("no record", legacy, None, installed),
            ] {
                let gone = out(text, written, installed, &ours);
                assert!(gone.is_err(), "{agent:?}: {why}");
            }
            // It can't be written.
            std::fs::write(&older.file, legacy).unwrap();
            let rights = std::fs::metadata(&older.file).unwrap().permissions();
            let mut read_only = rights.clone();
            read_only.set_readonly(true);
            std::fs::set_permissions(&older.file, read_only).unwrap();
            let beside = files_in(folder);
            let gone = remove_from(agent, folders, Some(written), installed, ours, Some(OTHER));
            assert_eq!(gone, Err(Failed::ReadOnly), "{agent:?}");
            assert_eq!(text_of(&older.file), *legacy, "{agent:?}");
            assert_eq!(files_in(folder), beside, "{agent:?}");
            std::fs::set_permissions(&older.file, rights).unwrap();
            // The app was moved, and its program is gone: only the app itself
            // proves it its own, at its next start.
            std::fs::remove_file(&older.ours.program).unwrap();
            let gone = out(legacy, Some(written), moved, &ours);
            assert!(gone.is_err(), "{agent:?}: moved");
            std::fs::remove_dir_all(&older.dir).unwrap();
        }
    }

    /// An older Dev build connected the agent, and its program is gone: the
    /// app was moved, or a new one is elsewhere. The entry gets this build's
    /// name, program and place, and the record follows, so that the
    /// uninstaller takes it out.
    #[test]
    fn an_older_entry_of_a_program_that_is_gone_moves_along() {
        for (at, (agent, file, before)) in with_claude_code().into_iter().enumerate() {
            let older = older(
                agent,
                &format!("connect-take-over-moved-{at}"),
                file,
                before,
            );
            std::fs::remove_file(&older.ours.program).unwrap();
            let folder = older.file.parent().unwrap();
            let beside = files_in(folder);
            let new = older.dir.join("New/EternalMonitor-host");
            let taken = take_over_from(
                agent,
                &older.folders,
                Some(&older.written),
                (&new, "cd34"),
                &older.was_at(),
                older.ours(),
                OTHER,
            );
            let (1, Some(record)) = taken.clone() else {
                panic!("{agent:?}: {taken:?}");
            };
            let moved = Helper {
                program: new.clone(),
                place: "cd34".into(),
                key: older.ours.key.clone(),
            };
            let now = text_of(&older.file);
            let expected = changed(agent, &older.named, Some(&moved)).unwrap().unwrap();
            assert_eq!(now, expected, "{agent:?}");
            assert_eq!(files_in(folder), beside, "{agent:?}: no copy");
            assert_eq!(record.files, older.written.files);
            let made = &record.entries[0];
            assert_eq!(made["command"], *new.to_string_lossy(), "{agent:?}");
            assert_eq!(made["args"], json!([bridge::ARG, "cd34"]), "{agent:?}");
            assert_eq!(
                made["env"][bridge::KEY],
                Value::Null,
                "no key in the record"
            );
            assert_eq!(*made, unkeyed(&whole(agent, &now).unwrap()), "{agent:?}");
            let again = take_over_from(
                agent,
                &older.folders,
                Some(&record),
                (&new, "cd34"),
                &older.was_at(),
                older.ours(),
                OTHER,
            );
            assert_eq!(again, (0, None), "{agent:?}: once");

            let ours = older.ours();
            remove_from(
                agent,
                &older.folders,
                Some(&record),
                (&new, "cd34"),
                ours,
                Some(OTHER),
            )
            .unwrap();
            is_as_before(agent, &text_of(&older.file), before);
            std::fs::remove_dir_all(&older.dir).unwrap();
        }
    }

    /// The app gave the agent its new place, and the record of that couldn't
    /// be saved. At the next start the record notes the entry as it is, only
    /// where nothing says it may be somebody else's, and the uninstaller then
    /// takes it out.
    #[test]
    fn an_entry_whose_new_place_the_record_missed_is_noted_again() {
        for (at, (agent, file, before)) in everyone().into_iter().enumerate() {
            let (dir, folders) = folder(&format!("connect-reconcile-{at}"));
            let file = dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, before).unwrap();
            let mut gone = helper();
            gone.program = dir.join("gone");
            add(agent, &folders, &gone).unwrap();
            let record = Written::of(agent, &folders, &gone.place);
            let (new, ours) = (dir.join("new"), |key: &str| key == gone.key);
            let installed = (&*new, "cd34");
            let mended = super::mend(agent, &folders, Some(&record), installed, ours);
            let mended = mended.unwrap_or_else(|| panic!("{agent:?}"));
            let was_at = |old: &Path| (old == gone.program).then(|| gone.place.clone());
            let known = |folders: &Folders,
                         record: &Written,
                         installed: (&Path, &str),
                         was_at: &dyn Fn(&Path) -> Option<String>,
                         ours: &dyn Fn(&str) -> bool| {
                reconcile(agent, folders, Some(record), installed, was_at, ours)
            };
            let noted = known(&folders, &record, installed, &was_at, &ours);
            assert_eq!(noted.as_ref(), Some(&mended), "{agent:?}");
            let again = known(&folders, &mended, installed, &was_at, &ours);
            assert_eq!(again, None, "{agent:?}: nothing more");
            assert!(remove_ours(agent, &folders, Some(&record), installed, ours).is_err());

            // Where anything says otherwise the record stays as it is.
            let elsewhere = dir.join("elsewhere");
            let nothing = Written {
                entries: vec![Value::Null],
                ..record.clone()
            };
            let mut moved = folders.clone();
            let profile = dir.join("Profile");
            std::fs::create_dir_all(&profile).unwrap();
            moved.codex = Some(profile.clone());
            moved.copilot = Some(profile.clone());
            moved.gemini_home = Some(profile);
            let none = |_: &Path| -> Option<String> { None };
            let zz = |_: &Path| Some("zz99".to_owned());
            let theirs = |_: &str| false;
            type Case<'a> = (
                &'a str,
                &'a Written,
                (&'a Path, &'a str),
                &'a dyn Fn(&Path) -> Option<String>,
                &'a dyn Fn(&str) -> bool,
            );
            let cases: [Case; 6] = [
                ("no channel known", &record, installed, &none, &ours),
                ("another channel", &record, installed, &zz, &ours),
                ("another key", &record, installed, &was_at, &theirs),
                (
                    "another program",
                    &record,
                    (&*elsewhere, "cd34"),
                    &was_at,
                    &ours,
                ),
                ("another place", &record, (&*new, "zz99"), &was_at, &ours),
                (
                    "not as the app left it",
                    &nothing,
                    installed,
                    &was_at,
                    &ours,
                ),
            ];
            for (why, record, installed, was_at, ours) in cases {
                let noted = known(&folders, record, installed, was_at, ours);
                assert_eq!(noted, None, "{agent:?}: {why}");
            }
            if matches!(agent, Agent::Codex | Agent::VsCode | Agent::GeminiCli) {
                let noted = known(&moved, &record, installed, &was_at, &ours);
                assert_eq!(noted, None, "{agent:?}: another profile");
            }
            // The program it had is there again: another copy's, say.
            std::fs::write(&gone.program, "").unwrap();
            assert_eq!(known(&folders, &record, installed, &was_at, &ours), None);
            std::fs::remove_file(&gone.program).unwrap();
            // Someone changed it since.
            let text = text_of(&file);
            let changed = match agent {
                Agent::Codex => format!("{text}enabled = false\n"),
                _ => {
                    let mut settings = parsed(&text);
                    settings["mcpServers"][NAME]["disabled"] = true.into();
                    settings.to_string()
                }
            };
            std::fs::write(&file, &changed).unwrap();
            assert_eq!(known(&folders, &record, installed, &was_at, &ours), None);
            std::fs::write(&file, &text).unwrap();

            let noted = known(&folders, &record, installed, &was_at, &ours).unwrap();
            remove_ours(agent, &folders, Some(&noted), installed, ours).unwrap();
            assert_eq!(text_of(&file), before, "{agent:?}");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
