//! The real app with its window, ended in the ways that never come back to
//! `main`: a termination signal, and what Cmd+Q, Quit in the Dock and a
//! sign-out send. A connected device hears goodbye and the whole teardown
//! runs. Opens a window, so it runs in CI only.
#![cfg(target_os = "macos")]

use std::net::UdpSocket;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use eternal_host::settings::SettingsFile;
use eternal_wire::v2::control::{
    encode_control, parse_control, ControlMessage, Hello2, HelloStatus, CAP_DECODE_H264,
    FEATURE_SUPPORTS_NACK,
};

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(40);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The running app. A failed test shows its log and leaves no app behind.
struct Host {
    app: Child,
    log: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = self.app.kill();
            let log = std::fs::read_to_string(&self.log);
            eprintln!("{}", log.as_deref().unwrap_or("no log"));
        }
    }
}

/// Quits `host` as macOS does: it gets the same Apple event.
fn ask_to_quit(host: &Child) {
    use objc2::{class, msg_send, runtime::AnyObject, runtime::Bool};
    wait("macOS knows the app", || {
        // SAFETY: plain AppKit calls on an object macOS returns or nil.
        unsafe {
            let app: *mut AnyObject = msg_send![
                class!(NSRunningApplication),
                runningApplicationWithProcessIdentifier: host.id() as i32
            ];
            let asked: Bool = msg_send![app, terminate];
            !app.is_null() && asked.as_bool()
        }
    });
}

fn terminate(host: &Child) {
    // SAFETY: the process this test started and hasn't waited for.
    assert_eq!(unsafe { libc::kill(host.id() as i32, libc::SIGTERM) }, 0);
}

#[test]
fn every_quit_runs_the_whole_teardown() {
    if std::env::var_os("CI").is_none() {
        eprintln!("skipped: opens the app's window");
        return;
    }
    for (name, quit) in [
        ("signal", terminate as fn(&Child)),
        ("quit", ask_to_quit as fn(&Child)),
    ] {
        let dir = std::env::temp_dir().join(format!("em-mac-quit-{name}-{}", std::process::id()));
        let app_dir = dir.join("EternalMonitor");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(app_dir.join("diagnostics-upload-disabled"), "test").unwrap();
        std::fs::write(
            app_dir.join("settings.json"),
            serde_json::to_vec(&SettingsFile {
                require_pairing: false,
                transport_v3: false,
                ..SettingsFile::default()
            })
            .unwrap(),
        )
        .unwrap();
        let log = app_dir.join("logs").join("eternal-host-session.log");
        let says = |text: &str| std::fs::read_to_string(&log).is_ok_and(|log| log.contains(text));
        let port = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let app = Command::new(env!("CARGO_BIN_EXE_eternal-host"))
            .arg(port.to_string())
            .env("APPDATA", &dir)
            .env("ETERNAL_CAPTURE", "synthetic")
            .env("ETERNAL_SYNTH_SIZE", "320x180")
            .env("ETERNAL_ENCODER", "libx264")
            .env("ETERNAL_USB_DIRECT", "")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut host = Host {
            app,
            log: log.clone(),
        };
        wait("the window is there", || says("Window language"));

        let device = UdpSocket::bind("127.0.0.1:0").unwrap();
        device
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let hello = encode_control(
            0,
            1,
            &ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 1,
                listen_port: device.local_addr().unwrap().port(),
                decoder_caps: CAP_DECODE_H264,
                feature_caps: FEATURE_SUPPORTS_NACK,
                screen_px_w: 1280,
                screen_px_h: 720,
                screen_pt_w: 1280,
                screen_pt_h: 720,
                refresh_hz: 60,
                device_name: "Test device".into(),
                device_id: 7,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            }),
        );
        let mut packet = [0u8; 2048];
        // The picture keeps arriving, so this reads on until there is a gap:
        // a full socket buffer would lose the goodbye.
        let mut hears = |wanted: fn(&ControlMessage) -> bool| {
            for _ in 0..500 {
                let Ok(len) = device.recv(&mut packet) else {
                    return false;
                };
                if parse_control(&packet[..len]).is_ok_and(|(_, message)| wanted(&message)) {
                    return true;
                }
            }
            false
        };
        wait("the device connects", || {
            device.send_to(&hello, ("127.0.0.1", port)).unwrap();
            hears(
                |message| matches!(message, ControlMessage::HelloAck(ack) if ack.status == HelloStatus::Ok),
            )
        });

        quit(&host.app);
        wait("the device hears goodbye", || {
            hears(|message| matches!(message, ControlMessage::Bye(_)))
        });
        let mut ended = None;
        wait("the app ends", || {
            ended = host.app.try_wait().unwrap();
            ended.is_some()
        });
        assert!(says("EternalMonitor shutting down"), "{name}: {ended:?}");
        assert!(!says("The window did not close"), "{name}");
        assert_eq!(ended.unwrap().code(), Some(0), "{name}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
