//! The helper as an AI agent starts it: a process of its own, with the key
//! in its environment, that reaches the app through the real pipe or socket
//! file. This test is the app and, started again, the helper, as the real
//! program is both.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;

use eternal_host::agents::connect;
use eternal_host::agents::{bridge, channel, new_key, Agent, Agents};
use serde_json::{json, Value};

const SERVER_NAME: &str = if cfg!(feature = "developer") {
    "eternalmonitor-dev"
} else {
    "eternalmonitor"
};

struct Helper {
    process: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
}

impl Helper {
    fn start(home: &Path, place: &str, key: &str) -> Self {
        let finder = cfg!(all(
            target_os = "macos",
            feature = "developer",
            feature = "test-hooks"
        ));
        Self::in_editor(home, place, key, (!finder).then_some(home))
    }

    fn in_editor(home: &Path, place: &str, key: &str, appdata: Option<&Path>) -> Self {
        let mut editor = Command::new(std::env::current_exe().unwrap());
        editor.env("HOME", home).env_remove("APPDATA");
        if let Some(folder) = appdata {
            editor.env("APPDATA", folder);
        }
        let mut process = editor
            .args([bridge::ARG, place])
            // An editor has its own environment, outside the test launcher.
            .env_remove("ETERNAL_DEV_AGENT_HOME")
            .env(bridge::KEY, key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            input: process.stdin.take(),
            output: BufReader::new(process.stdout.take().unwrap()),
            process,
        }
    }

    fn say(&mut self, method: &str, params: Value) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        writeln!(self.input.as_mut().unwrap(), "{request}").unwrap();
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    fn status(&mut self) -> Value {
        let said = self.say("tools/call", json!({"name": "get_status"}));
        said["result"].clone()
    }

    /// The agent goes, and the helper with it.
    fn leave(mut self) {
        drop(self.input.take());
        assert!(self.process.wait().unwrap().success());
        let mut rest = String::new();
        self.output.read_line(&mut rest).unwrap();
        assert_eq!(rest, "", "only answers are written");
    }
}

/// Set for the stand-in for Claude Code's command, which says what it was
/// given.
const CLAUDE: &str = "EM_TEST_CLAUDE";

/// The line the page copies gives `claude` the same in every terminal, also
/// where `claude` is a script, as npm installs it.
fn the_copied_line_works_in_every_terminal(dir: &Path) {
    let helper = connect::Helper {
        program: dir.join("Program Files").join("EternalMonitor-host.exe"),
        place: "ab12".into(),
        key: "0f".repeat(32),
    };
    let key = format!("{}={}", bridge::KEY, helper.key);
    let program = helper.program.to_str().unwrap();
    let expected = [
        "mcp",
        "add",
        SERVER_NAME,
        "--scope",
        "user",
        "--env",
        &key,
        "--",
        program,
        bridge::ARG,
        "ab12",
    ];
    let program = dir.join("program");
    let script = dir.join("script");
    std::fs::create_dir_all(&program).unwrap();
    std::fs::create_dir_all(&script).unwrap();
    let claude = program.join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(std::env::current_exe().unwrap(), claude).unwrap();
    let (cmd, ps1, sh) = (
        "@\"%~dp0..\\program\\claude.exe\" %*\r\n",
        "$basedir=Split-Path $MyInvocation.MyCommand.Definition -Parent\r\n& \"$basedir/../program/claude.exe\" $args\r\nexit $LASTEXITCODE\r\n",
        "#!/bin/sh\nexec \"$(dirname \"$0\")/../program/claude\" \"$@\"\n",
    );
    for (name, text) in [("claude.cmd", cmd), ("claude.ps1", ps1), ("claude", sh)] {
        let path = script.join(name);
        std::fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // The line, as someone pastes it, in a file for the terminal to read.
    const POWERSHELL: &[&str] = &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"];
    let terminals: &[(&str, &[&str], &str)] = if cfg!(windows) {
        &[
            ("powershell", POWERSHELL, "ps1"),
            ("pwsh", POWERSHELL, "ps1"),
            ("cmd", &["/D", "/C"], "cmd"),
        ]
    } else {
        &[("zsh", &["-f"], "sh"), ("bash", &[], "sh")]
    };
    for (terminal, options, ending) in terminals {
        let pasted = dir.join(format!("pasted.{ending}"));
        let quiet = if *ending == "cmd" { "@" } else { "" };
        std::fs::write(&pasted, format!("{quiet}{}\n", helper.line())).unwrap();
        for folder in [&program, &script] {
            let path = std::env::var_os("PATH").unwrap();
            let path = std::iter::once(folder.clone()).chain(std::env::split_paths(&path));
            let ran = Command::new(terminal)
                .args(*options)
                .arg(&pasted)
                .env("PATH", std::env::join_paths(path).unwrap())
                .env(CLAUDE, "1")
                .output();
            let ran = match ran {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    println!("{terminal} isn't on this computer");
                    break;
                }
                ran => ran.unwrap(),
            };
            let said = String::from_utf8(ran.stdout).unwrap();
            let given: Vec<_> = said.lines().collect();
            assert_eq!(given, expected, "{terminal}, {}", folder.display());
        }
    }
}

fn main() {
    if std::env::var_os(CLAUDE).is_some() {
        for argument in std::env::args().skip(1) {
            println!("{argument}");
        }
        return;
    }
    bridge::run_if_requested();

    // A macOS per-user TMPDIR plus Library/Application Support can be
    // longer than a Unix socket address. Build a short private test home.
    #[cfg(target_os = "macos")]
    let dir = {
        use std::os::unix::fs::DirBuilderExt;
        let path = Path::new("/private/tmp").join(format!("eh-{}", &new_key().unwrap()[..16]));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .unwrap();
        path
    };
    #[cfg(not(target_os = "macos"))]
    let dir = std::env::temp_dir().join(format!("eh{}", std::process::id()));
    the_copied_line_works_in_every_terminal(&dir);
    std::env::remove_var("ETERNAL_DEV_AGENT_HOME");
    #[cfg(not(all(target_os = "macos", feature = "developer", feature = "test-hooks")))]
    let expected = {
        std::env::set_var("APPDATA", &dir);
        eternal_host::settings::app_data_dir().unwrap()
    };
    #[cfg(all(target_os = "macos", feature = "developer", feature = "test-hooks"))]
    let expected = {
        // Only the pattern launcher has the temporary APPDATA. An editor
        // started from Finder knows HOME and the saved registration alone.
        std::env::set_var("HOME", &dir);
        let support = dir.join("Library/Application Support");
        std::env::set_var("ETERNAL_DEV_AGENT_HOME", &support);
        std::env::set_var("APPDATA", dir.join("session"));
        let normal = support.join(eternal_host::build_identity::NAME);
        assert_ne!(eternal_host::settings::app_data_dir().unwrap(), normal);
        normal
    };
    let (folder, place) = channel::profile().unwrap();
    assert_eq!(folder, expected);
    std::fs::create_dir_all(&folder).unwrap();
    let key = new_key().unwrap();

    // The agent can start before the app.
    let mut helper = Helper::start(&dir, &place, &key);
    let params = json!({"protocolVersion": "2025-06-18", "capabilities": {}});
    let said = helper.say("initialize", params);
    assert_eq!(said["result"]["serverInfo"]["name"], SERVER_NAME);
    assert_eq!(
        said["result"]["serverInfo"]["title"],
        eternal_host::build_identity::NAME
    );
    let closed = helper.status();
    assert_eq!(closed["isError"], true, "{closed}");

    let agents = Arc::new(Agents::default());
    agents.open(&folder, place.clone());
    agents.connected(Agent::ClaudeCode, &key);
    let (wake, woken) = mpsc::channel();
    agents.attach({
        let wake = std::sync::Mutex::new(wake);
        move || wake.lock().unwrap().send(()).unwrap()
    });
    assert!(agents.set_on(true));
    let window = Arc::clone(&agents);
    std::thread::spawn(move || {
        for () in woken {
            for call in window.calls() {
                let _ = call.reply.send(Ok(json!({"stream": "showing"})));
            }
        }
    });
    let open = helper.status();
    assert_eq!(open["isError"], false, "{open}");
    assert_eq!(open["structuredContent"]["stream"], "showing");
    assert!(agents.connection(Agent::ClaudeCode).unwrap().seen);

    #[cfg(all(target_os = "macos", feature = "developer", feature = "test-hooks"))]
    for custom in [dir.join("session"), dir.join("editor")] {
        let mut terminal = Helper::in_editor(&dir, &place, &key, Some(&custom));
        assert_eq!(terminal.status()["structuredContent"]["stream"], "showing");
        terminal.leave();
        assert!(!custom.join(eternal_host::build_identity::NAME).exists());
    }

    let mut stranger = Helper::start(&dir, &place, "another key");
    let refused = stranger.status();
    assert_eq!(refused["isError"], true, "{refused}");
    stranger.leave();

    agents.disconnected(Agent::ClaudeCode);
    let gone = helper.status();
    assert_eq!(gone["isError"], true, "{gone}");
    helper.leave();
    agents.set_on(false);
    std::fs::remove_dir_all(&dir).unwrap();
    println!("the helper passes requests on, for a connected agent only");
    println!("the copied line gives claude the same in every terminal");
}
