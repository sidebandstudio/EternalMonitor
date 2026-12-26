//! The real program leaves this Mac's own name alone. macOS answers for
//! "<name>.local" itself, and renames the Mac when somebody else does too.
//! It announces a service on the network, so it runs in CI only.
#![cfg(target_os = "macos")]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

/// Ends with the test, however that ends.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn says(program: &str, args: &[&str]) -> String {
    let output = Command::new(program).args(args).output().unwrap();
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// macOS' own Bonjour tool, and what it prints.
fn dns_sd(args: &[&str]) -> (Running, Receiver<String>) {
    let mut tool = Command::new("dns-sd")
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = BufReader::new(tool.stdout.take().unwrap());
    let (tell, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in output.lines().map_while(Result::ok) {
            let _ = tell.send(line);
        }
    });
    (Running(tool), lines)
}

/// The first line that holds each of `parts`.
fn line_with(lines: &Receiver<String>, parts: &[&str]) -> String {
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut seen = Vec::new();
    loop {
        match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) if parts.iter().all(|part| line.contains(part)) => return line,
            Ok(line) => seen.push(line),
            Err(_) => panic!("no line with {parts:?} in {seen:#?}"),
        }
    }
}

#[test]
fn the_app_never_answers_for_this_macs_name() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped: announces a service on the network");
        return;
    }
    let computer = says("scutil", &["--get", "ComputerName"]);
    let own_name = says("scutil", &["--get", "LocalHostName"]);
    // A longer name than fits is cut (`discovery::hostname`).
    let shown = &computer[..computer.floor_char_boundary(42)];
    let instance = format!("EternalMonitor ({shown})");
    let port = std::net::UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port();
    let dir = std::env::temp_dir().join(format!("em-mac-name-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    std::fs::write(
        dir.join("EternalMonitor/diagnostics-upload-disabled"),
        "test",
    )
    .unwrap();

    let (_browser, listed) = dns_sd(&["-B", "_eternaldisplay._udp", "local"]);
    let app = Running(
        Command::new(env!("CARGO_BIN_EXE_eternal-host"))
            .arg(port.to_string())
            .env("APPDATA", &dir)
            .env("ETERNAL_HEADLESS", "1")
            .env("ETERNAL_TRANSPORT_V3", "0")
            .env("ETERNAL_CAPTURE", "synthetic")
            .env("ETERNAL_SYNTH_SIZE", "320x180")
            .env("ETERNAL_ENCODER", "libx264")
            .env("ETERNAL_USB_DIRECT", "")
            .env_remove("COMPUTERNAME")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );

    // Under the name in System Settings, on the host name macOS has.
    line_with(&listed, &[" Add ", &instance]);
    let (_resolver, resolved) = dns_sd(&["-L", &instance, "_eternaldisplay._udp", "local"]);
    line_with(
        &resolved,
        &[&format!("can be reached at {own_name}.local.:{port} ")],
    );
    line_with(
        &resolved,
        &["proto=2", "platform=macos", "version=", "name="],
    );

    // Without a socket on the mDNS port nothing can answer from here.
    let pid = app.0.id().to_string();
    let sockets = says("lsof", &["-nP", "-a", "-p", &pid, "-iUDP"]);
    assert!(sockets.contains(&format!(":{port}")), "{sockets}");
    assert!(!sockets.contains(":5353"), "{sockets}");

    // macOS had renamed the Mac within seconds.
    std::thread::sleep(Duration::from_secs(10));
    assert_eq!(says("scutil", &["--get", "LocalHostName"]), own_name);
    assert_eq!(says("scutil", &["--get", "ComputerName"]), computer);

    // Killed, so it can't say goodbye itself. macOS does.
    drop(app);
    line_with(&listed, &[" Rmv ", &instance]);
    let _ = std::fs::remove_dir_all(&dir);

    // A rename reaches whoever looks at the service, which stays.
    let service = eternal_host::bonjour::Announcement::start(port, "Studio", "2").unwrap();
    line_with(&listed, &[" Add ", &instance]);
    let (_resolver, resolved) = dns_sd(&["-L", &instance, "_eternaldisplay._udp", "local"]);
    line_with(&resolved, &["platform=macos", "name=Studio"]);
    service.rename("Attic", "2");
    line_with(&resolved, &["platform=macos", "name=Attic"]);
    let gone = |line: String| line.contains(" Rmv ");
    assert!(!listed.try_iter().any(gone), "the service was gone");
}
