//! When Stop and update ends a stream, or the app quits, the iPad must hear
//! the host's goodbye however the transport stops, over UDP and over the USB
//! tunnel. Drives the real transport loop with a fake iPad on loopback.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eternal_host::control::SharedControl;
use eternal_host::transport::link::{read_datagram, read_preamble, write_datagram, PeerId};
use eternal_host::transport::session::{ConfigSource, StageFailure, StreamStop};
use eternal_host::transport::{self};
use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, Hello2, ScreenState, StreamConfig,
    CAP_DECODE_H264, MODE_TABLET, SCREEN_MODE,
};
use tokio::sync::mpsc;

/// The tests share ETERNAL_USB_DIRECT; run them one at a time.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct Config;

impl ConfigSource for Config {
    fn stream_config(&self) -> StreamConfig {
        StreamConfig {
            stream_epoch: 1,
            width: 1280,
            height: 720,
            fps: 60,
            codec: 0,
            flags: 0,
            bitrate_bps: 10_000_000,
        }
    }

    fn host_name(&self) -> String {
        "TEST-HOST".into()
    }
}

fn hello() -> ControlMessage {
    ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 1,
        listen_port: 0,
        decoder_caps: CAP_DECODE_H264,
        feature_caps: 0,
        screen_px_w: 1280,
        screen_px_h: 720,
        screen_pt_w: 1280,
        screen_pt_h: 720,
        refresh_hz: 60,
        device_name: "Goodbye test iPad".into(),
        device_id: 0,
        preferred_fps: 0,
        auth_token: [0; 16],
        pairing_code: 0,
    })
}

fn is_bye(bytes: &[u8], reason: ByeReason) -> bool {
    matches!(parse_control(bytes), Ok((_, ControlMessage::Bye(said))) if said == reason)
}

/// The transport binds every address, so the port must be free on all.
fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.local_addr())
        .map(|a| a.port())
        .unwrap()
}

/// How the stream ends.
#[derive(Clone, Copy)]
enum End {
    /// Stop and update.
    Update,
    /// The app quits.
    Quit,
    /// The app quits for "Restart EternalMonitor".
    Restart,
    /// The encoder kept failing: it closed its channel as it exited, and the
    /// supervisor, on hearing why, gave up (the storm brake).
    GaveUp,
    /// The iPad becomes a graphics tablet.
    Mode,
}

/// The screen as the iPad hears it with [`End::Mode`].
const TABLET: ScreenState = ScreenState {
    handled: 0,
    can: 1 << SCREEN_MODE,
    busy: 1 << SCREEN_MODE,
    modes: 0x0E,
    mode: MODE_TABLET,
    side: 0,
    turn: 0,
    text: 0,
    fit: 0,
};

/// How the transport stops after the stream ended.
enum Stop {
    /// The host is closing: `running` goes false.
    Shutdown,
    /// The encoder stopped first and closed its channel, then the host
    /// closes.
    EncoderEof,
}

/// How many goodbyes with `reason` a UDP iPad received: the stream ended and
/// the transport stopped the given way.
fn udp_goodbyes(end: End, stop: Stop, reason: ByeReason) -> usize {
    let heard = udp_heard(end, stop);
    let goodbyes = heard.iter().filter(|bytes| is_bye(bytes, reason));
    goodbyes.count()
}

/// Everything that iPad received.
fn udp_heard(end: End, stop: Stop) -> Vec<Vec<u8>> {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    eternal_host::clock::init();
    // Never reach a real iPad: this unreachable endpoint stands in for USB.
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let ipad = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = free_udp_port();
        let shared = SharedControl::new(port, 10_000_000);
        shared.pairing.lock().required = false;
        shared.running.store(true, Ordering::SeqCst);
        let peer = PeerId::udp(ipad.local_addr().unwrap());
        let admitted =
            shared
                .session
                .lock()
                .handle_control(peer, 0, hello(), &Config, Instant::now());
        assert_eq!(admitted.new_target, Some(peer));
        let (nal_tx, nal_rx) = mpsc::channel(4);
        let mut nal_tx = Some(nal_tx);
        let (_audio_tx, audio_rx) = mpsc::channel(4);
        let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
        let control = shared.clone();
        let transport = tokio::spawn(async move {
            transport::start_sender(nal_rx, audio_rx, port, control, supervisor_tx, 1)
                .await
                .unwrap()
        });
        // Let the loop take its first ticks.
        tokio::time::sleep(Duration::from_millis(40)).await;
        match end {
            End::GaveUp => {
                // The encoder thread drops its sender before its exit report
                // reaches the supervisor. Longer than a liveness tick: the
                // transport used to end here, before the goodbye existed.
                drop(nal_tx.take());
                tokio::time::sleep(Duration::from_millis(400)).await;
                eternal_host::diagnostics::stop_session(
                    &shared,
                    StreamStop::GaveUp(StageFailure::Encoder),
                );
            }
            End::Mode => {
                let why = StreamStop::ModeChange(Some(TABLET));
                eternal_host::diagnostics::stop_session(&shared, why);
            }
            End::Update => assert!(shared.session.lock().begin_update(true)),
            End::Quit => eternal_host::diagnostics::log_session_end_at_quit(&shared),
            End::Restart => {
                shared
                    .handoff
                    .claim(eternal_host::handoff::Handoff::Restart)
                    .unwrap();
                eternal_host::diagnostics::log_session_end_at_quit(&shared);
            }
        }
        match stop {
            Stop::Shutdown => shared.stop(),
            Stop::EncoderEof => {
                drop(nal_tx.take());
                shared.stop();
            }
        }
        // Only a backstop for a transport that never stops. It stops at its
        // next liveness tick, 250 ms away, but a loaded machine can leave
        // this thread unscheduled for longer than that.
        tokio::time::timeout(Duration::from_secs(30), transport)
            .await
            .expect("the transport stops")
            .unwrap();
        assert!(
            shared.session.lock().take_goodbye().is_none(),
            "the goodbye was not left behind"
        );
        let mut bytes = [0; 2048];
        let mut heard = Vec::new();
        while let Ok(Ok((len, _))) =
            tokio::time::timeout(Duration::from_millis(100), ipad.recv_from(&mut bytes)).await
        {
            heard.push(bytes[..len].to_vec());
        }
        heard
    })
}

/// One lost datagram must not turn a planned update into a lost connection.
#[test]
fn udp_goodbye_is_a_short_burst() {
    assert_eq!(
        udp_goodbyes(End::Update, Stop::Shutdown, ByeReason::HostShuttingDown),
        3
    );
}

/// The encoder can close its channel before the next liveness tick while the
/// host shuts down; the goodbye must still go out.
#[test]
fn encoder_eof_still_says_goodbye() {
    assert!(udp_goodbyes(End::Update, Stop::EncoderEof, ByeReason::HostShuttingDown) >= 1);
}

/// Quitting used to end the session without a word: the iPad waited out a
/// lost signal and then tried to reconnect to a PC that had closed. It now
/// hears that the PC ended the session, the goodbye that keeps it from
/// reconnecting by itself.
#[test]
fn quitting_tells_the_ipad_the_pc_ended_the_session() {
    assert_eq!(
        udp_goodbyes(End::Quit, Stop::Shutdown, ByeReason::UserDisconnect),
        3
    );
}

/// The storm brake gives up after the encoder kept failing. The encoder
/// closes its channel before the supervisor hears why, so the transport must
/// still be there to send the goodbye the supervisor leaves.
#[test]
fn giving_up_on_a_failing_encoder_tells_the_ipad_to_connect_again() {
    assert_eq!(
        udp_goodbyes(End::GaveUp, Stop::Shutdown, ByeReason::Error),
        3
    );
}

/// Stop lands while a pipeline generation is starting: after the supervisor
/// re-armed `running`, before the new transport reopened to clients. The
/// stopped session's goodbye is current, and the transport going up must
/// send it on its way out. Startup used to take it for one left while no
/// transport ran and drop it, and the iPad timed out instead of showing the
/// card.
#[test]
fn a_stop_during_startup_still_says_goodbye() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    eternal_host::clock::init();
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let goodbyes = runtime.block_on(async {
        let ipad = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = free_udp_port();
        let shared = SharedControl::new(port, 10_000_000);
        shared.pairing.lock().required = false;
        // The new generation's `running`, re-armed before its threads start.
        shared.running.store(true, Ordering::SeqCst);
        let peer = PeerId::udp(ipad.local_addr().unwrap());
        // The session carried over from the previous generation.
        shared
            .session
            .lock()
            .handle_control(peer, 0, hello(), &Config, Instant::now());
        // Stop, as the supervisor's stop_pipeline does it.
        eternal_host::diagnostics::stop_session(&shared, StreamStop::User);
        shared.stop();
        let (_nal_tx, nal_rx) = mpsc::channel(4);
        let (_audio_tx, audio_rx) = mpsc::channel(4);
        let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
        let control = shared.clone();
        tokio::time::timeout(
            Duration::from_secs(30),
            transport::start_sender(nal_rx, audio_rx, port, control, supervisor_tx, 1),
        )
        .await
        .expect("the transport stops")
        .unwrap();
        assert!(
            shared.session.lock().take_goodbye().is_none(),
            "the goodbye was not left behind"
        );
        let mut bytes = [0; 2048];
        let mut goodbyes = 0;
        while let Ok(Ok((len, _))) =
            tokio::time::timeout(Duration::from_millis(100), ipad.recv_from(&mut bytes)).await
        {
            goodbyes += usize::from(is_bye(&bytes[..len], ByeReason::UserDisconnect));
        }
        goodbyes
    });
    assert_eq!(goodbyes, 3);
}

/// A restart hands over to a new copy that is back in seconds: the iPad is
/// told to connect again, at once.
#[test]
fn a_restart_tells_the_ipad_to_connect_again() {
    assert_eq!(
        udp_goodbyes(End::Restart, Stop::Shutdown, ByeReason::Error),
        3
    );
}

/// The iPad hears the new mode before the first goodbye, so it follows the
/// change and never takes it for a lost PC.
#[test]
fn a_change_of_mode_is_said_before_the_goodbye() {
    let heard: Vec<ControlMessage> = udp_heard(End::Mode, Stop::Shutdown)
        .iter()
        .filter_map(|bytes| Some(parse_control(bytes).ok()?.1))
        .filter(|said| {
            matches!(
                said,
                ControlMessage::ScreenState(_) | ControlMessage::Bye(_)
            )
        })
        .collect();
    let state = ControlMessage::ScreenState(TABLET);
    let bye = ControlMessage::Bye(ByeReason::Error);
    assert_eq!(
        heard,
        [&state, &state, &state, &bye, &bye, &bye].map(Clone::clone)
    );
}

/// Over USB the goodbye is queued for a writer task; the transport must wait
/// for it to be written, and not wait long. The tunnel itself belongs to the
/// process-wide USB hub, which keeps it open across pipeline stops, so the
/// one goodbye arrives on a link that stays open.
#[test]
fn usb_goodbye_arrives_before_the_link_closes() {
    usb_goodbye(End::Update, ByeReason::HostShuttingDown);
}

/// Quitting over the cable: the iPad used to see the tunnel close and showed
/// an unplugged cable.
#[test]
fn quitting_over_usb_says_goodbye_before_the_link_closes() {
    usb_goodbye(End::Quit, ByeReason::UserDisconnect);
}

fn usb_goodbye(end: End, reason: ByeReason) {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    eternal_host::clock::init();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        std::env::set_var(
            "ETERNAL_USB_DIRECT",
            listener.local_addr().unwrap().to_string(),
        );
        let port = free_udp_port();
        let shared = SharedControl::new(port, 10_000_000);
        shared.pairing.lock().required = false;
        shared.running.store(true, Ordering::SeqCst);
        let (_nal_tx, nal_rx) = mpsc::channel(4);
        let (_audio_tx, audio_rx) = mpsc::channel(4);
        let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
        let control = shared.clone();
        let transport = tokio::spawn(async move {
            transport::start_sender(nal_rx, audio_rx, port, control, supervisor_tx, 1)
                .await
                .unwrap()
        });
        let (mut ipad, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
            .await
            .unwrap()
            .unwrap();
        read_preamble(&mut ipad).await.unwrap();
        write_datagram(&mut ipad, &encode_control(0, 1, &hello()))
            .await
            .unwrap();
        loop {
            let bytes = tokio::time::timeout(Duration::from_secs(3), read_datagram(&mut ipad))
                .await
                .unwrap()
                .unwrap();
            if matches!(parse_control(&bytes), Ok((_, ControlMessage::HelloAck(_)))) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        match end {
            End::Update => assert!(shared.session.lock().begin_update(true)),
            End::Quit | End::Restart | End::GaveUp | End::Mode => {
                eternal_host::diagnostics::log_session_end_at_quit(&shared)
            }
        }
        shared.stop();
        let stopping = Instant::now();
        tokio::time::timeout(Duration::from_secs(2), transport)
            .await
            .expect("the transport stops")
            .unwrap();
        let stopped_in = stopping.elapsed();
        // Everything the transport wrote before it stopped, until the link
        // goes quiet.
        let mut goodbyes = 0;
        loop {
            match tokio::time::timeout(Duration::from_millis(500), read_datagram(&mut ipad)).await {
                Ok(Ok(bytes)) => goodbyes += usize::from(is_bye(&bytes, reason)),
                Ok(Err(error)) => panic!("the USB hub closed the tunnel: {error}"),
                Err(_) => break,
            }
        }
        std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
        assert_eq!(goodbyes, 1, "goodbyes written before the transport stopped");
        // One liveness tick (250 ms) plus a short flush, not a long hang.
        assert!(stopped_in < Duration::from_millis(800), "{stopped_in:?}");
    });
}
