//! Runs the real helper binary against stand-in installers and apps.
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use eternal_updater::{
    reason, sha256_hex, HelperArgs, UpdateResult, WindowWords, READY, RESULT_FILE,
};

struct Case {
    dir: PathBuf,
    args: HelperArgs,
    host: Child,
}

impl Drop for Case {
    fn drop(&mut self) {
        close(&mut self.host);
    }
}

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn case(name: &str, installer: &str) -> Case {
    let dir = std::env::temp_dir().join(format!("eternal-helper-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let setup = dir.join("setup.sh");
    script(&setup, installer);
    let app = dir.join("app.sh");
    script(
        &app,
        &format!(
            "[ -n \"$EM_WAITS\" ] && read -r _\necho relaunched > '{}'",
            dir.join("relaunched").display()
        ),
    );
    let sha256 = sha256_hex(&mut std::fs::File::open(&setup).unwrap()).unwrap();
    let host = open_host();
    Case {
        args: HelperArgs {
            installer: setup,
            sha256,
            app,
            app_args: Vec::new(),
            host_pid: host.id(),
            log: dir.join("update.log"),
        },
        dir,
        host,
    }
}

/// A stand-in host that stays open until the test closes it, as the real
/// host does once the helper says it is ready. A host that closed on a timer
/// could close before a slow machine had even started the helper.
fn open_host() -> Child {
    Command::new("sleep").arg("600").spawn().unwrap()
}

fn close(host: &mut Child) {
    let _ = host.kill();
    let _ = host.wait();
}

/// How long the helper may take to say whether it is ready, and then to
/// exit. Only a hung helper waits this long.
const HELPER_WAIT: Duration = Duration::from_secs(60);

/// Starts the helper, returns its first line and exit code. Once the helper
/// says it is ready, the host closes. Anything but ready or an error fails
/// the test at once, and so does a helper still running after
/// [`HELPER_WAIT`]. The helper is killed first and the case's drop closes
/// the host, so neither waits out the host's ten minutes.
fn run(case: &mut Case) -> (String, i32) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_eternal-updater"))
        .args(case.args.to_args())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (line_tx, line_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = line_tx.send(line);
    });
    let Ok(line) = line_rx.recv_timeout(HELPER_WAIT) else {
        close(&mut child);
        panic!("the helper said nothing within {HELPER_WAIT:?}");
    };
    let line = line.trim().to_string();
    if line == READY {
        close(&mut case.host);
    } else if !line.starts_with("error:") {
        close(&mut child);
        panic!("the helper said neither ready nor an error: {line:?}");
    }
    let deadline = Instant::now() + HELPER_WAIT;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return (line, status.code().unwrap());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    close(&mut child);
    panic!("the helper did not exit within {HELPER_WAIT:?} of saying {line:?}");
}

/// Whether `path` appears within `wait`. The relaunched app writes it on its
/// own after the helper exits.
fn appears(path: &Path, wait: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < wait {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn verified_setup_runs_silently_then_the_app_starts() {
    let mut c = case("ok", "echo \"$@\" > \"$(dirname \"$0\")/setup-args\"");
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    let args = std::fs::read_to_string(c.dir.join("setup-args")).unwrap();
    for flag in eternal_updater::SETUP_FLAGS {
        assert!(args.contains(flag), "{flag} in {args}");
    }
    assert!(appears(&c.dir.join("relaunched"), Duration::from_secs(60)));
    let log = std::fs::read_to_string(&c.args.log).unwrap();
    assert!(log.contains("Setup exit code 0"), "{log}");
    assert_eq!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Setup {
            exit: 0,
            files_in_use: false,
            detail: None,
        })
    );
}

/// Update and close: Setup runs as always, and the app stays closed.
#[test]
fn the_app_stays_closed_when_it_was_being_closed() {
    let mut c = case("close", "exit 0");
    let words = WindowWords {
        stays_closed: true,
        ..WindowWords::default()
    };
    words.write(&c.dir).unwrap();
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    assert!(matches!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Setup { exit: 0, .. })
    ));
    assert!(!appears(&c.dir.join("relaunched"), Duration::from_secs(2)));
}

#[test]
fn a_changed_installer_is_refused_before_ready() {
    let mut c = case("swapped", "touch \"$(dirname \"$0\")/ran\"");
    std::fs::write(&c.args.installer, "#!/bin/sh\ntouch ran-evil\n").unwrap();
    let (line, code) = run(&mut c);
    assert!(
        line.starts_with("error:") && line.contains("SHA-256"),
        "{line}"
    );
    assert_eq!(code, 3);
    assert!(!c.dir.join("ran").exists());
    assert_eq!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Skipped(reason::REFUSED.into()))
    );
    // The host is still open, so the helper must not start a second copy.
    assert!(!appears(&c.dir.join("relaunched"), Duration::from_secs(5)));
}

#[test]
fn a_setup_that_cannot_start_still_brings_the_app_back() {
    let mut c = case("unrunnable", "exit 0");
    // Verified bytes, but not executable: spawning Setup fails after ready.
    std::fs::set_permissions(&c.args.installer, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    assert!(appears(&c.dir.join("relaunched"), Duration::from_secs(60)));
    let log = std::fs::read_to_string(&c.args.log).unwrap();
    assert!(log.contains("Setup did not run"), "{log}");
    assert_eq!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Skipped(reason::SETUP_NOT_STARTED.into()))
    );
}

#[test]
fn a_host_that_is_already_gone_is_refused_before_ready() {
    let mut c = case("gone", "touch \"$(dirname \"$0\")/ran\"");
    c.args.host_pid = 999_999;
    let (line, code) = run(&mut c);
    assert!(line.starts_with("error:"), "{line}");
    assert_eq!(code, 3);
    assert!(!c.dir.join("ran").exists());
}

#[test]
fn a_failing_setup_still_brings_the_app_back() {
    let mut c = case("fails", "exit 7");
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    assert!(appears(&c.dir.join("relaunched"), Duration::from_secs(60)));
    assert!(std::fs::read_to_string(&c.args.log)
        .unwrap()
        .contains("Setup exit code 7"));
    assert_eq!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Setup {
            exit: 7,
            files_in_use: false,
            detail: None,
        })
    );
}

/// With its messages suppressed, Setup aborts on a file it cannot replace
/// with the exit code a click on Cancel gives; its log tells them apart.
#[test]
fn a_setup_stopped_by_a_file_in_use_says_so() {
    let mut c = case(
        "in-use",
        "echo 'DeleteFile: The existing file appears to be in use (5). Retrying.' > \"$(dirname \"$0\")/setup.log\"\nexit 5",
    );
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    assert!(appears(&c.dir.join("relaunched"), Duration::from_secs(60)));
    assert_eq!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Setup {
            exit: 5,
            files_in_use: true,
            detail: None,
        })
    );
}

/// Else an update would wait for as long as Claude, say, is open, and then not
/// be installed.
#[test]
fn an_agents_helper_is_ended_for_the_update() {
    let mut c = case("agent", "exit 0");
    let mut helper = Command::new("/bin/sh")
        .arg(&c.args.app)
        .args(["--agent", "place"])
        .env("EM_WAITS", "1")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(!helper.wait().unwrap().success(), "it was ended");
    assert_eq!(
        UpdateResult::read(&c.dir.join(RESULT_FILE)),
        Some(UpdateResult::Setup {
            exit: 0,
            files_in_use: false,
            detail: None,
        })
    );
    assert!(appears(&c.dir.join("relaunched"), Duration::from_secs(60)));
}

#[test]
fn the_local_holders_name_stays_out_of_the_result_for_the_app() {
    let mut c = case(
        "locked-dll",
        r#"cat > "$(dirname "$0")/setup.log" <<'LOG'
2026-12-02 13:00:00.000   File holder before shutdown: C:\Program Files\EternalMonitor\avcodec-61.dll - Private Service (service, pid 33, status 1)
2026-12-02 13:00:01.000   The existing file appears to be in use. EM file busy: avcodec-61.dll 32 service
LOG
exit 7"#,
    );
    assert_eq!(run(&mut c), (READY.to_string(), 0));
    let result = std::fs::read_to_string(c.dir.join(RESULT_FILE)).unwrap();
    // Earlier apps read exactly the first two keys and ignore the new one.
    assert_eq!(
        result,
        "setup_exit=7\nfiles_in_use=1\nfile_busy=avcodec-61.dll 32 service\n"
    );
    assert_eq!(UpdateResult::parse(&result).unwrap().to_text(), result);
}
