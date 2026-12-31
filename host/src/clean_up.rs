//! What the app made for the person who uses it, taken away for the
//! uninstaller.
//!
//! The uninstaller runs as administrator, maybe with somebody else's password.
//! So it starts this program once as the person at the screen, without those
//! rights (installer/scripts/clean-up.ps1): after it closed the app, before it
//! removes a file. What means nothing without the program always goes, the
//! settings and paired devices only if the person said so. This start does
//! nothing else, and ends within [`WITHIN`].
//!
//! Meanwhile the program has another name ([`RENAMED`]), so that no AI agent
//! starts its helper again.
//!
//! Setup never starts it, so an update or a repair loses nothing.
//!
//! On Linux `scripts/install-linux.py --uninstall` starts it the same way, as
//! the person, before it removes the program. There only the AI agents are
//! disconnected: the settings and paired devices stay, and nothing else was
//! made.
// Linux uses only the agents' part.
#![cfg_attr(not(any(windows, test)), allow(dead_code))]

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::agents::{connect, Agent, Agents};

/// The uninstaller's first argument.
pub const ARG: &str = "--clean-up";
/// The second one: the settings and paired devices go too.
pub const SETTINGS: &str = "settings";
/// The program's name as installed, which the start entry and the graphics
/// card choice carry.
const INSTALLED: &str = "EternalMonitor-host.exe";
/// Its name while the uninstaller works (installer/EternalMonitor.iss).
const RENAMED: &str = "EternalMonitor-uninstall.exe";
/// Longest this start takes. The script waits a little longer.
pub const WITHIN: Duration = Duration::from_secs(25);

/// The exit code when something stayed that means nothing without the program.
/// Not 1: PowerShell says that when it can't run the script.
const LEFT_SOMETHING: i32 = 3;
/// The exit code when settings or pairings stayed that should have gone.
const LEFT_SETTINGS: i32 = 2;
/// Another program, a virus scanner say, can hold a file for a moment.
const TRIES: usize = 10;
const BETWEEN: Duration = Duration::from_millis(200);

/// Where the app keeps what belongs to one person.
struct Person {
    /// `%APPDATA%\EternalMonitor`: settings, logs and everything else.
    settings: PathBuf,
    /// `%LOCALAPPDATA%\EternalMonitor`: the pairings and downloaded updates.
    local: PathBuf,
    /// Where AI agents keep their own settings.
    agents: connect::Folders,
    /// The installed program, which the agents' entries start.
    program: PathBuf,
}

/// What Windows keeps of the app for one person.
trait Registry {
    /// An output that is silent because the sound was on the device when the
    /// app was ended by force: only the app knows that.
    fn play_again(&mut self) -> Result<(), String>;
    /// Start with Windows, and the graphics card the app runs on.
    fn forget_app(&mut self) -> Result<(), String>;
    /// The camera in the lists of this person's programs. Only who made it can
    /// take it away.
    fn forget_camera(&mut self) -> Result<(), String>;
    /// What opens the pairings.
    fn forget_pairings(&mut self) -> Result<(), String>;
}

fn clean_up(person: &Person, registry: &mut dyn Registry, settings: bool) -> i32 {
    let app = [
        // Before its note goes with the settings.
        registry.play_again().is_ok(),
        registry.forget_app().is_ok(),
        registry.forget_camera().is_ok(),
        disconnect_agents(&person.settings, &person.agents, &person.program),
        remove(&person.local.join("updates")).is_ok(),
    ];
    let mut code = 0;
    if app.contains(&false) {
        code = LEFT_SOMETHING;
    }
    if settings {
        let gone = [
            registry.forget_pairings().is_ok(),
            remove(&person.local).is_ok(),
            remove(&person.settings).is_ok(),
        ];
        if gone.contains(&false) {
            code = LEFT_SETTINGS;
        }
    } else {
        // Only when nothing is in it.
        let _ = std::fs::remove_dir(&person.local);
    }
    code
}

/// Takes `program` out of the agents it was connected to: they would look for
/// it in vain. Only its own entries as the app left them, where it wrote them
/// ([`connect::remove_ours`]), and without starting any agent's program.
/// False if one of them kept it, or nobody can tell: that agent stays in the
/// record, for the person to look at.
fn disconnect_agents(settings: &Path, folders: &connect::Folders, program: &Path) -> bool {
    let agents = Agents::default();
    agents.open(settings, String::new());
    let Some(place) = crate::agents::channel::place_for(program, settings) else {
        return false;
    };
    let mut all = true;
    for agent in Agent::ALL {
        let Some(connection) = agents.connection(agent) else {
            continue;
        };
        let written = connection.written.as_ref();
        let ours = |key: &str| connection.has(key);
        if connect::remove_ours(agent, folders, written, (program, &place), ours).is_ok() {
            agents.disconnected(agent);
        } else {
            all = false;
        }
    }
    all
}

/// The installed program that the one at `exe` is: itself, or the one it was
/// before the uninstaller renamed it. Never a program somebody names.
fn installed(exe: &Path) -> PathBuf {
    if exe.file_name().is_some_and(|name| name == RENAMED) {
        exe.with_file_name(INSTALLED)
    } else {
        exe.to_owned()
    }
}

/// Removes `folder` with what is in it, if it is there. A link to somewhere
/// else stays, and so does what is there.
fn remove(folder: &Path) -> io::Result<()> {
    if folder.is_symlink() {
        return Err(io::Error::other("a link"));
    }
    let mut tries = 1;
    loop {
        match std::fs::remove_dir_all(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) if tries < TRIES => std::thread::sleep(BETWEEN),
            done => return done,
        }
        tries += 1;
    }
}

/// Does what [`ARG`] asks for, when this process was started with it, and ends
/// it.
#[cfg(windows)]
pub fn run_if_requested() {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|arg| arg != ARG) {
        return;
    }
    let settings = args.next().is_some_and(|arg| arg == SETTINGS);
    let (done, code) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let code = this_person().map_or(LEFT_SETTINGS, |person| {
            clean_up(&person, &mut windows_registry::Own, settings)
        });
        let _ = done.send(code);
    });
    let late = if settings {
        LEFT_SETTINGS
    } else {
        LEFT_SOMETHING
    };
    std::process::exit(code.recv_timeout(WITHIN).unwrap_or(late));
}

/// The same on Linux, where only the AI agents are disconnected. The uninstall
/// script reads [`LEFT_SOMETHING`] as an agent that kept this program.
#[cfg(target_os = "linux")]
pub fn run_if_requested() {
    if std::env::args_os().nth(1).is_none_or(|arg| arg != ARG) {
        return;
    }
    let (done, code) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let settings = crate::settings::app_data_dir();
        let folders = connect::Folders::of_this_user();
        let program = std::env::current_exe().ok();
        let all = match (settings, folders, program) {
            (Some(settings), Some(folders), Some(program)) => {
                disconnect_agents(&settings, &folders, &program)
            }
            _ => false,
        };
        let _ = done.send(if all { 0 } else { LEFT_SOMETHING });
    });
    std::process::exit(code.recv_timeout(WITHIN).unwrap_or(LEFT_SOMETHING));
}

#[cfg(windows)]
fn this_person() -> Option<Person> {
    Some(Person {
        settings: crate::settings::app_data_dir()?,
        local: crate::transport::v3::store_dir()?.parent()?.to_owned(),
        agents: connect::Folders::of_this_user()?,
        program: installed(&std::env::current_exe().ok()?),
    })
}

#[cfg(windows)]
mod windows_registry {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};

    use crate::camera::pc_camera::{self, Problem};
    use crate::gpu_preference::{OwnValue, PreferenceStore};

    /// Windows' camera service may hang, and the rest has to go, too.
    const CAMERA_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

    pub(super) struct Own;

    /// Windows' sound service may hang, too.
    const SOUND_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);

    impl super::Registry for Own {
        fn play_again(&mut self) -> Result<(), String> {
            let (done, plays) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                done.send(crate::audio::quiet::play_for_good(SOUND_WITHIN / 2))
            });
            match plays.recv_timeout(SOUND_WITHIN) {
                Ok(true) => Ok(()),
                other => Err(format!("{other:?}")),
            }
        }

        fn forget_app(&mut self) -> Result<(), String> {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let exe = super::installed(&exe);
            let start = crate::autostart::forget(&exe);
            let mut card = OwnValue::of(&exe);
            if card.read()?.is_some() {
                card.write(None)?;
            }
            start
        }

        fn forget_camera(&mut self) -> Result<(), String> {
            let (done, gone) = std::sync::mpsc::channel();
            std::thread::spawn(move || done.send(pc_camera::make(false).map(drop)));
            match gone.recv_timeout(CAMERA_WITHIN) {
                Ok(Ok(()) | Err(Problem::NotHere | Problem::Arm)) => Ok(()),
                other => Err(format!("{other:?}")),
            }
        }

        fn forget_pairings(&mut self) -> Result<(), String> {
            let (ours, _) = crate::transport::v3::KEYRING_SUBKEY
                .rsplit_once('\\')
                .ok_or("no key")?;
            // SAFETY: the name is NUL-terminated and outlives the call.
            match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(ours)) } {
                ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
                status => Err(format!("{status:?}")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::connect::NAME;
    use serde_json::json;

    #[derive(Default)]
    struct Fake {
        /// The settings were still there when the sound came back.
        plays_again: bool,
        settings: Option<PathBuf>,
        app_forgotten: bool,
        camera_forgotten: bool,
        camera_stays: bool,
        pairings_forgotten: bool,
        refuses: bool,
    }

    impl Registry for Fake {
        fn play_again(&mut self) -> Result<(), String> {
            self.plays_again = self.settings.as_ref().is_none_or(|it| it.exists());
            Ok(())
        }

        fn forget_app(&mut self) -> Result<(), String> {
            self.app_forgotten = true;
            Ok(())
        }

        fn forget_camera(&mut self) -> Result<(), String> {
            self.camera_forgotten = true;
            if self.camera_stays {
                return Err("held".into());
            }
            Ok(())
        }

        fn forget_pairings(&mut self) -> Result<(), String> {
            if self.refuses {
                return Err("no".into());
            }
            self.pairings_forgotten = true;
            Ok(())
        }
    }

    /// Someone who used the app: settings, a pairing, a downloaded update and
    /// Claude connected.
    struct Used {
        dir: PathBuf,
        person: Person,
        claude: PathBuf,
    }

    impl Used {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("em-{name}-{}", std::process::id()));
            let person = Person {
                settings: dir.join("Roaming/EternalMonitor"),
                local: dir.join("Local/EternalMonitor"),
                agents: connect::Folders {
                    home: dir.clone(),
                    settings: dir.join("Roaming"),
                    ..Default::default()
                },
                program: OURS.into(),
            };
            let claude = dir.join("Roaming/Claude/claude_desktop_config.json");
            for (file, text) in [
                (person.settings.join("settings.json"), "{}"),
                (person.settings.join("logs/session.log"), "a run"),
                (person.local.join("credentials/host-id"), "0123456789abcdef"),
                (person.local.join("updates/ab12/Setup.exe"), "MZ"),
                (
                    claude.clone(),
                    r#"{"theme":"dark","mcpServers":{"other":{}}}"#,
                ),
            ] {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            let used = Self {
                dir,
                person,
                claude,
            };
            used.connect(Agent::Claude);
            used
        }

        /// As the app does it.
        fn connect(&self, agent: Agent) {
            let folders = &self.person.agents;
            connect::add(agent, folders, &helper()).unwrap();
            let agents = Agents::default();
            agents.open(&self.person.settings, String::new());
            agents.connected(agent, &helper().key);
            agents.wrote(
                agent,
                &helper().key,
                connect::Written::of(agent, folders, &helper().place),
            );
        }

        /// As a version before did it, which only noted the key.
        fn connect_as_before(&self, agent: Agent) {
            let mut old = helper();
            old.place =
                crate::agents::channel::place_for(&old.program, &self.person.settings).unwrap();
            connect::add(agent, &self.person.agents, &old).unwrap();
            let agents = Agents::default();
            agents.open(&self.person.settings, String::new());
            agents.connected(agent, &helper().key);
        }

        /// Claude Code's own settings, with this program's entry or `entry`.
        fn claude_code_has(&self, entry: Option<serde_json::Value>) {
            let entry = entry.unwrap_or_else(claude_code_entry);
            let text = json!({"theme": "dark", "mcpServers": {NAME: entry}});
            std::fs::write(self.dir.join(".claude.json"), text.to_string()).unwrap();
        }

        /// Connects the rest that this program can disconnect: those with a
        /// file, and Claude Code, which has a command `claude` that must
        /// never start.
        fn connect_everyone(&self) {
            self.claude_command();
            for (agent, file) in OTHERS {
                let file = self.dir.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                let toml = file.extension().is_some_and(|kind| kind == "toml");
                std::fs::write(&file, if toml { "a = 1\n" } else { "{}" }).unwrap();
                self.connect(agent);
                assert!(std::fs::read_to_string(&file).unwrap().contains(OURS));
            }
            // What `claude mcp add` does.
            self.claude_code_has(None);
            let agents = Agents::default();
            agents.open(&self.person.settings, String::new());
            agents.connected(Agent::ClaudeCode, &helper().key);
            let written =
                connect::Written::of(Agent::ClaudeCode, &self.person.agents, &helper().place);
            agents.wrote(Agent::ClaudeCode, &helper().key, written);
        }

        /// A command `claude` that notes when it is started, and takes the
        /// entry out of the settings of its environment.
        fn claude_command(&self) {
            let bin = self.dir.join(".local/bin");
            std::fs::create_dir_all(&bin).unwrap();
            let (name, script) = if cfg!(windows) {
                let script =
                    "@echo %* [%CLAUDE_CONFIG_DIR%] >> seen.txt\r\n@echo {}> .claude.json\r\n";
                ("claude.cmd", script)
            } else {
                let script = "#!/bin/sh\necho \"$@\" \"[$CLAUDE_CONFIG_DIR]\" >> seen.txt\nprintf '{}' > \"${CLAUDE_CONFIG_DIR:-.}/.claude.json\"\n";
                ("claude", script)
            };
            let claude = bin.join(name);
            std::fs::write(&claude, script).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let runs = std::fs::Permissions::from_mode(0o755);
                std::fs::set_permissions(&claude, runs).unwrap();
            }
        }

        /// Codex and Claude Code have folders of their own, as the app found
        /// them, with this program's entry in them. The usual ones are there
        /// too, without it.
        fn moved(&self, codex: &Path, claude_code: &Path) -> connect::Folders {
            for dir in [
                codex.to_owned(),
                claude_code.to_owned(),
                self.dir.join(".codex"),
            ] {
                std::fs::create_dir_all(dir).unwrap();
            }
            std::fs::write(self.dir.join(".codex/config.toml"), "a = 1\n").unwrap();
            std::fs::write(codex.join("config.toml"), "a = 1\n").unwrap();
            let mut app = self.person.agents.clone();
            app.codex = Some(codex.to_owned());
            app.claude_code = Some(claude_code.to_owned());
            connect::add(Agent::Codex, &app, &helper()).unwrap();
            let text = json!({"mcpServers": {NAME: claude_code_entry()}});
            std::fs::write(claude_code.join(".claude.json"), text.to_string()).unwrap();
            app
        }

        fn seen(&self) -> String {
            std::fs::read_to_string(self.dir.join("seen.txt")).unwrap_or_default()
        }

        fn connected(&self) -> Vec<Agent> {
            let agents = Agents::default();
            agents.open(&self.person.settings, String::new());
            let all = Agent::ALL.into_iter();
            all.filter(|agent| agents.connection(*agent).is_some())
                .collect()
        }

        fn claude_says(&self) -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&self.claude).unwrap()).unwrap()
        }
    }

    const OURS: &str = "EternalMonitor-host.exe";

    fn helper() -> connect::Helper {
        connect::Helper {
            program: OURS.into(),
            place: "ab12".into(),
            key: "0f".repeat(32),
        }
    }

    /// What `claude mcp add` writes for [`helper`].
    fn claude_code_entry() -> serde_json::Value {
        json!({
            "type": "stdio",
            "command": OURS,
            "args": [crate::agents::bridge::ARG, "ab12"],
            "env": {"ETERNAL_AGENT_KEY": helper().key},
        })
    }

    /// `entry` with `name` set to `value`, or without it.
    fn edited(name: &str, value: Option<serde_json::Value>) -> serde_json::Value {
        let mut entry = claude_code_entry();
        let parts: Vec<_> = name.split('.').collect();
        let (last, path) = parts.split_last().unwrap();
        let object = path
            .iter()
            .fold(&mut entry, |entry, part| &mut entry[*part]);
        let object = object.as_object_mut().unwrap();
        match value {
            Some(value) => object.insert(last.to_string(), value),
            None => object.remove(*last),
        };
        entry
    }
    /// Those with a file, beside Claude.
    const OTHERS: [(Agent, &str); 5] = [
        (Agent::Codex, ".codex/config.toml"),
        (Agent::Cursor, ".cursor/mcp.json"),
        (Agent::VsCode, ".copilot/mcp-config.json"),
        (Agent::GeminiCli, ".gemini/settings.json"),
        (Agent::Antigravity, ".gemini/config/mcp_config.json"),
    ];

    impl Drop for Used {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn settings_and_pairings_stay_unless_the_person_said_so() {
        let used = Used::new("clean-up-keeps");
        let mut registry = Fake::default();
        assert_eq!(clean_up(&used.person, &mut registry, false), 0);
        assert!(registry.app_forgotten && registry.camera_forgotten);
        assert!(!registry.pairings_forgotten);
        assert!(used.person.settings.join("settings.json").is_file());
        assert!(used.person.settings.join("logs/session.log").is_file());
        assert!(used.person.local.join("credentials/host-id").is_file());
        // Not theirs: a download, and the entry of a program that is gone.
        assert!(!used.person.local.join("updates").exists());
        let claude = used.claude_says();
        assert_eq!(claude["theme"], "dark");
        assert_eq!(claude["mcpServers"], serde_json::json!({"other": {}}));
        // After installing again, the app doesn't think Claude is connected.
        let agents = Agents::default();
        agents.open(&used.person.settings, String::new());
        assert_eq!(agents.connection(Agent::Claude), None);
    }

    /// The rest goes all the same.
    #[test]
    fn a_camera_that_stays_is_something_left() {
        for settings in [false, true] {
            let used = Used::new(&format!("clean-up-camera-{settings}"));
            let mut registry = Fake {
                camera_stays: true,
                ..Default::default()
            };
            let code = clean_up(&used.person, &mut registry, settings);
            assert_eq!(code, LEFT_SOMETHING);
            assert_eq!(used.claude_says()["mcpServers"], json!({"other": {}}));
            assert!(!used.person.local.join("updates").exists());
            assert_eq!(used.person.settings.exists(), !settings);
        }
    }

    #[test]
    fn everything_goes_when_the_person_said_so() {
        let used = Used::new("clean-up-all");
        let mut registry = Fake {
            settings: Some(used.person.settings.clone()),
            ..Default::default()
        };
        assert_eq!(clean_up(&used.person, &mut registry, true), 0);
        assert!(registry.app_forgotten && registry.pairings_forgotten);
        assert!(registry.plays_again);
        assert!(!used.person.settings.exists());
        assert!(!used.person.local.exists());
        // Their neighbours stay.
        assert_eq!(used.claude_says()["theme"], "dark");
        // Once more finds nothing to do.
        assert_eq!(clean_up(&used.person, &mut registry, true), 0);
        assert!(!used.person.settings.exists());
    }

    /// Claude Code's settings are changed as the others' are: its command
    /// could be anybody's, and would look where its environment says.
    #[test]
    fn every_agent_is_disconnected_and_no_program_started() {
        for settings in [false, true] {
            let used = Used::new(&format!("clean-up-agents-{settings}"));
            used.connect_everyone();
            assert_eq!(used.connected(), &Agent::ALL[..7]);
            let code = clean_up(&used.person, &mut Fake::default(), settings);
            assert_eq!(code, 0);
            for (agent, file) in OTHERS {
                let text = std::fs::read_to_string(used.dir.join(file)).unwrap();
                assert!(!text.contains(OURS), "{agent:?} {text}");
            }
            assert_eq!(used.claude_says()["mcpServers"], json!({"other": {}}));
            let text = std::fs::read_to_string(used.dir.join(".claude.json")).unwrap();
            let claude_code: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(claude_code, json!({"theme": "dark", "mcpServers": {}}));
            assert_eq!(used.seen(), "", "no command was started");
            assert_eq!(used.connected(), []);
        }
    }

    /// Only the person knows where they entered it.
    #[test]
    fn another_agent_is_left_for_the_person() {
        let used = Used::new("clean-up-other");
        let agents = Agents::default();
        agents.open(&used.person.settings, String::new());
        agents.connected(Agent::Other, &helper().key);
        let code = clean_up(&used.person, &mut Fake::default(), false);
        assert_eq!(code, LEFT_SOMETHING);
        assert_eq!(used.connected(), [Agent::Other]);
        assert_eq!(used.claude_says()["mcpServers"], json!({"other": {}}));
    }

    #[test]
    fn an_agent_that_was_removed_before_is_not_something_left() {
        let used = Used::new("clean-up-gone");
        used.connect_everyone();
        std::fs::remove_dir_all(used.dir.join(".cursor")).unwrap();
        std::fs::remove_file(used.dir.join(".codex/config.toml")).unwrap();
        std::fs::write(used.dir.join(".copilot/mcp-config.json"), "{}").unwrap();
        // As `claude mcp remove` leaves it.
        let claude_code = r#"{"theme":"dark","mcpServers":{}}"#;
        std::fs::write(used.dir.join(".claude.json"), claude_code).unwrap();
        let code = clean_up(&used.person, &mut Fake::default(), false);
        assert_eq!(code, 0);
        assert_eq!(used.connected(), []);
        assert!(!used.dir.join(".cursor").exists());
        assert!(!used.dir.join(".codex/config.toml").exists());
        let read = |name: &str| std::fs::read_to_string(used.dir.join(name)).unwrap();
        assert_eq!(read(".claude.json"), claude_code);
        assert_eq!(read(".copilot/mcp-config.json"), "{}");

        // Claude Code began anew, without its settings.
        let used = Used::new("clean-up-gone-file");
        used.connect_everyone();
        std::fs::remove_file(used.dir.join(".claude.json")).unwrap();
        let code = clean_up(&used.person, &mut Fake::default(), false);
        assert_eq!(code, 0);
        assert_eq!(used.connected(), []);
        assert!(!used.dir.join(".claude.json").exists());
        assert_eq!(used.seen(), "", "nothing was started");
    }

    /// Another copy of the program has its own entry, and someone may have
    /// changed this one's. Neither is taken out.
    #[test]
    fn an_entry_that_isnt_this_installations_stays() {
        let theirs =
            json!({"command": "/elsewhere/eternal-host", "env": {"ETERNAL_AGENT_KEY": "ee"}});
        let changed =
            json!({"command": "/usr/bin/wrapper", "env": {"ETERNAL_AGENT_KEY": helper().key}});
        let old_key = json!({"command": OURS, "env": {"ETERNAL_AGENT_KEY": "ee"}});
        // The person's own changes to this installation's entry.
        let args = json!([crate::agents::bridge::ARG, "ab12", "--verbose"]);
        let place = json!([crate::agents::bridge::ARG, "cd34"]);
        for (name, entry, proven) in [
            ("theirs", theirs, true),
            ("changed", changed, false),
            ("old-key", old_key, false),
            ("args", edited("args", Some(args)), false),
            ("place", edited("args", Some(place)), false),
            ("env", edited("env.RUST_LOG", Some(json!("debug"))), false),
            ("extra", edited("timeout", Some(json!(5000))), false),
            ("off", edited("disabled", Some(json!(true))), false),
            ("no-type", edited("type", None), false),
        ] {
            let used = Used::new(&format!("clean-up-not-ours-{name}"));
            used.connect_everyone();
            let cursor = used.dir.join(".cursor/mcp.json");
            let text = json!({"mcpServers": {NAME: entry.clone()}}).to_string();
            std::fs::write(&cursor, &text).unwrap();
            used.claude_code_has(Some(entry));
            let code = clean_up(&used.person, &mut Fake::default(), false);
            assert_eq!(code == 0, proven, "{name}");
            assert_eq!(std::fs::read_to_string(&cursor).unwrap(), text, "{name}");
            let claude_code = std::fs::read_to_string(used.dir.join(".claude.json")).unwrap();
            assert!(claude_code.contains(&format!("\"{NAME}\"")), "{name}");
            assert_eq!(used.seen(), "", "{name}: its command never ran");
            let left = if proven {
                vec![]
            } else {
                vec![Agent::ClaudeCode, Agent::Cursor]
            };
            assert_eq!(used.connected(), left, "{name}");
        }
    }

    /// The installed app and a Dev build were both connected, and the other
    /// one's entry is just like this one's but for its name. The uninstaller
    /// takes out only this build's, also Claude Code's. Beside a Dev build the
    /// installed app's entry has its own key and program: one with this
    /// connection's key is an older Dev build's, and goes too
    /// ([`an_older_dev_builds_entry_goes_only_where_it_is_proven`]).
    #[test]
    fn the_other_builds_entry_stays_even_when_it_is_the_same() {
        let dev = crate::build_identity::DEVELOPER;
        let other = if dev {
            "eternalmonitor"
        } else {
            "eternalmonitor-dev"
        };
        let (their_key, their_program) = ("ee".repeat(32), "/opt/other/EternalMonitor-host");
        let used = Used::new("clean-up-other-build");
        used.connect_everyone();
        let json_files = [
            ".claude.json",
            "Roaming/Claude/claude_desktop_config.json",
            ".cursor/mcp.json",
            ".copilot/mcp-config.json",
            ".gemini/settings.json",
            ".gemini/config/mcp_config.json",
        ];
        let read = |name: &str| std::fs::read_to_string(used.dir.join(name)).unwrap();
        let parse = |name: &str| serde_json::from_str::<serde_json::Value>(&read(name)).unwrap();
        for name in json_files {
            let mut doc = parse(name);
            let mut theirs = doc["mcpServers"][NAME].clone();
            assert!(theirs.is_object(), "{name}");
            if dev {
                theirs["env"]["ETERNAL_AGENT_KEY"] = their_key.clone().into();
                theirs["command"] = their_program.into();
            }
            doc["mcpServers"][other] = theirs;
            std::fs::write(used.dir.join(name), doc.to_string()).unwrap();
        }
        let codex = ".codex/config.toml";
        let text = read(codex);
        let (ours, theirs) = (
            format!("[mcp_servers.{NAME}]"),
            format!("[mcp_servers.{other}]"),
        );
        let mut table = text[text.find(&ours).unwrap()..].replacen(&ours, &theirs, 1);
        if dev {
            table = table.replace(&helper().key, &their_key);
            table = table.replace(&format!("\"{OURS}\""), &format!("\"{their_program}\""));
            assert!(!table.contains(OURS), "{table}");
        }
        std::fs::write(used.dir.join(codex), format!("{text}\n{table}")).unwrap();
        let before: Vec<_> = json_files
            .iter()
            .map(|name| parse(name)["mcpServers"][other].clone())
            .collect();

        assert_eq!(clean_up(&used.person, &mut Fake::default(), false), 0);
        assert_eq!(used.connected(), []);
        assert_eq!(used.seen(), "", "no command was started");
        for (name, kept) in json_files.iter().zip(before) {
            let servers = &parse(name)["mcpServers"];
            assert!(servers.get(NAME).is_none(), "{name}");
            assert_eq!(servers[other], kept, "{name}");
        }
        let text = read(codex);
        assert!(!text.contains(&ours), "{text}");
        assert!(text.contains(&table), "{text}");
    }

    /// A Dev build before it had a name of its own connected agents under
    /// the installed app's. A Dev build's uninstaller takes such an entry out
    /// where the record says, though its own profile is another (no
    /// `CODEX_HOME`) and the app never started again to name it as its own.
    /// One that may be this installation's but isn't proven so stays, and so
    /// does the agent in the record. The installed app's uninstaller leaves a
    /// Dev build's entries.
    #[test]
    fn an_older_dev_builds_entry_goes_only_where_it_is_proven() {
        let dev = crate::build_identity::DEVELOPER;
        let other = if dev {
            "eternalmonitor"
        } else {
            "eternalmonitor-dev"
        };
        let as_older = |text: String| {
            let json = text.replace(&format!("\"{NAME}\""), &format!("\"{other}\""));
            json.replace(
                &format!("[mcp_servers.{NAME}]"),
                &format!("[mcp_servers.{other}]"),
            )
        };
        for changed in [false, true] {
            let used = Used::new(&format!("clean-up-older-dev-{changed}"));
            let codex = used.dir.join("moved-codex");
            let app = used.moved(&codex, &used.dir.join("moved-claude"));
            std::fs::create_dir_all(used.dir.join(".cursor")).unwrap();
            // With the channel the app has.
            let mut ours = helper();
            let person = &used.person;
            ours.place =
                crate::agents::channel::place_for(&person.program, &person.settings).unwrap();
            let agents = Agents::default();
            agents.open(&person.settings, String::new());
            for (agent, folders) in [
                (Agent::Claude, &person.agents),
                (Agent::Codex, &app),
                (Agent::Cursor, &person.agents),
            ] {
                connect::add(agent, folders, &ours).unwrap();
                agents.connected(agent, &ours.key);
                let written = connect::Written::of(agent, folders, &ours.place);
                agents.wrote(agent, &ours.key, written);
            }
            let cursor = used.dir.join(".cursor/mcp.json");
            let files = [
                used.claude.clone(),
                cursor.clone(),
                codex.join("config.toml"),
            ];
            let read = |file: &Path| std::fs::read_to_string(file).unwrap();
            for file in &files {
                assert!(read(file).contains(OURS), "{file:?}");
                std::fs::write(file, as_older(read(file))).unwrap();
            }
            if changed {
                let mut doc: serde_json::Value = serde_json::from_str(&read(&cursor)).unwrap();
                doc["mcpServers"][other]["disabled"] = true.into();
                std::fs::write(&cursor, doc.to_string()).unwrap();
            }
            let before = files.clone().map(|file| read(&file));

            let code = clean_up(&used.person, &mut Fake::default(), false);
            let after = files.clone().map(|file| read(&file));
            assert_eq!(used.seen(), "", "no command was started");
            if !dev {
                assert_eq!(code, 0, "{changed}");
                assert_eq!(used.connected(), [], "{changed}");
                assert_eq!(after, before, "{changed}: the Dev build's");
                continue;
            }
            for (file, (now, was)) in files.iter().zip(after.iter().zip(&before)) {
                match changed && *file == cursor {
                    true => assert_eq!(now, was, "{file:?}: someone changed it"),
                    false => assert!(!now.contains(OURS), "{file:?} {now}"),
                }
            }
            assert_eq!(used.claude_says()["mcpServers"], json!({"other": {}}));
            assert_eq!(read(&codex.join("config.toml")), "a = 1\n");
            match changed {
                true => {
                    assert_eq!(code, LEFT_SOMETHING);
                    assert_eq!(used.connected(), [Agent::Cursor]);
                }
                false => {
                    assert_eq!(code, 0);
                    assert_eq!(used.connected(), []);
                }
            }
        }
    }

    /// The app had other folders in its environment than the uninstaller.
    #[test]
    fn the_entry_is_taken_out_where_it_was_written() {
        let used = Used::new("clean-up-where");
        used.claude_command();
        let (codex, claude_code) = (used.dir.join("moved-codex"), used.dir.join("moved-claude"));
        let app = used.moved(&codex, &claude_code);
        let agents = Agents::default();
        agents.open(&used.person.settings, String::new());
        for agent in [Agent::Codex, Agent::ClaudeCode] {
            agents.connected(agent, &helper().key);
            agents.wrote(
                agent,
                &helper().key,
                connect::Written::of(agent, &app, &helper().place),
            );
        }
        // The uninstaller has yet another home and CLAUDE_CONFIG_DIR, also
        // with this installation's entry: that is another profile's.
        let (home, profile) = (used.dir.join("other-home"), used.dir.join("profile"));
        let entry = json!({"mcpServers": {NAME: claude_code_entry()}}).to_string();
        for dir in [&home, &profile] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join(".claude.json"), &entry).unwrap();
        }
        let folders = connect::Folders {
            home: home.clone(),
            claude_code: Some(profile.clone()),
            codex: Some(profile.clone()),
            ..used.person.agents.clone()
        };
        let person = &used.person;
        assert!(disconnect_agents(
            &person.settings,
            &folders,
            &person.program
        ));
        let read = |file: PathBuf| std::fs::read_to_string(file).unwrap();
        assert_eq!(read(codex.join("config.toml")), "a = 1\n");
        assert!(!read(claude_code.join(".claude.json")).contains(&format!("\"{NAME}\"")));
        assert_eq!(read(home.join(".claude.json")), entry);
        assert_eq!(read(profile.join(".claude.json")), entry);
        assert_eq!(used.seen(), "", "no command was started");
        assert_eq!(used.connected(), []);
    }

    /// A version before noted only the key. Where the entry isn't found now,
    /// it can be elsewhere: that is for the person to look at.
    #[test]
    fn an_older_record_is_disconnected_only_where_its_entry_is_found() {
        let used = Used::new("clean-up-older");
        used.claude_command();
        std::fs::create_dir_all(used.dir.join(".cursor")).unwrap();
        used.connect_as_before(Agent::Cursor);
        let (codex, claude_code) = (used.dir.join("moved-codex"), used.dir.join("moved-claude"));
        used.moved(&codex, &claude_code);
        let agents = Agents::default();
        agents.open(&used.person.settings, String::new());
        for agent in [Agent::Codex, Agent::ClaudeCode] {
            agents.connected(agent, &helper().key);
        }
        let code = clean_up(&used.person, &mut Fake::default(), false);
        assert_eq!(code, LEFT_SOMETHING);
        let cursor = std::fs::read_to_string(used.dir.join(".cursor/mcp.json")).unwrap();
        assert!(!cursor.contains(OURS), "{cursor}");
        let files = [codex.join("config.toml"), claude_code.join(".claude.json")];
        let before = files
            .clone()
            .map(|file| std::fs::read_to_string(file).unwrap());
        assert!(before.iter().all(|text| text.contains(OURS)));
        assert_eq!(used.connected(), [Agent::ClaudeCode, Agent::Codex]);

        // Not even where the uninstaller's environment says now: that can
        // be another profile.
        let folders = connect::Folders {
            claude_code: Some(claude_code.clone()),
            codex: Some(codex.clone()),
            ..used.person.agents.clone()
        };
        let person = &used.person;
        assert!(!disconnect_agents(
            &person.settings,
            &folders,
            &person.program
        ));
        let after = files.map(|file| std::fs::read_to_string(file).unwrap());
        assert_eq!(after, before);
        assert_eq!(used.connected(), [Agent::ClaudeCode, Agent::Codex]);

        // Where Claude Code looks by default it is taken out, as it was
        // made, without starting its command.
        let mut entry = claude_code_entry();
        entry["args"][1] = crate::agents::channel::place_for(&person.program, &person.settings)
            .unwrap()
            .into();
        used.claude_code_has(Some(entry));
        assert!(!disconnect_agents(
            &person.settings,
            &folders,
            &person.program
        ));
        let text = std::fs::read_to_string(used.dir.join(".claude.json")).unwrap();
        let claude_code: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(claude_code, json!({"theme": "dark", "mcpServers": {}}));
        assert_eq!(used.connected(), [Agent::Codex]);
        assert_eq!(used.seen(), "", "no command was started");
    }

    /// An older record didn't note the entry: then only one with nothing
    /// but what the app writes goes.
    #[test]
    fn a_changed_channel_in_a_legacy_registration_stays() {
        let used = Used::new("clean-up-legacy-channel");
        std::fs::create_dir_all(used.dir.join(".cursor")).unwrap();
        used.connect_as_before(Agent::Cursor);
        let file = used.dir.join(".cursor/mcp.json");
        let mut doc: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        doc["mcpServers"][NAME]["args"][1] = "changed".into();
        let edited = doc.to_string();
        std::fs::write(&file, &edited).unwrap();
        assert_eq!(
            clean_up(&used.person, &mut Fake::default(), false),
            LEFT_SOMETHING
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), edited);
    }

    #[test]
    fn what_the_person_added_stays_also_with_an_older_record() {
        let ours = format!("ETERNAL_AGENT_KEY = \"{}\" }}", helper().key);
        let extra = format!("{ours}\nstartup_timeout_sec = 30\n");
        for older in [false, true] {
            let used = Used::new(&format!("clean-up-added-{older}"));
            for (agent, file) in [(Agent::Codex, ".codex"), (Agent::Cursor, ".cursor")] {
                std::fs::create_dir_all(used.dir.join(file)).unwrap();
                match older {
                    true => used.connect_as_before(agent),
                    false => used.connect(agent),
                }
            }
            let codex = used.dir.join(".codex/config.toml");
            let text = std::fs::read_to_string(&codex).unwrap();
            assert!(text.ends_with(&format!("{ours}\n")), "{text}");
            std::fs::write(&codex, text.replace(&format!("{ours}\n"), &extra)).unwrap();
            let cursor = used.dir.join(".cursor/mcp.json");
            let mut entry = edited("env.RUST_LOG", Some(json!("debug")));
            if older {
                entry["args"][1] =
                    crate::agents::channel::place_for(&used.person.program, &used.person.settings)
                        .unwrap()
                        .into();
            }
            let theirs = json!({"mcpServers": {NAME: entry}}).to_string();
            std::fs::write(&cursor, &theirs).unwrap();
            let before = std::fs::read_to_string(&codex).unwrap();
            let code = clean_up(&used.person, &mut Fake::default(), false);
            assert_eq!(code, LEFT_SOMETHING);
            assert_eq!(std::fs::read_to_string(&codex).unwrap(), before);
            assert_eq!(std::fs::read_to_string(&cursor).unwrap(), theirs);
            assert_eq!(used.connected(), [Agent::Codex, Agent::Cursor], "{older}");
        }
    }

    /// The record is only a file: what it says is not followed anywhere.
    #[test]
    fn a_place_in_the_record_that_isnt_the_agents_stays() {
        let used = Used::new("clean-up-elsewhere");
        let decoy = used.dir.join("notes.json");
        let ours = json!({"command": OURS, "env": {"ETERNAL_AGENT_KEY": helper().key}});
        let text = json!({"mcpServers": {NAME: ours}}).to_string();
        std::fs::write(&decoy, &text).unwrap();
        std::fs::create_dir_all(used.dir.join(".cursor")).unwrap();
        std::fs::write(used.dir.join(".cursor/mcp.json"), &text).unwrap();
        let gemini = [".gemini/settings.json", ".gemini/config/mcp_config.json"];
        for file in gemini {
            let file = used.dir.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, &text).unwrap();
        }
        let cursor = |file: PathBuf| connect::Written {
            files: vec![file],
            ..Default::default()
        };
        let mine = used.dir.join(".cursor/mcp.json");
        for (agent, written) in [
            (Agent::Cursor, cursor(decoy.clone())),
            (Agent::Cursor, cursor(".cursor/mcp.json".into())),
            (
                Agent::Cursor,
                cursor(used.dir.join("x/../.cursor/mcp.json")),
            ),
            (Agent::Cursor, connect::Written::default()),
            // A later version noted more, or not one entry for each file.
            (
                Agent::Cursor,
                connect::Written {
                    rest: [("later".to_owned(), json!(1))].into_iter().collect(),
                    ..cursor(mine.clone())
                },
            ),
            (
                Agent::Cursor,
                connect::Written {
                    entries: vec![serde_json::Value::Null; 2],
                    ..cursor(mine.clone())
                },
            ),
            // Where the app noted nothing of its own.
            (
                Agent::Cursor,
                connect::Written {
                    entries: vec![serde_json::Value::Null],
                    ..cursor(mine.clone())
                },
            ),
            // The other agent's file in the same folder.
            (Agent::Antigravity, cursor(used.dir.join(gemini[0]))),
            (Agent::GeminiCli, cursor(used.dir.join(gemini[1]))),
            (Agent::ClaudeCode, cursor(decoy.clone())),
            (
                Agent::ClaudeCode,
                connect::Written {
                    files: vec![used.dir.join(".claude.json")],
                    claude_code: Some(used.dir.join("other")),
                    ..Default::default()
                },
            ),
        ] {
            let agents = Agents::default();
            agents.open(&used.person.settings, String::new());
            agents.connected(agent, &helper().key);
            agents.wrote(agent, &helper().key, written.clone());
            let code = clean_up(&used.person, &mut Fake::default(), false);
            assert_eq!(code, LEFT_SOMETHING, "{written:?}");
            assert_eq!(std::fs::read_to_string(&decoy).unwrap(), text);
            for file in [".cursor/mcp.json", gemini[0], gemini[1]] {
                let file = std::fs::read_to_string(used.dir.join(file));
                assert_eq!(file.unwrap(), text, "{written:?}");
            }
            assert_eq!(used.connected(), [agent], "{written:?}");
            let agents = Agents::default();
            agents.open(&used.person.settings, String::new());
            agents.disconnected(agent);
        }
    }

    /// What the Linux uninstall asks for: only the agents.
    #[test]
    fn linux_disconnects_only_the_agents() {
        let used = Used::new("clean-up-only-agents");
        let person = &used.person;
        let program = &person.program;
        assert!(disconnect_agents(&person.settings, &person.agents, program));
        assert_eq!(used.claude_says()["theme"], "dark");
        assert_eq!(used.claude_says()["mcpServers"], json!({"other": {}}));
        assert!(used.connected().is_empty());
        assert!(person.settings.join("settings.json").is_file());
        assert!(person.local.join("credentials/host-id").is_file());
        assert!(person.local.join("updates/ab12/Setup.exe").is_file());
        // Once more finds nothing to do.
        assert!(disconnect_agents(&person.settings, &person.agents, program));
    }

    #[test]
    fn the_renamed_program_cleans_up_for_the_installed_one() {
        let folder = Path::new("Program Files").join("EternalMonitor");
        assert_eq!(installed(&folder.join(RENAMED)), folder.join(INSTALLED));
        for other in [INSTALLED, "eternal-host.exe", "Notes.exe"] {
            assert_eq!(installed(&folder.join(other)), folder.join(other));
        }
        let iss = include_str!("../../installer/EternalMonitor.iss");
        assert!(iss.contains(&format!("RenamedApp = '{RENAMED}';")));
        assert!(iss.contains(&format!(r"ExpandConstant('{{app}}\{INSTALLED}')")));
        assert!(iss.contains(&format!("SomethingStayed = {LEFT_SOMETHING};")));
    }

    #[test]
    fn settings_that_were_moved_elsewhere_stay_and_it_is_said() {
        let used = Used::new("clean-up-link");
        let elsewhere = used.dir.join("elsewhere");
        let folder = &used.person.settings;
        std::fs::rename(folder, &elsewhere).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, folder).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            // cmd takes a slash for an option.
            .arg(folder.to_string_lossy().replace('/', "\\"))
            .arg(&elsewhere)
            .output()
            .unwrap()
            .status
            .success());
        let code = clean_up(&used.person, &mut Fake::default(), true);
        assert_eq!(code, LEFT_SETTINGS);
        assert!(folder.is_symlink());
        assert!(elsewhere.join("settings.json").is_file());
        assert!(elsewhere.join("logs/session.log").is_file());
    }

    #[test]
    fn what_could_not_go_is_said() {
        let used = Used::new("clean-up-refused");
        let mut registry = Fake {
            refuses: true,
            ..Default::default()
        };
        assert_eq!(clean_up(&used.person, &mut registry, true), LEFT_SETTINGS);

        // Claude's settings aren't as expected, so they are left alone.
        let used = Used::new("clean-up-agent");
        std::fs::write(&used.claude, "not json").unwrap();
        let code = clean_up(&used.person, &mut Fake::default(), false);
        assert_eq!(code, LEFT_SOMETHING);
        assert_eq!(std::fs::read_to_string(&used.claude).unwrap(), "not json");
        assert!(!used.person.local.join("updates").exists());
    }
}
