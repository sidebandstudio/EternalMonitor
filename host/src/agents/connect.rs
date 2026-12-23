//! Puts this program into an agent's own settings, and takes it out again.
//!
//! Claude reads a file, where only this program's entry is touched. Claude
//! Code keeps its settings itself, so its own command changes them.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{bridge, Agent};

mod entry;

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
}

/// Why an agent's settings weren't changed.
#[derive(Debug, PartialEq, Eq)]
pub enum Failed {
    /// Its file may not be written, and stays as it is.
    ReadOnly,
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
        Agent::Claude => change_files(folders, Some(helper)),
        Agent::ClaudeCode => {
            let claude = folders.claude_code().ok_or("no claude command")?;
            // It refuses a name it has.
            let _ = run(&claude, &folders.home, &removal());
            Ok(run(&claude, &folders.home, &helper.command())?)
        }
    }
}

pub fn remove(agent: Agent, folders: &Folders) -> Result<(), Failed> {
    match agent {
        Agent::Claude => change_files(folders, None),
        Agent::ClaudeCode => {
            let claude = folders.claude_code().ok_or("no claude command")?;
            Ok(run(&claude, &folders.home, &removal())?)
        }
    }
}

fn removal() -> Vec<String> {
    ["mcp", "remove", NAME, "--scope", "user"]
        .map(str::to_owned)
        .into()
}

fn change_files(folders: &Folders, helper: Option<&Helper>) -> Result<(), Failed> {
    let found = folders.claude();
    if found.is_empty() {
        return Err("no settings folder of Claude".into());
    }
    for folder in found {
        change_file(&folder.join(FILE), helper)?;
    }
    Ok(())
}

fn change_file(path: &Path, helper: Option<&Helper>) -> Result<(), Failed> {
    // A link stays one.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let before = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error.into()),
    };
    let Some(after) = entry::changed(&before, helper)? else {
        return Ok(());
    };
    // Replacing a file works also where writing to it doesn't.
    match std::fs::OpenOptions::new().append(true).open(&path) {
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Err(Failed::ReadOnly),
        _ => Ok(super::replace_file(&path, after.as_bytes())?),
    }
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
            path: Vec::new(),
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
    fn a_file_that_may_not_be_written_stays_and_nothing_is_left_beside_it() {
        let (dir, folders) = folder("connect-read-only");
        let claude = dir.join("Roaming/Claude");
        std::fs::create_dir_all(&claude).unwrap();
        let file = claude.join(FILE);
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
        let file = claude.join(FILE);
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
        let file = claude.join(FILE);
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
