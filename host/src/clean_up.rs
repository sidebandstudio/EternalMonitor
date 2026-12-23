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
}

/// What the app keeps in the registry for one person.
trait Registry {
    /// Start with Windows, and the graphics card the app runs on.
    fn forget_app(&mut self) -> Result<(), String>;
    /// What opens the pairings.
    fn forget_pairings(&mut self) -> Result<(), String>;
}

/// The camera on this PC belongs to the person who made it, so its removal
/// has its place in here, too.
fn clean_up(person: &Person, registry: &mut dyn Registry, settings: bool) -> i32 {
    let app = [
        registry.forget_app().is_ok(),
        disconnect_agents(person),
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

/// Takes this program out of the agents it was connected to: they would look
/// for it in vain. False if one of them kept it.
fn disconnect_agents(person: &Person) -> bool {
    let agents = Agents::default();
    agents.open(&person.settings, String::new());
    let mut all = true;
    for agent in Agent::ALL {
        if agents.connection(agent).is_none() {
            continue;
        }
        if connect::remove(agent, &person.agents).is_ok() {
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

#[cfg(windows)]
fn this_person() -> Option<Person> {
    Some(Person {
        settings: crate::settings::app_data_dir()?,
        local: crate::transport::v3::store_dir()?.parent()?.to_owned(),
        agents: connect::Folders::of_this_user()?,
    })
}

#[cfg(windows)]
mod windows_registry {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};

    use crate::gpu_preference::{OwnValue, PreferenceStore};

    pub(super) struct Own;

    impl super::Registry for Own {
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

    #[derive(Default)]
    struct Fake {
        app_forgotten: bool,
        pairings_forgotten: bool,
        refuses: bool,
    }

    impl Registry for Fake {
        fn forget_app(&mut self) -> Result<(), String> {
            self.app_forgotten = true;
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
            let helper = connect::Helper {
                program: "EternalMonitor-host.exe".into(),
                place: "ab12".into(),
                key: "0f".repeat(32),
            };
            connect::add(Agent::Claude, &person.agents, &helper).unwrap();
            let agents = Agents::default();
            agents.open(&person.settings, String::new());
            agents.connected(Agent::Claude, &helper.key);
            Self {
                dir,
                person,
                claude,
            }
        }

        fn claude_says(&self) -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(&self.claude).unwrap()).unwrap()
        }
    }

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
        assert!(registry.app_forgotten);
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

    #[test]
    fn everything_goes_when_the_person_said_so() {
        let used = Used::new("clean-up-all");
        let mut registry = Fake::default();
        assert_eq!(clean_up(&used.person, &mut registry, true), 0);
        assert!(registry.app_forgotten && registry.pairings_forgotten);
        assert!(!used.person.settings.exists());
        assert!(!used.person.local.exists());
        // Their neighbours stay.
        assert_eq!(used.claude_says()["theme"], "dark");
        // Once more finds nothing to do.
        assert_eq!(clean_up(&used.person, &mut registry, true), 0);
        assert!(!used.person.settings.exists());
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
