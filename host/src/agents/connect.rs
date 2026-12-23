//! Puts this program into an agent's own settings, and takes it out again.
//!
//! Most read a file, where only this program's entry is touched. Claude Code
//! keeps its settings itself, so its own command changes them. Where each
//! looks, and what it reads there, is in docs/ai-agents.md.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tracing::{info, warn};

use super::{bridge, Agent};

mod codex;
mod entry;

/// This program's name in an agent's settings.
const NAME: &str = "eternalmonitor";
/// Added to the name of an agent's file: how that was before this program's
/// entry came into it.
const BEFORE: &str = ".before-eternalmonitor";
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
}

impl Folders {
    pub fn of_this_user() -> Option<Self> {
        let folder = |name| std::env::var_os(name).map(PathBuf::from);
        let moved = |name| folder(name).filter(|folder| folder.is_absolute());
        let home = folder(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
        let path = std::env::var_os("PATH").unwrap_or_default();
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
        _ => change_files(agent, folders, Some(helper)),
    }
}

pub fn remove(agent: Agent, folders: &Folders) -> Result<(), Failed> {
    match agent {
        Agent::ClaudeCode => {
            let claude = folders.command("claude").ok_or("no claude command")?;
            Ok(run(&claude, &folders.home, &removal())?)
        }
        // Nobody knows where its settings are.
        Agent::Other => Ok(()),
        _ => change_files(agent, folders, None),
    }
}

/// Where this program isn't any more in `agent`'s settings, it gets its new
/// place. `ours` says whether a key is the one the agent got. A program that is
/// still where an entry says is left there: it can be another copy.
pub(super) fn mend(
    agent: Agent,
    folders: &Folders,
    (program, place): (&Path, &str),
    ours: impl Fn(&str) -> bool,
) {
    for file in folders.files(agent) {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let entry = match agent {
            Agent::Codex => codex::of(&text),
            _ => entry::of(&text, comments(agent)),
        };
        let Some(entry) = entry else { continue };
        let (Some(command), Some(key)) = (
            entry["command"].as_str(),
            entry["env"][bridge::KEY].as_str(),
        ) else {
            continue;
        };
        if Path::new(command) == program || Path::new(command).exists() || !ours(key) {
            continue;
        }
        let helper = Helper {
            program: program.into(),
            place: place.into(),
            key: key.into(),
        };
        match change_file(agent, &file, Some(&helper)) {
            Ok(()) => info!(agent = agent.name(), "The AI agent has the new place"),
            Err(error) => warn!(
                agent = agent.name(),
                ?error,
                "The AI agent has the old place"
            ),
        }
    }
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

fn change_files(agent: Agent, folders: &Folders, helper: Option<&Helper>) -> Result<(), Failed> {
    let found = folders.files(agent);
    if found.is_empty() {
        return Err("no settings folder of this agent".into());
    }
    for file in found {
        change_file(agent, &file, helper)?;
    }
    Ok(())
}

fn change_file(agent: Agent, path: &Path, helper: Option<&Helper>) -> Result<(), Failed> {
    // A link stays one.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let before = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) if error.kind() == ErrorKind::InvalidData => {
            return Err(Failed::Unreadable(error.to_string()))
        }
        Err(error) => return Err(error.into()),
    };
    let after = match agent {
        Agent::Codex => codex::changed(&before, helper),
        _ => {
            let entry = helper.map(|helper| helper.entry(agent));
            entry::changed(&before, entry.as_ref(), comments(agent))
        }
    };
    let Some(after) = after.map_err(Failed::Unreadable)? else {
        return Ok(());
    };
    // Replacing a file works also where writing to it doesn't.
    match std::fs::OpenOptions::new().append(true).open(&path) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => return Err(Failed::ReadOnly),
        _ => super::replace_file(&path, after.as_bytes())?,
    }
    let had_ours = match agent {
        Agent::Codex => codex::of(&before).is_some(),
        _ => entry::of(&before, comments(agent)).is_some(),
    };
    if helper.is_some() && !had_ours && !before.is_empty() {
        let mut copy = path.into_os_string();
        copy.push(BEFORE);
        if let Err(error) = super::replace_file(Path::new(&copy), before.as_bytes()) {
            warn!(agent = agent.name(), %error, "No copy of the AI agent's old settings");
        }
    }
    Ok(())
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
        let text = std::fs::read_to_string(file).unwrap();
        match agent {
            Agent::Codex => codex::of(&text),
            _ => entry::of(&text, comments(agent)),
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
            let mut copy = file.clone().into_os_string();
            copy.push(BEFORE);
            let copy = PathBuf::from(copy);
            assert_eq!(std::fs::read_to_string(&copy).unwrap(), before);

            remove(agent, &folders).unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
            remove(agent, &folders).unwrap();
            assert_eq!(std::fs::read_dir(its).unwrap().count(), 2, "and the copy");

            // It is there and has no file yet. Gemini CLI is known by it.
            if agent != Agent::GeminiCli {
                std::fs::remove_file(&file).unwrap();
                std::fs::remove_file(&copy).unwrap();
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
        std::fs::write(new.join(".gemini/settings.json"), "").unwrap();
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
            let mend = |ours: bool| super::mend(agent, &folders, (&new, "cd34"), |_| ours);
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
            assert!(matches!(added, Err(Failed::Other(_))), "{added:?}");
            drop(held);
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
        assert_eq!(std::fs::read_dir(&claude).unwrap().count(), 1);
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

    #[test]
    fn the_line_to_copy_is_the_command_the_app_runs() {
        assert_eq!(
            helper().line(),
            format!(
                "claude mcp add eternalmonitor --scope user --env ETERNAL_AGENT_KEY={} \"--\" \"C:\\Program Files\\EternalMonitor\\EternalMonitor-host.exe\" --agent ab12",
                "0f".repeat(32)
            )
        );
    }
}
