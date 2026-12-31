//! The helper waits for every process running the installed app before Setup.
//! Matching is by file identity: a copy of the same program elsewhere is not
//! the app, and the app's own processes are found whatever they are called.
#![cfg(windows)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use eternal_updater::win;

#[test]
fn processes_running_the_app_are_found_by_file_identity() {
    let dir = std::env::temp_dir().join(format!("eternal-running-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Keep both images running through enumeration even on a busy PC. A
    // fixed number of pings could finish before the process list was read.
    let system = std::path::PathBuf::from(std::env::var("ComSpec").unwrap());
    let app = app(&dir);
    let mut original = start(&system, &["/d", "/q"]);
    let mut copy = start(&app, &["/d", "/q"]);
    let found = win::processes_running(&app).unwrap();
    assert_eq!(found.len(), 1, "only the copy runs the app's file");
    assert_eq!(win::pid(&found[0]), copy.id());
    assert!(win::wait(&found[0], Some(Duration::from_millis(100))).is_none());
    drop(found);
    drop(copy.stdin.take());
    copy.wait().unwrap();
    let start = Instant::now();
    while !win::processes_running(&app).unwrap().is_empty() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the copy never left"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = original.kill();
    let _ = original.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Stands in for the installed app: a program of Windows' own that stays open
/// for as long as its input does, whatever its arguments.
fn app(dir: &std::path::Path) -> std::path::PathBuf {
    let app = dir.join("EternalMonitor-host.exe");
    let shell = std::env::var("ComSpec").unwrap();
    std::fs::copy(shell, &app).unwrap();
    app
}

fn start(app: &std::path::Path, args: &[&str]) -> std::process::Child {
    Command::new(app)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

/// An AI agent's helper runs for as long as the agent does. The update ends it
/// and is installed at once, instead of waiting a minute and giving up.
#[test]
fn an_update_ends_agents_helpers_and_nothing_else() {
    let dir = std::env::temp_dir().join(format!("eternal-agents-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The updater refuses a folder reached by another name than its own.
    let dir = std::path::PathBuf::from(
        dir.canonicalize()
            .unwrap()
            .display()
            .to_string()
            .trim_start_matches(r"\\?\"),
    );
    let app = app(&dir);
    let mut helper = start(&app, &["--agent", "place"]);
    let mut other = start(&app, &["--failure-reporter"]);
    let elsewhere = dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let mut another_copys = start(&self::app(&elsewhere), &["--agent", "place"]);
    let ended = eternal_updater::end_agent_helpers(&app).unwrap();
    assert!(matches!(ended[..], [Ok(())]), "{ended:?}");
    helper.wait().unwrap();
    assert!(other.try_wait().unwrap().is_none());
    assert!(another_copys.try_wait().unwrap().is_none());
    for process in [&mut other, &mut another_copys] {
        process.kill().unwrap();
        process.wait().unwrap();
    }

    // The same with the real updater.
    let mut helper = start(&app, &["--agent", "place"]);
    let installer = dir.join("EternalMonitor-Setup.exe");
    let system = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
    std::fs::copy(system.join("where.exe"), &installer).unwrap();
    let sha256 =
        eternal_updater::sha256_hex(&mut std::fs::File::open(&installer).unwrap()).unwrap();
    let mut host = Command::new(system.join("PING.EXE"))
        .args(["-n", "3", "127.0.0.1"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let args = eternal_updater::HelperArgs {
        installer,
        sha256,
        app,
        // Started again, it ends at once.
        app_args: vec!["/c".into(), "exit".into()],
        host_pid: host.id(),
        log: dir.join("update.log"),
    };
    // Time the helper's exit directly. Running Setup can take much longer
    // on a busy PC, even when the updater ended the helper immediately.
    // Keep its stdin open so that only the updater makes it exit.
    let agent = win::open_process(helper.id()).unwrap();
    let mut update = Command::new(env!("CARGO_BIN_EXE_eternal-updater"))
        .args(args.to_args())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let ended = win::wait(&agent, Some(Duration::from_secs(40)));
    let status = update.wait().unwrap();
    let log = std::fs::read_to_string(dir.join("update.log")).unwrap();
    assert!(status.success(), "{status} {log}");
    assert!(ended.is_some(), "the agent helper was still running: {log}");
    assert!(log.contains("ended the helper of an AI agent"), "{log}");
    let result = eternal_updater::UpdateResult::read(&dir.join(eternal_updater::RESULT_FILE));
    assert!(
        matches!(result, Some(eternal_updater::UpdateResult::Setup { .. })),
        "{result:?} {log}"
    );
    helper.wait().unwrap();
    host.wait().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}
