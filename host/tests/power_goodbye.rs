//! When Windows puts the PC to sleep, shuts it down or signs the user out
//! while an iPad streams, the iPad that understands it hears why, an older
//! one hears nothing as before, and the session's summary is written first.
//! Drives the real transport loop with a fake iPad on loopback and gives it
//! the messages Windows would; nothing here sleeps or shuts down a PC.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eternal_host::control::SharedControl;
use eternal_host::power::{self, Message, SLEEP_WAIT, SUMMARY_WAIT};
use eternal_host::transport;
use eternal_host::transport::session::NotStreaming;
use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, Hello2, HelloStatus, CAP_DECODE_H264,
    FEATURE_POWER_BYE, FEATURE_STANDBY_STATUS, FEATURE_SUPPORTS_NACK, STANDBY_HELLO2_LEN,
};
use tokio::sync::mpsc;

#[path = "support/free_port.rs"]
mod free_port;
use free_port::on_a_free_port;

#[cfg(target_os = "linux")]
#[path = "support/logind.rs"]
mod logind;

/// The tests share the environment and the session log; one at a time.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Keeps the session log, which a summary written before a shutdown goes
/// to directly, out of the real app data folder.
fn private_app_data() -> std::path::PathBuf {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("em-power-goodbye-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("APPDATA", &dir);
        dir
    })
    .clone()
}

fn hello(nonce: u32, listen_port: u16, feature_caps: u16) -> Vec<u8> {
    encode_control(
        0,
        nonce,
        &ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: nonce,
            listen_port,
            decoder_caps: CAP_DECODE_H264,
            feature_caps,
            screen_px_w: 1280,
            screen_px_h: 720,
            screen_pt_w: 1280,
            screen_pt_h: 720,
            refresh_hz: 60,
            device_name: "Power test iPad".into(),
            device_id: 7,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        }),
    )
}

/// A fake iPad streaming from a real transport on loopback.
struct Rig {
    shared: SharedControl,
    ipad: UdpSocket,
    host: SocketAddr,
    caps: u16,
    nal_tx: Option<mpsc::Sender<eternal_host::encoder::NALUnit>>,
    transport: Option<std::thread::JoinHandle<()>>,
}

impl Rig {
    fn start(caps: u16) -> Self {
        let mut rig = Self::listening(caps);
        assert_eq!(rig.connect(1), Some(HelloStatus::Ok), "the iPad streams");
        rig
    }

    fn listening(caps: u16) -> Self {
        eternal_host::clock::init();
        private_app_data();
        // Never reach a real iPad over USB.
        std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
        let (port, shared) = on_a_free_port(10_000_000);
        shared.pairing.lock().required = false;
        shared.running.store(true, Ordering::SeqCst);
        let (nal_tx, nal_rx) = mpsc::channel(4);
        let control = shared.clone();
        let transport = std::thread::spawn(move || {
            let (_audio_tx, audio_rx) = mpsc::channel(4);
            let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(transport::start_sender(
                    nal_rx,
                    audio_rx,
                    port,
                    control,
                    supervisor_tx,
                    1,
                ))
                .unwrap();
        });
        let ipad = UdpSocket::bind("127.0.0.1:0").unwrap();
        ipad.set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        Self {
            shared,
            ipad,
            host: SocketAddr::from(([127, 0, 0, 1], port)),
            caps,
            nal_tx: Some(nal_tx),
            transport: Some(transport),
        }
    }

    /// Sends HELLO2 `nonce` until an answer comes, for at most `patience`.
    fn ask(&self, nonce: u32, patience: Duration) -> Option<HelloStatus> {
        let port = self.ipad.local_addr().unwrap().port();
        let until = Instant::now() + patience;
        let mut bytes = [0; 2048];
        while Instant::now() < until {
            assert!(
                !self.transport.as_ref().unwrap().is_finished(),
                "the transport ended early"
            );
            self.ipad
                .send_to(&hello(nonce, port, self.caps), self.host)
                .unwrap();
            let asked = Instant::now();
            while asked.elapsed() < Duration::from_millis(200) {
                if let Ok(len) = self.ipad.recv(&mut bytes) {
                    if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&bytes[..len]) {
                        if ack.client_nonce == nonce {
                            return Some(ack.status);
                        }
                    }
                }
            }
        }
        None
    }

    fn connect(&mut self, nonce: u32) -> Option<HelloStatus> {
        // The transport binds its socket first.
        self.ask(nonce, Duration::from_secs(30))
    }

    /// The goodbyes that arrive within `window`.
    fn goodbyes(&self, window: Duration) -> Vec<ByeReason> {
        let until = Instant::now() + window;
        let mut bytes = [0; 2048];
        let mut said = Vec::new();
        while Instant::now() < until {
            if let Ok(len) = self.ipad.recv(&mut bytes) {
                if let Ok((_, ControlMessage::Bye(reason))) = parse_control(&bytes[..len]) {
                    said.push(reason);
                }
            }
        }
        said
    }

    /// The goodbyes that arrived already, without waiting for more: those
    /// sent before whatever just returned.
    fn goodbyes_now(&self) -> Vec<ByeReason> {
        self.ipad.set_nonblocking(true).unwrap();
        let mut bytes = [0; 2048];
        let mut said = Vec::new();
        while let Ok(len) = self.ipad.recv(&mut bytes) {
            if let Ok((_, ControlMessage::Bye(reason))) = parse_control(&bytes[..len]) {
                said.push(reason);
            }
        }
        self.ipad.set_nonblocking(false).unwrap();
        said
    }

    /// Stops the transport as for an automatic restart, which keeps the
    /// session, and answers on its port with the standby responder once
    /// that answers.
    fn restart(&mut self) -> transport::standby::Standby {
        self.shared
            .session
            .lock()
            .set_not_streaming(Some(NotStreaming::Restarting));
        self.shared.stop();
        self.transport.take().unwrap().join().unwrap();
        let standby = transport::standby::Standby::start(self.host.port(), self.shared.clone())
            .expect("the standby responder starts");
        // Another device's HELLO2 hears that the PC restarts.
        let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
        probe
            .set_read_timeout(Some(Duration::from_millis(50)))
            .unwrap();
        let mut asked = encode_control(
            0,
            900,
            &ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 900,
                listen_port: probe.local_addr().unwrap().port(),
                decoder_caps: CAP_DECODE_H264,
                feature_caps: FEATURE_STANDBY_STATUS,
                screen_px_w: 1280,
                screen_px_h: 720,
                screen_pt_w: 1280,
                screen_pt_h: 720,
                refresh_hz: 60,
                device_name: "Another iPad".into(),
                device_id: 8,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            }),
        );
        asked.resize(asked.len().max(STANDBY_HELLO2_LEN), 0);
        let until = Instant::now() + Duration::from_secs(10);
        let mut bytes = [0; 2048];
        loop {
            assert!(Instant::now() < until, "the standby responder answers");
            probe.send_to(&asked, self.host).unwrap();
            if let Ok(len) = probe.recv(&mut bytes) {
                if let Ok((_, ControlMessage::HelloAck(_))) = parse_control(&bytes[..len]) {
                    return standby;
                }
            }
        }
    }

    /// Gives the host `message` as its window would, and how long that took.
    fn tell(&self, message: Message) -> (isize, Duration) {
        let started = Instant::now();
        let answer = power::handle(&self.shared, message);
        (answer, started.elapsed())
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.shared.stop();
        drop(self.nal_tx.take());
        if let Some(transport) = self.transport.take() {
            let _ = transport.join();
        }
    }
}

fn session_log() -> String {
    std::fs::read_to_string(eternal_host::logging::session_log_path()).unwrap_or_default()
}

/// Sleep: the iPad that understands it hears that the PC went to sleep, in
/// the usual burst of three, before the message returns; then the PC answers
/// no HELLO2 until it wakes, and streams again after.
#[test]
fn sleep_tells_the_ipad_and_waking_lets_it_back() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = Rig::start(FEATURE_POWER_BYE | FEATURE_SUPPORTS_NACK);
    let (answer, took) = rig.tell(Message::Suspend);
    assert_eq!(answer, 1, "never asks Windows to wait");
    assert!(took < SLEEP_WAIT + Duration::from_millis(100), "{took:?}");
    assert_eq!(
        rig.goodbyes(Duration::from_millis(500)),
        [ByeReason::HostSleeping; 3]
    );
    assert!(!rig.shared.client_connected());

    assert_eq!(
        rig.ask(2, Duration::from_millis(600)),
        None,
        "no answer while it sleeps"
    );
    assert!(!rig.shared.client_connected());
    assert_eq!(rig.tell(Message::Resume).0, 1);
    assert_eq!(
        rig.connect(3),
        Some(HelloStatus::Ok),
        "streams again after waking"
    );
}

/// While the stream restarts, the standby responder keeps the session: a
/// sleep ends it there, and its goodbye has left before the message returns.
#[test]
fn sleep_during_a_restart_says_goodbye_before_the_message_returns() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = Rig::start(FEATURE_POWER_BYE | FEATURE_SUPPORTS_NACK);
    let standby = rig.restart();
    assert!(rig.shared.client_connected(), "kept across the restart");
    rig.goodbyes_now();
    let (answer, took) = rig.tell(Message::Suspend);
    assert_eq!(answer, 1);
    assert!(took < SLEEP_WAIT, "{took:?}");
    assert_eq!(rig.goodbyes_now(), [ByeReason::HostSleeping; 3]);
    assert!(!rig.shared.client_connected());
    standby.stop();
}

/// An iPad from before these goodbyes gets none, as before: it notices the
/// silence. Nothing waits for a goodbye that isn't coming.
#[test]
fn sleep_says_nothing_to_an_older_ipad() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let rig = Rig::start(FEATURE_SUPPORTS_NACK);
    let (answer, took) = rig.tell(Message::Suspend);
    assert_eq!(answer, 1);
    assert!(took < SLEEP_WAIT, "{took:?}");
    assert!(
        !rig.shared.client_connected(),
        "the session ended all the same"
    );
    let heard = rig.goodbyes(Duration::from_millis(500));
    assert!(heard.is_empty(), "{heard:?}");
}

/// Shutdown and sign-out: the iPad hears that the PC is powering off, and
/// the session's summary is in the session log on disk before the message
/// returns, ready for the next launch to upload.
#[test]
fn shutting_down_or_signing_out_says_so_and_saves_the_summary() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (nonce, message) in [
        (
            11,
            Message::EndSession {
                ending: true,
                logoff: false,
                close_app: false,
            },
        ),
        (
            12,
            Message::EndSession {
                ending: true,
                logoff: true,
                close_app: false,
            },
        ),
        (13, Message::SessionLogoff),
    ] {
        let mut rig = Rig::start(FEATURE_POWER_BYE);
        // Asking is not going: another app may still call it off.
        assert_eq!(rig.tell(Message::QueryEndSession).0, 1);
        assert!(rig.shared.client_connected());
        assert_eq!(
            rig.tell(Message::EndSession {
                ending: false,
                logoff: false,
                close_app: false,
            })
            .0,
            0
        );
        assert!(
            rig.shared.client_connected(),
            "a cancelled shutdown changes nothing"
        );
        // The session to end, under its own nonce.
        assert_eq!(rig.connect(nonce), Some(HelloStatus::Ok));

        let (answer, took) = rig.tell(message);
        assert_eq!(answer, 0, "{message:?}");
        assert!(took < SUMMARY_WAIT + Duration::from_millis(100), "{took:?}");
        // A sign-out's session change follows its end of session: the
        // repeat ends nothing, tells nothing and writes nothing again.
        let (_, repeat_took) = rig.tell(Message::SessionLogoff);
        assert!(repeat_took < Duration::from_millis(100), "{repeat_took:?}");
        let summary = format!(" nonce={nonce:016x} ");
        let summaries = session_log()
            .lines()
            .filter(|line| {
                line.contains("session_summary v=1 role=pc")
                    && line.contains(&summary)
                    && line.contains(" end=shutdown ")
            })
            .count();
        assert_eq!(summaries, 1, "{message:?}: one summary in the log");
        assert_eq!(
            rig.goodbyes(Duration::from_millis(500)),
            [ByeReason::HostPoweringOff; 3],
            "{message:?}"
        );
    }
}

/// Restart Manager closes the app for an installer, as Setup does on an
/// update, while the PC stays up: the stream ends as on a quit, with the
/// goodbye every iPad reads, not as the PC powering off. An update that
/// hands over to its new copy says connect again.
#[test]
fn an_installer_closing_the_app_ends_the_stream_as_a_quit() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for (nonce, handoff, bye) in [
        (21, false, ByeReason::UserDisconnect),
        (22, true, ByeReason::Error),
    ] {
        let mut rig = Rig::start(FEATURE_POWER_BYE);
        assert_eq!(rig.connect(nonce), Some(HelloStatus::Ok));
        if handoff {
            rig.shared
                .handoff
                .claim(eternal_host::handoff::Handoff::Update)
                .unwrap();
        }
        let (answer, took) = rig.tell(Message::EndSession {
            ending: true,
            logoff: false,
            close_app: true,
        });
        assert_eq!(answer, 0);
        assert!(took < SUMMARY_WAIT + Duration::from_millis(100), "{took:?}");
        assert_eq!(rig.goodbyes(Duration::from_millis(500)), [bye; 3]);
        assert!(
            !rig.shared.running.load(Ordering::SeqCst),
            "the stream stopped"
        );
        let summary = format!(" nonce={nonce:016x} ");
        assert!(
            session_log()
                .lines()
                .any(|line| line.contains("session_summary v=1 role=pc") && line.contains(&summary)),
            "no summary in the log"
        );
    }
}

/// The real window, given the message Windows sends before sleep, then
/// those Restart Manager sends to close the app for an installer. Windows
/// only: it checks the window gets Windows' messages and answers them, and
/// that closing the app takes the app's quit path once while the window
/// stays.
#[cfg(windows)]
#[test]
fn the_hidden_window_turns_windows_messages_into_goodbyes() {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsWindow, SendMessageW, ENDSESSION_CLOSEAPP, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
        WM_CLOSE, WM_ENDSESSION, WM_POWERBROADCAST,
    };

    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Register the window before the iPad connects. Registration may take
    // longer than the liveness timeout, and the test iPad sends no heartbeat.
    let mut rig = Rig::listening(FEATURE_POWER_BYE);
    let (quit_tx, quits) = std::sync::mpsc::channel();
    power::watch(
        rig.shared.clone(),
        Box::new(move || quit_tx.send(()).unwrap()),
    );
    let started = Instant::now();
    let hwnd = loop {
        if let Some(hwnd) = power::window() {
            break HWND(hwnd as _);
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the window opens"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(rig.connect(1), Some(HelloStatus::Ok), "the iPad streams");
    let answer = unsafe {
        SendMessageW(
            hwnd,
            WM_POWERBROADCAST,
            WPARAM(PBT_APMSUSPEND as usize),
            LPARAM(0),
        )
    };
    assert_eq!(answer.0, 1);
    assert_eq!(
        rig.goodbyes(Duration::from_millis(500)),
        [ByeReason::HostSleeping; 3]
    );
    let answer = unsafe {
        SendMessageW(
            hwnd,
            WM_POWERBROADCAST,
            WPARAM(PBT_APMRESUMEAUTOMATIC as usize),
            LPARAM(0),
        )
    };
    assert_eq!(answer.0, 1);
    assert_eq!(rig.ask(2, Duration::from_secs(10)), Some(HelloStatus::Ok));

    // Restart Manager closes the app: the quit goodbye, then the quit path.
    let answer = unsafe {
        SendMessageW(
            hwnd,
            WM_ENDSESSION,
            WPARAM(1),
            LPARAM(ENDSESSION_CLOSEAPP as isize),
        )
    };
    assert_eq!(answer.0, 0);
    assert_eq!(
        rig.goodbyes(Duration::from_millis(500)),
        [ByeReason::UserDisconnect; 3]
    );
    assert_eq!(
        quits.recv_timeout(Duration::from_secs(5)),
        Ok(()),
        "the app quits"
    );
    // Its WM_CLOSE that follows neither quits again nor destroys the window,
    // which still hears Windows.
    let answer = unsafe { SendMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0)) };
    assert_eq!(answer.0, 0);
    assert!(unsafe { IsWindow(hwnd) }.as_bool(), "the window stays");
    assert!(quits.recv_timeout(Duration::from_millis(500)).is_err());
    let answer = unsafe {
        SendMessageW(
            hwnd,
            WM_POWERBROADCAST,
            WPARAM(PBT_APMSUSPEND as usize),
            LPARAM(0),
        )
    };
    assert_eq!(answer.0, 1, "still answers Windows");
    unsafe {
        SendMessageW(
            hwnd,
            WM_POWERBROADCAST,
            WPARAM(PBT_APMRESUMEAUTOMATIC as usize),
            LPARAM(0),
        )
    };
}
