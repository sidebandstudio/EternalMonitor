//! A second launch from the same install must leave the running host alone:
//! its session log (which Copy logs, the Performance page and crash messages
//! read) must not be rotated away. Once that host ends, it takes its place.
//! Runs the real binary twice, headless.
#![cfg(windows)]

use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn free_port() -> u16 {
    UdpSocket::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn host(app_data: &Path, port: u16) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_eternal-host"));
    command
        .arg(port.to_string())
        .env("APPDATA", app_data)
        .env("ETERNAL_HEADLESS", "1")
        .env("ETERNAL_CAPTURE", "synthetic")
        .env("ETERNAL_SYNTH_SIZE", "320x180")
        .env("ETERNAL_ENCODER", "libx264")
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn a_second_launch_leaves_the_running_hosts_log_in_place() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("em-second-launch-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let logs = dir.join("EternalMonitor").join("logs");
    let log = logs.join("eternal-host-session.log");

    let mut first = host(&dir, free_port()).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while !read(&log).contains("UDP transport ready") {
        assert!(Instant::now() < deadline, "the first host never got ready");
        std::thread::sleep(Duration::from_millis(100));
    }

    let second = host(&dir, free_port()).status().unwrap();
    let after = read(&log);
    let rotated: Vec<_> = std::fs::read_dir(&logs)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "eternal-host-session.log")
        .collect();
    let first_alive = first.try_wait().unwrap().is_none();
    let _ = first.kill();
    let _ = first.wait();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(second.success(), "the second launch failed: {second:?}");
    assert!(first_alive, "the second launch ended the first host");
    assert!(
        rotated.is_empty(),
        "the second launch rotated the running host's log: {rotated:?}"
    );
    assert!(
        after.contains("UDP transport ready"),
        "the running host's log was replaced"
    );
}

/// Started again while the crashed host is still on its way out.
#[test]
fn a_launch_just_before_the_host_is_gone_takes_its_place() {
    let dir: PathBuf = std::env::temp_dir().join(format!("em-after-crash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("EternalMonitor/logs/eternal-host-session.log");
    let ready = |port: u16| {
        let log = read(&log);
        log.contains("UDP transport ready") && log.contains(&port.to_string())
    };
    let wait_until_ready = |port: u16| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !ready(port) {
            assert!(Instant::now() < deadline, "the host never got ready");
            std::thread::sleep(Duration::from_millis(100));
        }
    };

    let (first_port, second_port) = (free_port(), free_port());
    let mut first = host(&dir, first_port).spawn().unwrap();
    wait_until_ready(first_port);
    let mut second = host(&dir, second_port).spawn().unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let _ = first.kill();
    let _ = first.wait();
    wait_until_ready(second_port);
    let second_alive = second.try_wait().unwrap().is_none();
    let _ = second.kill();
    let _ = second.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(second_alive, "the second launch exited");
}

/// The running host of the next test, in a process of its own: its window
/// answers for 2 s, then stands still for 2 s, as one does while Windows
/// reports a crash.
#[test]
#[ignore = "started by a_launch_shows_a_window_that_answers_and_outwaits_one_that_does_not"]
fn a_host_that_stops_answering() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WINDOW_EX_STYLE,
        WS_OVERLAPPEDWINDOW,
    };
    let _host = eternal_host::single_instance::acquire(false).expect("the only host");
    let (class, title) = (w!("STATIC"), w!("EternalMonitor"));
    let (none, hidden) = (WINDOW_EX_STYLE(0), WS_OVERLAPPEDWINDOW);
    unsafe {
        CreateWindowExW(
            none, class, title, hidden, 0, 0, 9, 9, None, None, None, None,
        )
    }
    .unwrap();
    std::fs::write(std::env::var("EM_TEST_READY").unwrap(), "").unwrap();
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        let mut message = MSG::default();
        while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
            unsafe { DispatchMessageW(&message) };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_secs(2));
}

#[test]
fn a_launch_shows_a_window_that_answers_and_outwaits_one_that_does_not() {
    let dir: PathBuf = std::env::temp_dir().join(format!("em-window-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ready = dir.join("ready");
    // This program is the only one of its kind: the other tests start the
    // real host.
    std::env::set_var("APPDATA", &dir);
    let mut running = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "a_host_that_stops_answering"])
        .env("EM_TEST_READY", &ready)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.exists() {
        assert!(Instant::now() < deadline, "the first host never got ready");
        std::thread::sleep(Duration::from_millis(20));
    }

    let started = Instant::now();
    assert!(eternal_host::single_instance::acquire(false).is_none());
    let shown_after = started.elapsed();
    std::thread::sleep(Duration::from_millis(2500).saturating_sub(started.elapsed()));
    let next = eternal_host::single_instance::acquire(false);
    let _ = running.kill();
    let _ = running.wait();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(shown_after < Duration::from_secs(1), "{shown_after:?}");
    assert!(next.is_some(), "the first host is gone");
}
