//! Puts this program into an agent's own settings, and takes it out again.
//!
//! Claude reads a file, where only this program's entry is touched. Claude
//! Code keeps its settings itself, so its own command changes them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::{bridge, Agent};

/// This program's name in an agent's settings.
const NAME: &str = "eternalmonitor";
const FILE: &str = "claude_desktop_config.json";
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
}

impl Folders {
    pub fn of_this_user() -> Option<Self> {
        let folder = |name| std::env::var_os(name).map(PathBuf::from);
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

    fn claude_code(&self) -> Option<PathBuf> {
        let names: &[&str] = if cfg!(windows) {
            &["claude.exe", "claude.cmd"]
        } else {
            &["claude"]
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

    /// Whether `agent` is on this computer.
    pub fn has(&self, agent: Agent) -> bool {
        match agent {
            Agent::Claude => !self.claude().is_empty(),
            Agent::ClaudeCode => self.claude_code().is_some(),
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
    fn entry(&self) -> Value {
        json!({
            "command": self.program.to_string_lossy(),
            "args": [bridge::ARG, self.place],
            "env": {bridge::KEY: self.key},
        })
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

    /// The same as one line for a terminal. A path is the only part that can
    /// hold a space.
    pub fn line(&self) -> String {
        let quoted = format!("\"{}\"", self.program.to_string_lossy());
        let program = self.program.to_string_lossy();
        let args =
            self.command()
                .into_iter()
                .map(|arg| if arg == program { quoted.clone() } else { arg });
        std::iter::once("claude".to_owned())
            .chain(args)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The error is for the log.
pub fn add(agent: Agent, folders: &Folders, helper: &Helper) -> Result<(), String> {
    match agent {
        Agent::Claude => change_files(folders, Some(helper)),
        Agent::ClaudeCode => {
            let claude = folders.claude_code().ok_or("no claude command")?;
            // It refuses a name it has.
            let _ = run(&claude, &folders.home, &removal());
            run(&claude, &folders.home, &helper.command())
        }
    }
}

pub fn remove(agent: Agent, folders: &Folders) -> Result<(), String> {
    match agent {
        Agent::Claude => change_files(folders, None),
        Agent::ClaudeCode => {
            let claude = folders.claude_code().ok_or("no claude command")?;
            run(&claude, &folders.home, &removal())
        }
    }
}

fn removal() -> Vec<String> {
    ["mcp", "remove", NAME, "--scope", "user"]
        .map(str::to_owned)
        .into()
}

fn change_files(folders: &Folders, helper: Option<&Helper>) -> Result<(), String> {
    let found = folders.claude();
    if found.is_empty() {
        return Err("no settings folder of Claude".into());
    }
    for folder in found {
        change_file(&folder.join(FILE), helper).map_err(|error| format!("{FILE}: {error}"))?;
    }
    Ok(())
}

fn change_file(path: &Path, helper: Option<&Helper>) -> Result<(), String> {
    // A link stays one.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let before = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.to_string()),
    };
    match changed(&before, helper)? {
        Some(after) => super::replace_file(&path, &after).map_err(|error| error.to_string()),
        None => Ok(()),
    }
}

/// `text` with this program's entry set or gone, and everything else as it
/// was. `None` when nothing changes. A file that isn't as expected is left
/// alone.
fn changed(text: &str, helper: Option<&Helper>) -> Result<Option<String>, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut settings: Map<String, Value> = if text.trim().is_empty() {
        Map::new()
    } else {
        serde_json::from_str(text).map_err(|error| error.to_string())?
    };
    match helper {
        Some(helper) => {
            let servers = settings
                .entry("mcpServers")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or("mcpServers is no object")?;
            servers.insert(NAME.into(), helper.entry());
        }
        None => {
            let servers = settings
                .get_mut("mcpServers")
                .and_then(Value::as_object_mut);
            if servers.and_then(|servers| servers.remove(NAME)).is_none() {
                return Ok(None);
            }
        }
    }
    serde_json::to_string_pretty(&settings)
        .map(Some)
        .map_err(|error| error.to_string())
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

    #[test]
    fn only_this_programs_entry_changes_in_claudes_settings() {
        let before = r#"{"theme":"dark","mcpServers":{"files":{"command":"npx","args":["-y"]}}}"#;
        let with = changed(before, Some(&helper())).unwrap().unwrap();
        let mut now = parsed(&with);
        let entry = now["mcpServers"].as_object_mut().unwrap().remove(NAME);
        assert_eq!(now, parsed(before));
        let entry = entry.unwrap();
        assert_eq!(entry["args"], json!(["--agent", "ab12"]));
        assert_eq!(entry["env"]["ETERNAL_AGENT_KEY"], "0f".repeat(32));

        let without = changed(&with, None).unwrap().unwrap();
        assert_eq!(parsed(&without), parsed(before));
        assert_eq!(changed(before, None), Ok(None), "nothing to take out");
    }

    #[test]
    fn settings_that_are_empty_get_the_entry_and_broken_ones_are_left_alone() {
        for empty in ["", " \n", "{}", "\u{feff}{}"] {
            let with = changed(empty, Some(&helper())).unwrap().unwrap();
            assert!(parsed(&with)["mcpServers"][NAME].is_object(), "{empty:?}");
        }
        for broken in ["{", "[]", r#"{"mcpServers":[]}"#, "// a note\n{}"] {
            assert!(changed(broken, Some(&helper())).is_err(), "{broken:?}");
        }
    }

    #[test]
    fn both_kinds_of_claude_are_found_and_changed() {
        let dir = std::env::temp_dir().join(format!("em-connect-{}", std::process::id()));
        let folders = Folders {
            home: dir.clone(),
            settings: dir.join("Roaming"),
            local: Some(dir.join("Local")),
            path: Vec::new(),
        };
        assert!(!folders.has(Agent::Claude));
        assert!(add(Agent::Claude, &folders, &helper()).is_err());
        let plain = dir.join("Roaming/Claude");
        let store = dir.join("Local/Packages/Claude_test/LocalCache/Roaming/Claude");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join(FILE), r#"{"theme":"dark"}"#).unwrap();
        assert!(folders.has(Agent::Claude));

        add(Agent::Claude, &folders, &helper()).unwrap();
        for folder in [&plain, &store] {
            let text = std::fs::read_to_string(folder.join(FILE)).unwrap();
            assert!(parsed(&text)["mcpServers"][NAME].is_object());
        }
        remove(Agent::Claude, &folders).unwrap();
        let text = std::fs::read_to_string(store.join(FILE)).unwrap();
        assert_eq!(parsed(&text), json!({"theme": "dark", "mcpServers": {}}));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_line_to_copy_is_the_command_the_app_runs() {
        assert_eq!(
            helper().line(),
            format!(
                "claude mcp add eternalmonitor --scope user --env ETERNAL_AGENT_KEY={} -- \"C:\\Program Files\\EternalMonitor\\EternalMonitor-host.exe\" --agent ab12",
                "0f".repeat(32)
            )
        );
    }
}
