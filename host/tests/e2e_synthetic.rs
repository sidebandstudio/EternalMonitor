//! End-to-end pipeline test over protocol v2: the REAL supervisor +
//! capture(synthetic) + encoder(libx264) + UDP transport, talked to by a fake
//! receiver speaking the same wire protocol as the iPad.
//!
//! Proves, on any dev machine or CI runner with FFmpeg:
//! - HELLO2/HELLO_ACK session establishment (nonzero session id, host timing),
//! - media flows as v2 datagrams stamped with that session id,
//! - the first delivered frame is a parameter-set-bearing keyframe,
//! - decoded pictures carry advancing frame counters (real video end to end),
//! - host heartbeats arrive while streaming,
//! - a client KEYFRAME_REQUEST forces an IDR ahead of the natural GOP,
//! - BYE stops the media stream promptly,
//! - shutdown is bounded.

use std::collections::HashMap;
use std::net::UdpSocket;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use eternal_host::capture::synthetic::decode_frame_counter_from_luma;
use eternal_host::control::SupervisorCommand;
use eternal_host::gpu::GpuInfo;
use eternal_host::pipeline;
use eternal_host::transport::session::EndReason;
use eternal_wire::h264::contains_nal_type;
use eternal_wire::reassembly::{AddOutcome, Reassembler, MAX_STALL_ALLOWANCE};
use eternal_wire::v2::control::{
    encode_control, parse_control, ByeReason, ControlMessage, Hello2, HelloAck, HelloStatus,
    KeyframeReason, KeyframeRequest, Ping, ReceiverReport, CAP_DECODE_H264,
    HOSTCAP_KEYFRAME_PER_LOSS,
};
use eternal_wire::v2::media::MediaHeader;
use eternal_wire::v2::{classify, Classified};

#[path = "support/free_port.rs"]
mod free_port;
use free_port::on_a_free_port;

/// The fake virtual display exists in debug builds only.
#[cfg(debug_assertions)]
#[path = "e2e_synthetic/fix_it.rs"]
mod fix_it;
#[cfg(debug_assertions)]
#[path = "e2e_synthetic/second_screen.rs"]
mod second_screen;

/// Tests share process-global env (ETERNAL_*); run them one at a time.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Holds [`ENV_LOCK`] for one test and, when dropped (also while the test
/// panics), puts the ETERNAL_* variables back as they were. A failed test
/// then neither poisons the lock for the rest of the binary nor leaves
/// settings such as ETERNAL_DROP behind for the next test.
struct TestEnv {
    before: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

fn test_env() -> TestEnv {
    let lock = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    TestEnv {
        before: eternal_vars(),
        _lock: lock,
    }
}

fn eternal_vars() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os()
        .filter(|(name, _)| name.to_string_lossy().starts_with("ETERNAL_"))
        .collect()
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        for (name, _) in eternal_vars() {
            std::env::remove_var(name);
        }
        for (name, value) in &self.before {
            std::env::set_var(name, value);
        }
    }
}

#[test]
fn a_failed_test_neither_poisons_the_env_lock_nor_leaks_its_settings() {
    let leaked = std::thread::spawn(|| {
        let _env = test_env();
        std::env::set_var("ETERNAL_TEST_LEAK", "1");
        panic!("a test that fails while it holds the env");
    })
    .join();
    assert!(leaked.is_err());
    let _env = test_env();
    assert!(std::env::var_os("ETERNAL_TEST_LEAK").is_none());
}

/// Surface the host's tracing in test output (best effort, once per process).
///
/// No thread under test may block on a log sink, as in production. A redirected
/// stderr on a busy disk stalled FFmpeg's decode-error logging inside the fake
/// iPad's packet loop for 4-32 s, past the host's 3 s liveness window. FFmpeg
/// therefore logs through tracing, and live output is bounded and lossy.
fn init_test_tracing() {
    // Never let a synthetic test claim a physically connected iPad. The USB
    // test replaces this unreachable endpoint with its own loopback listener.
    std::env::set_var("ETERNAL_USB_DIRECT", "127.0.0.1:0");
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, priority: i32) -> i32;
        }
        // Match UDPReceiver's userInteractive queue. Capture and encode already
        // use this class; a default-priority fake receiver can miss a repair
        // deadline while those producer threads keep filling its socket.
        assert_eq!(unsafe { pthread_set_qos_class_self_np(0x21, 0) }, 0);
    }
    use tracing_subscriber::EnvFilter;
    static LIVE_OUTPUT: std::sync::OnceLock<tracing_appender::non_blocking::WorkerGuard> =
        std::sync::OnceLock::new();
    use tracing_subscriber::prelude::*;
    let subscriber = tracing_subscriber::fmt().with_env_filter(
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
    );
    // Captured output is an in-memory buffer; --nocapture writes to the real stdout.
    let nocapture = std::env::args().any(|arg| arg == "--nocapture" || arg == "--no-capture")
        || std::env::var("RUST_TEST_NOCAPTURE").is_ok_and(|value| value != "0");
    if nocapture {
        let (writer, guard) = eternal_host::logging::non_blocking_output(std::io::stdout());
        let subscriber = subscriber
            .with_writer(writer)
            .finish()
            .with(SummaryCapture)
            .with(eternal_host::diagnostics::FallbackWatch);
        if subscriber.try_init().is_ok() {
            let _ = LIVE_OUTPUT.set(guard);
        }
    } else {
        let _ = subscriber
            .with_test_writer()
            .finish()
            .with(SummaryCapture)
            .with(eternal_host::diagnostics::FallbackWatch)
            .try_init();
    }
    eternal_host::diagnostics::install_ffmpeg_logging();
}

/// The host's `session_summary` lines, as logged.
static SUMMARIES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// The reasons the supervisor gave for its automatic restarts, as logged.
static RESTARTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

struct SummaryCapture;

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SummaryCapture {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        #[derive(Default)]
        struct Message {
            message: Option<String>,
            reason: Option<String>,
        }
        impl tracing::field::Visit for Message {
            fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                if field.name() == "reason" {
                    self.reason = Some(value.to_owned());
                }
            }
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.message = Some(format!("{value:?}"));
                }
            }
        }
        let mut message = Message::default();
        event.record(&mut message);
        match message.message {
            Some(line) if line.starts_with("session_summary ") => {
                SUMMARIES.lock().unwrap().push(line);
            }
            Some(line) if line == "Pipeline stage failed — automatic restart scheduled" => {
                RESTARTS
                    .lock()
                    .unwrap()
                    .push(message.reason.unwrap_or_default());
            }
            _ => {}
        }
    }
}

/// The summaries logged so far that name `nonce`.
fn summaries_with_nonce(nonce: u32) -> Vec<String> {
    let nonce = format!(" nonce={nonce:016x} ");
    SUMMARIES
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains(&nonce))
        .cloned()
        .collect()
}

const SYNTH_W: u32 = 640;
const SYNTH_H: u32 = 360;
const WANT_DECODED_FRAMES: usize = 30;
const DEADLINE: Duration = Duration::from_secs(30);
/// Frames the host encodes while the USB reader stalls: 500 ms at 60 fps.
/// Counting frames rather than waiting a fixed time gives every machine the
/// same backlog to shed.
const STALL_FRAMES: u64 = 30;
/// How far behind the newest capture the reader may be once it has caught
/// up after the stall: 100 ms at 60 fps.
const CATCH_UP_FRAMES: i64 = 6;

#[test]
fn usb_framed_stream_end_to_end() {
    use eternal_host::stats::PIPELINE_STATS;
    use eternal_host::transport::link::{read_datagram, write_datagram};
    use eternal_wire::v2::control::HOSTCAP_USB;
    use std::sync::atomic::Ordering;

    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // Leave the port closed initially to exercise the direct-link retry path.
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    std::env::set_var("ETERNAL_USB_DIRECT", address.to_string());
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(async {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let listener = tokio::net::TcpListener::bind(address).await.unwrap();
        let mut stream = accept_host_tunnel(&listener, Duration::from_secs(30)).await;
        stream.set_nodelay(true).unwrap();
        socket2::SockRef::from(&stream).set_recv_buffer_size(32 * 1024).unwrap();
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2, proto_max: 2, client_nonce: 1, listen_port: 0,
            decoder_caps: CAP_DECODE_H264, feature_caps: 0,
            screen_px_w: SYNTH_W as u16, screen_px_h: SYNTH_H as u16,
            screen_pt_w: SYNTH_W as u16, screen_pt_h: SYNTH_H as u16,
            refresh_hz: 60, device_name: "USB E2E iPad".into(),
            device_id: 77, preferred_fps: 60, auth_token: [0; 16], pairing_code: 0,
        });
        write_datagram(&mut stream, &encode_control(0, 1, &hello)).await.unwrap();
        let ack = tokio::time::timeout(Duration::from_secs(10), read_datagram(&mut stream)).await.unwrap().unwrap();
        let (_, ControlMessage::HelloAck(ack)) = parse_control(&ack).unwrap() else { panic!("expected USB HELLO_ACK"); };
        assert_eq!(ack.status, HelloStatus::Ok);
        assert_ne!(ack.session_id, 0);
        assert_ne!(ack.host_caps & HOSTCAP_USB, 0);
        assert!(!shared.session.lock().client_supports_nack());

        let mut reassembler = Reassembler::new();
        // The read stall below would expire a frame it cut in two on the
        // wall clock; see stream_time.
        let origin = Instant::now();
        let mut recent = Vec::new();
        let mut decoder = H264TestDecoder::new();
        let started = Instant::now();
        let mut last_report = Instant::now();
        let mut msg_seq = 1;
        let mut decoded = 0;
        let mut after_recovery = 0;
        let mut heartbeats = 0;
        let mut resumed = None;
        let mut recovered = false;
        let mut recovery_ms = 0;
        let mut highest_seq = 0;
        // The last whole frame read, the frames read after the stall until
        // the recovery keyframe, and the capture and USB drop counts when the
        // stall began.
        let mut last_complete = 0;
        let mut stale = 0;
        let mut captured_before = 0;
        let mut dropped_before = 0;
        let mut caught_up = false;
        let mut behind = 0;
        let mut epoch = ack.stream_config.stream_epoch;
        let encoded = || PIPELINE_STATS.lock().encode_frame_count;
        // Earlier tests' pipelines count here too, so only differences mean
        // anything. Synthetic pictures carry their capture number.
        let captured = || PIPELINE_STATS.lock().capture_frame_count;
        // The wire numbers frames contiguously; the picture carries the
        // capture number, which skips captures the encoder never took.
        let mut last_counter: Option<u64> = None;
        let mut stall_counter = 0;
        while after_recovery < 30 || heartbeats == 0 || !caught_up {
            assert!(started.elapsed() < DEADLINE, "USB timed out: decoded={decoded}, recovered={recovered}, heartbeats={heartbeats}");
            if decoded >= 30 && resumed.is_none() {
                // Stop reading while the host encodes STALL_FRAMES frames.
                // Reports still go out, so the session stays.
                let stall_from = encoded();
                stall_counter = last_counter.unwrap_or(0);
                captured_before = captured();
                dropped_before = PIPELINE_STATS.lock().usb_frames_dropped;
                while encoded() < stall_from + STALL_FRAMES {
                    assert!(started.elapsed() < DEADLINE, "the host stopped encoding during the stall");
                    if last_report.elapsed() >= Duration::from_millis(300) {
                        last_report = Instant::now();
                        msg_seq += 1;
                        let report = ControlMessage::ReceiverReport(ReceiverReport {
                            stream_epoch: epoch, highest_seq, frames_complete: decoded,
                            decode_fps_x10: 600, ..ReceiverReport::default()
                        });
                        write_datagram(&mut stream, &encode_control(ack.session_id, msg_seq, &report)).await.unwrap();
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                resumed = Some(Instant::now());
            }
            if last_report.elapsed() >= Duration::from_millis(300) {
                last_report = Instant::now();
                msg_seq += 1;
                let report = ControlMessage::ReceiverReport(ReceiverReport {
                    stream_epoch: epoch, highest_seq, frames_complete: decoded,
                    decode_fps_x10: 600, ..ReceiverReport::default()
                });
                write_datagram(&mut stream, &encode_control(ack.session_id, msg_seq, &report)).await.unwrap();
            }
            // Only a backstop for a hung host; heartbeats come every second.
            let bytes = tokio::time::timeout(Duration::from_secs(10), read_datagram(&mut stream)).await.unwrap().unwrap();
            match classify(&bytes) {
                Classified::Control(_) => if matches!(parse_control(&bytes), Ok((_, ControlMessage::Heartbeat(_)))) { heartbeats += 1; },
                Classified::Media { .. } => {
                    let (header, payload) = MediaHeader::decode(&bytes).unwrap();
                    assert_eq!(header.session_id, ack.session_id);
                    assert!(!header.is_retransmit);
                    if recovered {
                        assert!(header.frame_seq >= highest_seq, "USB retained stale video after recovery: frame {} after {highest_seq}", header.frame_seq);
                    }
                    highest_seq = header.frame_seq;
                    epoch = header.stream_epoch;
                    if let AddOutcome::Completed(frame) = reassembler.add_fragment(header.frame_seq,
                        header.frag_index, header.frag_count, header.stream_epoch, payload, stream_time(origin, &header)) {
                        let frames = decoder.decode(&frame);
                        recent.push((header.frame_seq, header.is_keyframe, frames.clone()));
                        if recent.len() > 8 {
                            recent.remove(0);
                        }
                        for &counter in &frames {
                            assert!(last_counter.is_none_or(|last| counter > last),
                                "pictures go back; frame, keyframe and decoded counters, newest last: {recent:?}");
                            last_counter = Some(counter);
                        }
                        // How old a frame is depends on how fast this machine
                        // encodes, and how much of the stall the socket
                        // buffers took depends on the OS, so recovery is
                        // checked by frame numbers. What the socket buffers
                        // held comes first, fewer frames than the stall made.
                        // Then frames the link dropped are missing, and the
                        // stream resumes at a keyframe. From there it
                        // catches up to within a few frames of the newest
                        // capture, so the link does not stay behind.
                        // A link that replayed the stall would deliver all
                        // of it, with no gap. The wire numbers the frames it
                        // sends without gaps, so a gap is a frame the link
                        // dropped. A scheduled keyframe (GOP 30) right after
                        // such a drop would also pass as the recovery;
                        // nothing in the header tells it from the one the
                        // link asked for.
                        if let Some(resumed) = resumed {
                            if !recovered && header.is_keyframe && header.frame_seq > last_complete + 1 {
                                recovered = true;
                                recovery_ms = resumed.elapsed().as_millis();
                            } else if !recovered {
                                stale += 1;
                                assert!(stale < STALL_FRAMES,
                                    "USB did not drop the stall and resume at a keyframe: {stale} frames after it, the last {}", header.frame_seq);
                            }
                            // Captures since the stall began, added to the
                            // last picture shown then: the newest capture,
                            // less the pipeline's lag before the stall.
                            if let Some(&counter) = frames.last() {
                                let newest = stall_counter + (captured() - captured_before);
                                behind = newest as i64 - counter as i64;
                                // The loop ends only on a frame that is caught up.
                                caught_up = recovered && behind <= CATCH_UP_FRAMES;
                            }
                        }
                        last_complete = header.frame_seq;
                        decoded += frames.len() as u32;
                        if recovered && !frames.is_empty() {
                            after_recovery += frames.len();
                        }
                    }
                }
                _ => panic!("unexpected USB packet"),
            }
        }
        // A drop before the stall is not the stall's. A stream restart zeroes
        // the counter, which leaves none to the stall.
        let dropped = PIPELINE_STATS.lock().usb_frames_dropped.saturating_sub(dropped_before);
        assert!(dropped > 0, "a read stall of {STALL_FRAMES} frames must overflow the video queue");
        assert_eq!(PIPELINE_STATS.lock().transport_retransmits, 0);
        eprintln!("USB_E2E decoded={decoded} after_recovery={after_recovery} heartbeats={heartbeats} dropped={dropped} stale={stale} behind={behind} recovery_ms={recovery_ms}");

        // With the second screen selected, a connecting iPad gets the mirror
        // from the running pipeline at once, while the virtual display starts
        // beside it. 0.3.2 restarted the pipeline first and sent no video
        // until the display had attached or a 10 s wait ran out; the iPad
        // gives up 10 s after the handshake, and over USB it was dialed again
        // into the same restart. Here the start fails at once (no driver
        // with synthetic capture), and the reconnect after it mirrors too.
        // The epoch and generation checks prove there was no restart first,
        // and each mirror must decode within the iPad's 10 s. The 30 s
        // deadlines after it are only backstops.
        use eternal_host::capture::second_screen;
        use eternal_host::control::{CaptureTarget, VddStatus};
        use eternal_host::supervisor::CURRENT_GENERATION;
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::WaitingForClient;
        let generation = CURRENT_GENERATION.load(Ordering::SeqCst);
        let ControlMessage::Hello2(mut next_hello) = hello else { unreachable!() };
        let mut session = 0;
        for attempt in 1..=2 {
            next_hello.client_nonce += 1;
            let sent = Instant::now();
            write_datagram(&mut stream, &encode_control(0, 1, &ControlMessage::Hello2(next_hello.clone()))).await.unwrap();
            let (frame_epoch, decoded) =
                first_decoded_frame(&mut stream, &mut session, &mut msg_seq, None, sent + Duration::from_secs(10)).await;
            assert_eq!(frame_epoch, epoch, "the mirror comes from the running pipeline");
            assert_eq!(CURRENT_GENERATION.load(Ordering::SeqCst), generation,
                "attempt {attempt}: connecting must not restart the pipeline");
            assert_eq!(*shared.vdd_status.lock(), VddStatus::TaskFailed);
            eprintln!("USB_SECOND_SCREEN_MIRROR attempt={attempt} first_decoded_ms={}",
                decoded.duration_since(sent).as_millis());
        }

        // The display attached: the pipeline restarts onto it, and the USB
        // tunnel carries the new stream epoch without reconnecting.
        second_screen::note_attached(&shared, "virtual".into());
        let switched = Instant::now();
        let (second_epoch, decoded) = first_decoded_frame(
            &mut stream, &mut session, &mut msg_seq, Some(epoch), switched + Duration::from_secs(30)).await;
        assert_eq!(CURRENT_GENERATION.load(Ordering::SeqCst), generation + 1, "one restart onto it");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Active);
        eprintln!("USB_SECOND_SCREEN_SWITCH first_decoded_ms={}", decoded.duration_since(switched).as_millis());

        // Its capture failed before it showed an image (DuplicateOutput
        // returned an error): back to the mirror on the same tunnel.
        second_screen::start_proving(&shared, generation + 1, Instant::now());
        second_screen::note_capture_error(&shared, generation + 1);
        let failed = Instant::now();
        let (_, decoded) = first_decoded_frame(
            &mut stream, &mut session, &mut msg_seq, Some(second_epoch), failed + Duration::from_secs(30)).await;
        assert_eq!(CURRENT_GENERATION.load(Ordering::SeqCst), generation + 2, "one restart back");
        assert_eq!(*shared.vdd_status.lock(), VddStatus::Failed);
        eprintln!("USB_SECOND_SCREEN_FALLBACK first_decoded_ms={}", decoded.duration_since(failed).as_millis());
        *shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
        *shared.vdd_status.lock() = VddStatus::Inactive;
        drop(stream);
        let disconnected = Instant::now();
        while shared.client_connected() && disconnected.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!shared.client_connected(), "tunnel EOF must release the session");
        // The EOF ended it, not the 3 s liveness expiry within the backstop.
        assert_eq!(shared.session.lock().last_end(), Some((session, EndReason::LinkLost)));
        assert!(shared.running.load(Ordering::SeqCst));
    })
    }));
    shared.stop();
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("USB host shutdown");
    std::env::remove_var("ETERNAL_USB_DIRECT");
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// Reads the USB tunnel until a whole frame of the current session decodes,
/// sending receiver reports so the host keeps the session. Frames of
/// `skip_epoch` (the stream before a restart) are ignored. Returns the
/// decoded frame's stream epoch and when it decoded.
async fn first_decoded_frame(
    stream: &mut tokio::net::TcpStream,
    session: &mut u32,
    msg_seq: &mut u32,
    skip_epoch: Option<u32>,
    deadline: Instant,
) -> (u32, Instant) {
    use eternal_host::transport::link::{read_datagram, write_datagram};
    let mut reassembler = Reassembler::new();
    let origin = Instant::now();
    let mut decoder = H264TestDecoder::new();
    let mut last_report = Instant::now();
    let mut highest_seq = 0;
    let mut current_epoch = 0;
    loop {
        assert!(Instant::now() < deadline, "no decodable frame in time");
        if *session != 0 && last_report.elapsed() >= Duration::from_millis(300) {
            last_report = Instant::now();
            *msg_seq += 1;
            let report = ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: current_epoch,
                highest_seq,
                decode_fps_x10: 600,
                ..ReceiverReport::default()
            });
            write_datagram(stream, &encode_control(*session, *msg_seq, &report))
                .await
                .unwrap();
        }
        let bytes = tokio::time::timeout(Duration::from_secs(10), read_datagram(stream))
            .await
            .expect("the tunnel stays active")
            .expect("the tunnel stays open");
        if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&bytes) {
            assert_eq!(ack.status, HelloStatus::Ok);
            *session = ack.session_id;
            continue;
        }
        let Ok((header, payload)) = MediaHeader::decode(&bytes) else {
            continue;
        };
        if header.session_id != *session || Some(header.stream_epoch) == skip_epoch {
            continue;
        }
        current_epoch = header.stream_epoch;
        highest_seq = header.frame_seq;
        if let AddOutcome::Completed(frame) = reassembler.add_fragment(
            header.frame_seq,
            header.frag_index,
            header.frag_count,
            header.stream_epoch,
            payload,
            stream_time(origin, &header),
        ) {
            if !decoder.decode(&frame).is_empty() {
                return (header.stream_epoch, Instant::now());
            }
        }
    }
}

/// What the fake iPad saw on a throttled USB tunnel.
#[derive(Debug, Default)]
struct SlowUsbRun {
    decoded: usize,
    keyframes: usize,
    host_drops: u64,
    ipad_dropped: u64,
    ipad_frags_lost: u64,
    gap_requests: u32,
    longest_freeze_ms: u128,
    decoded_last_5s: usize,
    final_bitrate: u32,
    tunnel_open: bool,
}

/// Streams for `run_for` through a tunnel that drains `bytes_per_sec`, like
/// usbmuxd on a slow PC. The fake iPad reassembles as the app does over USB
/// (no repair), sends its receiver reports, and asks for a keyframe whenever
/// it drops a partial frame, at most once per 500 ms.
fn run_slow_usb(bytes_per_sec: f64, run_for: Duration) -> SlowUsbRun {
    use eternal_host::stats::PIPELINE_STATS;
    use eternal_host::transport::link::{read_datagram, write_datagram};

    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let reservation = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    std::env::set_var("ETERNAL_USB_DIRECT", address.to_string());
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    let drops_before = PIPELINE_STATS.lock().usb_frames_dropped;
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind(address).await.unwrap();
            let mut stream = accept_host_tunnel(&listener, Duration::from_secs(10)).await;
            stream.set_nodelay(true).unwrap();
            socket2::SockRef::from(&stream)
                .set_recv_buffer_size(32 * 1024)
                .unwrap();
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 1,
                listen_port: 0,
                decoder_caps: CAP_DECODE_H264,
                feature_caps: 0,
                screen_px_w: SYNTH_W as u16,
                screen_px_h: SYNTH_H as u16,
                screen_pt_w: SYNTH_W as u16,
                screen_pt_h: SYNTH_H as u16,
                refresh_hz: 60,
                device_name: "Slow USB iPad".into(),
                device_id: 78,
                preferred_fps: 60,
                auth_token: [0; 16],
                pairing_code: 0,
            });
            write_datagram(&mut stream, &encode_control(0, 1, &hello))
                .await
                .unwrap();
            let mut run = SlowUsbRun {
                tunnel_open: true,
                ..SlowUsbRun::default()
            };
            let mut session_id = 0;
            let mut msg_seq = 1;
            let mut reassembler = Reassembler::new();
            let mut decoder = H264TestDecoder::new();
            let mut decoded_at = Vec::new();
            let mut last_report = Instant::now();
            let mut last_request: Option<Instant> = None;
            let mut drain_at = Instant::now();
            let started = Instant::now();
            while started.elapsed() < run_for {
                let read =
                    tokio::time::timeout(Duration::from_secs(3), read_datagram(&mut stream)).await;
                let Ok(Ok(bytes)) = read else {
                    run.tunnel_open = false;
                    break;
                };
                // The tunnel drains at a fixed rate, with 20 ms of burst credit.
                drain_at = drain_at.max(Instant::now() - Duration::from_millis(20))
                    + Duration::from_secs_f64((bytes.len() + 2) as f64 / bytes_per_sec);
                if drain_at > Instant::now() {
                    tokio::time::sleep_until(drain_at.into()).await;
                }
                let now = Instant::now();
                match classify(&bytes) {
                    Classified::Control(_) => match parse_control(&bytes) {
                        Ok((_, ControlMessage::HelloAck(ack))) => session_id = ack.session_id,
                        Ok((_, ControlMessage::Heartbeat(heartbeat))) => {
                            run.final_bitrate = heartbeat.stream_config.bitrate_bps;
                        }
                        Ok((_, ControlMessage::StreamConfig(config))) => {
                            run.final_bitrate = config.bitrate_bps;
                        }
                        _ => {}
                    },
                    Classified::Media { .. } => {
                        let (header, payload) = MediaHeader::decode(&bytes).unwrap();
                        if let AddOutcome::Completed(frame) =
                            reassembler.add_media(header, payload, now)
                        {
                            if header.is_keyframe {
                                run.keyframes += 1;
                            }
                            let frames = decoder.decode(&frame).len();
                            decoded_at.extend(std::iter::repeat_n(started.elapsed(), frames));
                        }
                    }
                    _ => {}
                }
                reassembler.tick(now);
                if let Some((epoch, seq)) = reassembler.take_keyframe_request() {
                    if last_request.is_none_or(|at| now - at >= Duration::from_millis(500)) {
                        last_request = Some(now);
                        run.gap_requests += 1;
                        msg_seq += 1;
                        let request = ControlMessage::KeyframeRequest(KeyframeRequest {
                            stream_epoch: epoch,
                            last_complete_seq: seq,
                            reason: KeyframeReason::GapLoss,
                            max_media_dgram: 0,
                        });
                        write_datagram(&mut stream, &encode_control(session_id, msg_seq, &request))
                            .await
                            .unwrap();
                    }
                }
                if session_id != 0 && last_report.elapsed() >= Duration::from_millis(500) {
                    last_report = Instant::now();
                    let c = reassembler.counters();
                    msg_seq += 1;
                    let report = ControlMessage::ReceiverReport(ReceiverReport {
                        stream_epoch: c.stream_epoch,
                        highest_seq: c.highest_seq,
                        frames_complete: c.frames_complete as u32,
                        frames_dropped: c.frames_dropped as u32,
                        frags_received: c.frags_received as u32,
                        frags_lost: c.frags_lost as u32,
                        assembler_depth: c.assembler_depth,
                        jitter_us: c.jitter_us,
                        decode_fps_x10: 600,
                        ..ReceiverReport::default()
                    });
                    write_datagram(&mut stream, &encode_control(session_id, msg_seq, &report))
                        .await
                        .unwrap();
                }
            }
            let counters = reassembler.counters();
            run.ipad_dropped = counters.frames_dropped;
            run.ipad_frags_lost = counters.frags_lost;
            run.decoded = decoded_at.len();
            let end = started.elapsed();
            run.decoded_last_5s = decoded_at
                .iter()
                .filter(|at| end.saturating_sub(**at) <= Duration::from_secs(5))
                .count();
            // A freeze is the longest wait for a picture once the first one arrived.
            run.longest_freeze_ms = decoded_at
                .windows(2)
                .map(|pair| (pair[1] - pair[0]).as_millis())
                .chain(decoded_at.last().map(|last| (end - *last).as_millis()))
                .max()
                .unwrap_or(end.as_millis());
            run
        })
    }));
    shared.stop();
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("slow USB host shutdown");
    std::env::remove_var("ETERNAL_USB_DIRECT");
    let mut run = match outcome {
        Ok(run) => run,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    run.host_drops = PIPELINE_STATS.lock().usb_frames_dropped - drops_before;
    run
}

/// Measures the real pipeline through a throttled tunnel, as usbmuxd behaves
/// on a slow PC: `ETERNAL_TEST_USB_BYTES_PER_SEC` sets the rate. Timing on a
/// busy machine changes the numbers, so this only reports them; the
/// paused-clock simulation in `usb_link_sim.rs` holds the assertions.
#[test]
#[ignore = "measurement; run with --ignored --nocapture"]
fn slow_usb_link_measurement() {
    let _env = test_env();
    let rate = std::env::var("ETERNAL_TEST_USB_BYTES_PER_SEC")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1_000_000.0);
    let run = run_slow_usb(rate, Duration::from_secs(20));
    eprintln!("SLOW_USB rate={rate} {run:?}");
    assert!(run.tunnel_open, "the tunnel must stay open");
}

/// Measures recovery from lossy WiFi through the real encoder and transport:
/// how long the picture stands still and how many keyframes reach the fake
/// iPad whole. `ETERNAL_TEST_LOSS` (default 0.10) is the loss each way.
/// The host's fault injection drops first transmissions only, so this
/// receiver also loses that share of the repairs and of its own requests,
/// as WiFi does. `ETERNAL_TEST_ENCODER` picks the encoder (default libx264),
/// `ETERNAL_TEST_SECONDS` the length (default 30), `ETERNAL_TEST_FPS` the
/// capture rate (default 60; the encoder's own IDR comes every 30 frames, so
/// a slower desktop waits longer for it). `ETERNAL_TEST_BURST_MS`
/// adds a total outage each way of that length every
/// `ETERNAL_TEST_BURST_EVERY_MS` (default 4000), after a 2 s start.
///
/// It also reports each recovery: from the first sign of a broken picture
/// (a dropped frame, an undecodable one, or a burst's start) to the next
/// decodable frame, with the requests sent and the keyframes that began
/// meanwhile, and the size and send spread of keyframes and delta frames.
/// `ETERNAL_TEST_TRACE=1` prints each of those events with its time.
/// `ETERNAL_TEST_OLD_CLIENT=1` makes the receiver ask as iPads before 0.3.5
/// did, without the request for a new loss after a keyframe.
/// Timing on a busy machine changes the numbers, so this only reports them;
/// `wifi_repair_sim.rs` holds the assertions.
#[test]
#[ignore = "measurement; run with --ignored --nocapture"]
fn lossy_wifi_recovery_measurement() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let loss: f64 = env("ETERNAL_TEST_LOSS").map_or(0.10, |v| v.parse().unwrap());
    let seconds: u64 = env("ETERNAL_TEST_SECONDS").map_or(30, |v| v.parse().unwrap());
    let encoder = env("ETERNAL_TEST_ENCODER").unwrap_or_else(|| "libx264".into());
    let fps: u32 = env("ETERNAL_TEST_FPS").map_or(60, |v| v.parse().unwrap());
    let burst =
        Duration::from_millis(env("ETERNAL_TEST_BURST_MS").map_or(0, |v| v.parse().unwrap()));
    let burst_every = Duration::from_millis(
        env("ETERNAL_TEST_BURST_EVERY_MS").map_or(4000, |v| v.parse().unwrap()),
    );
    if env("ETERNAL_SYNTH_SIZE").is_none() {
        std::env::set_var("ETERNAL_SYNTH_SIZE", "1920x1080");
    }
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_DROP", loss.to_string());
    if env("ETERNAL_REORDER").is_none() {
        std::env::set_var("ETERNAL_REORDER", "0.02");
    }
    if env("ETERNAL_JITTER_MS").is_none() {
        std::env::set_var("ETERNAL_JITTER_MS", "4");
    }
    let (port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some(encoder.clone());
    shared
        .target_fps
        .store(fps, std::sync::atomic::Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    let pipeline_shared = shared.clone();
    let pipeline_tx = tx.clone();
    let gpu = if encoder == "libx264" {
        GpuInfo::software_fallback()
    } else {
        GpuInfo::detect()
    };
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(port, pipeline_shared, gpu, pipeline_tx, rx);
    });
    let mut receiver = FakeReceiver::connect_full(
        port,
        CAP_DECODE_H264,
        eternal_wire::v2::control::FEATURE_SUPPORTS_NACK,
    );
    receiver
        .socket
        .set_read_timeout(Some(Duration::from_millis(1)))
        .unwrap();
    let mut assembler = Reassembler::new();
    assembler.configure_repair(true, Duration::from_secs(1) / fps, Duration::from_millis(5));
    // The iPad's clock, as in `lossy_stream_recovers_and_adapts`: a pass
    // counts at most MAX_PASS, so a descheduled test thread expires nothing.
    const MAX_PASS: Duration = Duration::from_millis(20);
    let mut ipad_now = Instant::now();
    let mut pass_started = ipad_now;
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut lost = move || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        ((rng >> 11) as f64 / (1u64 << 53) as f64) < loss
    };
    // The app's requests: the assembler asks when it drops a frame, then
    // the decoder when a frame cannot be decoded, and again while it waits
    // for a keyframe, at most every 600 ms (`VideoDecoder`); only the
    // assembler's name the last frame. The control channel sends one
    // request per 500 ms and drops the others, but to a host with
    // `HOSTCAP_KEYFRAME_PER_LOSS` the first GapLoss after a keyframe goes at
    // once without moving that spacing (`ControlChannel.sendKeyframeRequest`).
    let old_client = env("ETERNAL_TEST_OLD_CLIENT").is_some();
    let mut last_request: Option<Instant> = None;
    let mut keyframe_since_request = false;
    let mut early_requests = 0u64;
    let mut decoder_waiting: Option<Instant> = None;
    let mut decoder_asked: Option<Instant> = None;
    let mut requests_dropped = 0u64;
    let mut keyframes_seen = std::collections::HashSet::new();
    let mut keyframes_complete = 0u64;
    let mut previous: Option<(u32, u32, bool)> = None;
    let mut last_decodable: Option<Instant> = None;
    let mut freezes = Vec::new();
    let mut decodable = 0u64;
    let mut delivered = 0u64;
    let mut requests = 0u64;
    let mut bitrate = 0;
    let mut bytes = [0; 2048];
    // A broken picture until the next decodable frame.
    #[derive(Debug)]
    struct Episode {
        since: Instant,
        requests: u32,
        delivered_requests: u32,
        /// Requests sent while a newer keyframe was already arriving.
        behind_keyframe: u32,
        keyframes_begun: u32,
    }
    let begin = |since| Episode {
        since,
        requests: 0,
        delivered_requests: 0,
        behind_keyframe: 0,
        keyframes_begun: 0,
    };
    let mut episode: Option<Episode> = None;
    let mut episodes: Vec<(Duration, Episode)> = Vec::new();
    // The newest keyframe whose fragments began to arrive, until it is delivered.
    let mut arriving_keyframe: Option<(u32, u32)> = None;
    // First and last first-transmission arrival per frame, and keyframe flag.
    let mut spread: HashMap<(u32, u32), (Instant, Instant, bool)> = HashMap::new();
    let mut keyframe_bytes = Vec::new();
    let mut delta_bytes = Vec::new();
    let mut was_in_burst = false;
    // From a delivered request to the first fragment of the next keyframe.
    let mut asked_at: Option<Instant> = None;
    let mut answer_us = Vec::new();
    let started = Instant::now();
    let tracing = env("ETERNAL_TEST_TRACE").is_some();
    let trace = |what: std::fmt::Arguments| {
        if tracing {
            eprintln!("LOSSY_TRACE {:>6} {what}", started.elapsed().as_millis());
        }
    };
    while started.elapsed() < Duration::from_secs(seconds) {
        let woke = Instant::now();
        ipad_now += (woke - pass_started).min(MAX_PASS);
        pass_started = woke;
        let in_burst = !burst.is_zero()
            && started.elapsed() >= Duration::from_secs(2)
            && ((started.elapsed() - Duration::from_secs(2)).as_millis() % burst_every.as_millis())
                < burst.as_millis();
        if in_burst && !was_in_burst && episode.is_none() {
            trace(format_args!("begin burst"));
            episode = Some(begin(ipad_now));
        }
        was_in_burst = in_burst;
        if let Ok((len, _)) = receiver.socket.recv_from(&mut bytes) {
            if in_burst {
                // Everything is lost each way during a burst.
            } else if let Ok((header, payload)) = MediaHeader::decode(&bytes[..len]) {
                if header.session_id == receiver.session_id && !(header.is_retransmit && lost()) {
                    let id = (header.stream_epoch, header.frame_seq);
                    if header.is_keyframe && keyframes_seen.insert(id) {
                        if let Some(episode) = episode.as_mut() {
                            episode.keyframes_begun += 1;
                        }
                        trace(format_args!("keyframe {id:?} first fragment"));
                        arriving_keyframe = Some(id);
                        if let Some(at) = asked_at.take() {
                            answer_us.push((woke - at).as_micros());
                        }
                    }
                    if !header.is_retransmit {
                        let entry = spread.entry(id).or_insert((woke, woke, header.is_keyframe));
                        entry.1 = woke;
                    }
                    assembler.add_media(header, payload, ipad_now);
                }
            } else if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(&bytes[..len]) {
                bitrate = hb.stream_config.bitrate_bps;
            }
        }
        assembler.tick(ipad_now);
        for nack in assembler.take_nacks() {
            if !lost() && !in_burst {
                receiver.send(&ControlMessage::Nack(nack));
            }
        }
        let mut asks = Vec::new();
        if assembler.take_keyframe_request().is_some() {
            asks.push(KeyframeReason::GapLoss);
            if episode.is_none() {
                trace(format_args!("begin dropped frame"));
            }
            episode.get_or_insert(begin(ipad_now));
        }
        for frame in assembler.take_ready() {
            delivered += 1;
            keyframes_complete += u64::from(frame.is_keyframe);
            let epoch = assembler.counters().stream_epoch;
            if frame.is_keyframe {
                keyframe_since_request = true;
                keyframe_bytes.push(frame.payload.len());
                if arriving_keyframe.is_some_and(|(e, seq)| e == epoch && seq <= frame.seq) {
                    arriving_keyframe = None;
                }
            } else {
                delta_bytes.push(frame.payload.len());
            }
            // The host numbers sent frames contiguously per epoch, so a
            // delta decodes only right after the frame before it decoded.
            let decodes = frame.is_keyframe
                || previous.is_some_and(|(e, seq, ok)| ok && e == epoch && seq + 1 == frame.seq);
            previous = Some((epoch, frame.seq, decodes));
            if episode.is_some() || frame.is_keyframe {
                trace(format_args!(
                    "deliver {} key={} decodes={decodes}",
                    frame.seq, frame.is_keyframe
                ));
            }
            if decodes {
                decoder_waiting = None;
                decodable += 1;
                if let Some(at) = last_decodable {
                    freezes.push(ipad_now - at);
                }
                last_decodable = Some(ipad_now);
                if let Some(episode) = episode.take() {
                    trace(format_args!("end {:?}", ipad_now - episode.since));
                    episodes.push((ipad_now - episode.since, episode));
                }
            } else if last_decodable.is_some() {
                if episode.is_none() {
                    trace(format_args!("begin undecodable frame"));
                }
                episode.get_or_insert(begin(ipad_now));
                if decoder_waiting.is_none() {
                    decoder_waiting = Some(ipad_now);
                }
            }
        }
        if let Some(since) = decoder_waiting {
            if decoder_asked.is_none_or(|at| ipad_now - at >= Duration::from_millis(600)) {
                decoder_asked = Some(ipad_now);
                asks.push(if ipad_now - since >= Duration::from_secs(2) {
                    KeyframeReason::Resume
                } else {
                    KeyframeReason::DecodeError
                });
            }
        }
        for reason in asks {
            let spaced = last_request.is_none_or(|at| ipad_now - at >= Duration::from_millis(500));
            let new_loss = !old_client
                && receiver.host_caps & HOSTCAP_KEYFRAME_PER_LOSS != 0
                && reason == KeyframeReason::GapLoss
                && keyframe_since_request;
            if !spaced && !new_loss {
                requests_dropped += 1;
            } else {
                trace(format_args!("request {reason:?} early={}", !spaced));
                if spaced {
                    last_request = Some(ipad_now);
                }
                keyframe_since_request = false;
                early_requests += u64::from(!spaced);
                requests += 1;
                let c = assembler.counters();
                let delivered_request = !lost() && !in_burst;
                if let Some(episode) = episode.as_mut() {
                    episode.requests += 1;
                    episode.delivered_requests += u32::from(delivered_request);
                    episode.behind_keyframe += u32::from(arriving_keyframe.is_some());
                }
                if delivered_request {
                    asked_at.get_or_insert(woke);
                    let gap = reason == KeyframeReason::GapLoss;
                    receiver.send(&ControlMessage::KeyframeRequest(KeyframeRequest {
                        stream_epoch: if gap { c.stream_epoch } else { 0 },
                        last_complete_seq: if gap {
                            assembler.latest_completed_seq()
                        } else {
                            0
                        },
                        reason,
                        max_media_dgram: 0,
                    }));
                }
            }
        }
        if in_burst {
            continue;
        }
        if receiver.last_report.elapsed() >= Duration::from_millis(500) {
            receiver.last_report = Instant::now();
            let c = assembler.counters();
            receiver.send(&ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: c.stream_epoch,
                highest_seq: c.highest_seq,
                frames_complete: c.frames_complete as u32,
                frames_dropped: c.frames_dropped as u32,
                frags_received: c.frags_received as u32,
                frags_lost: c.frags_lost as u32,
                frags_repaired: c.frags_repaired as u32,
                nacks_sent: c.nacks_sent as u32,
                assembler_depth: c.assembler_depth,
                jitter_us: c.jitter_us,
                ..Default::default()
            }));
        }
    }
    let (sent, retransmits) = {
        let stats = eternal_host::stats::PIPELINE_STATS.lock();
        (stats.transport_packets_sent, stats.transport_retransmits)
    };
    shared.stop();
    tx.send(SupervisorCommand::Shutdown).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    let _ = done_rx.recv_timeout(Duration::from_secs(5));
    freezes.sort();
    let over = |ms: u64| {
        freezes
            .iter()
            .filter(|f| **f > Duration::from_millis(ms))
            .count()
    };
    let longest = freezes.last().copied().unwrap_or_default();
    let percentile = |values: &mut Vec<u128>, p: usize| {
        values.sort_unstable();
        values
            .get((values.len() * p / 100).min(values.len().saturating_sub(1)))
            .copied()
            .unwrap_or(0)
    };
    let mut recovery_ms: Vec<u128> = episodes.iter().map(|(d, _)| d.as_millis()).collect();
    let storms = episodes
        .iter()
        .filter(|(_, e)| e.delivered_requests > 1)
        .count();
    let extra_keyframes: u32 = episodes
        .iter()
        .map(|(_, e)| e.keyframes_begun.saturating_sub(1))
        .sum();
    let behind_keyframe: u32 = episodes.iter().map(|(_, e)| e.behind_keyframe).sum();
    let episode_requests: u32 = episodes.iter().map(|(_, e)| e.delivered_requests).sum();
    let mut key_sizes: Vec<u128> = keyframe_bytes.iter().map(|b| *b as u128).collect();
    let mut delta_sizes: Vec<u128> = delta_bytes.iter().map(|b| *b as u128).collect();
    let key_p50 = percentile(&mut key_sizes, 50);
    let delta_p50 = percentile(&mut delta_sizes, 50);
    let mut key_spread_us: Vec<u128> = spread
        .values()
        .filter(|(_, _, key)| *key)
        .map(|(first, last, _)| (*last - *first).as_micros())
        .collect();
    let mut delta_spread_us: Vec<u128> = spread
        .values()
        .filter(|(_, _, key)| !*key)
        .map(|(first, last, _)| (*last - *first).as_micros())
        .collect();
    eprintln!(
        "LOSSY_E2E encoder={encoder} fps={fps} loss={loss} burst_ms={} seconds={seconds} keyframes={keyframes_complete}/{} \
         decodable={decodable}/{delivered} sent={sent} retransmits={retransmits} requests={requests} \
         requests_dropped={requests_dropped} early_requests={early_requests} old_client={old_client} \
         longest_freeze_ms={} freezes_over_250ms={} freezes_over_1s={} end_bitrate={bitrate} \
         episodes={} recovery_p50_ms={} recovery_p90_ms={} recovery_max_ms={} \
         episode_requests={episode_requests} storm_episodes={storms} requests_behind_keyframe={behind_keyframe} \
         extra_keyframes={extra_keyframes} keyframe_p50_bytes={key_p50} keyframe_max_bytes={} \
         delta_p50_bytes={delta_p50} keyframe_spread_p50_us={} keyframe_spread_max_us={} \
         delta_spread_p50_us={} answers={} answer_p50_us={} answer_p90_us={} answer_max_us={} counters={:?}",
        burst.as_millis(),
        keyframes_seen.len(),
        longest.as_millis(),
        over(250),
        over(1000),
        episodes.len(),
        percentile(&mut recovery_ms, 50),
        percentile(&mut recovery_ms, 90),
        recovery_ms.last().copied().unwrap_or(0),
        key_sizes.last().copied().unwrap_or(0),
        percentile(&mut key_spread_us, 50),
        key_spread_us.last().copied().unwrap_or(0),
        percentile(&mut delta_spread_us, 50),
        answer_us.len(),
        percentile(&mut answer_us, 50),
        percentile(&mut answer_us, 90),
        answer_us.last().copied().unwrap_or(0),
        assembler.counters()
    );
    assert!(delivered > 0, "the stream must deliver frames");
}

/// Accepts the host's USB tunnel on `listener` within `within`, past its
/// EMLINK preamble, as `read_preamble` reads it. Other programs dial a
/// test's loopback listener too: a development tool that probes each new
/// listening port with an HTTP GET and a TLS hello did, on a shared machine.
/// Those are logged with their peer and first bytes, and dropped. Any other
/// connection fails the test, so a bad first try of the host's own is not
/// hidden by a good retry.
async fn accept_host_tunnel(
    listener: &tokio::net::TcpListener,
    within: Duration,
) -> tokio::net::TcpStream {
    use eternal_host::transport::link::PREAMBLE;
    use tokio::io::AsyncReadExt;
    let deadline = tokio::time::Instant::now() + within;
    loop {
        let (mut stream, peer) = tokio::time::timeout_at(deadline, listener.accept())
            .await
            .expect("the host dials the tunnel")
            .unwrap();
        let mut first = Vec::with_capacity(PREAMBLE.len());
        let read = tokio::time::timeout(Duration::from_secs(2), async {
            let mut chunk = [0u8; 8];
            while first.len() < PREAMBLE.len() {
                let n = stream
                    .read(&mut chunk[..PREAMBLE.len() - first.len()])
                    .await?;
                if n == 0 {
                    break;
                }
                first.extend_from_slice(&chunk[..n]);
            }
            std::io::Result::Ok(())
        })
        .await;
        match classify_dial(&first) {
            Dial::Host => return stream,
            Dial::Probe => {
                eprintln!("FOREIGN_USB_DIAL peer={peer} first_bytes={first:02x?} read={read:?}")
            }
            Dial::Unknown => panic!(
                "a tunnel connection from {peer} began {first:02x?}, not the EMLINK preamble \
                 or a known probe (read {read:?})"
            ),
        }
    }
}

/// Who dialed a test's tunnel listener, by the first bytes it sent.
#[derive(Debug, PartialEq)]
enum Dial {
    /// The host, with its EMLINK preamble.
    Host,
    /// The port probe: an HTTP GET, or a TLS record (a client hello).
    Probe,
    /// Anything else, such as a short or wrong preamble from the host.
    Unknown,
}

fn classify_dial(first: &[u8]) -> Dial {
    use eternal_host::transport::link::PREAMBLE;
    if first == PREAMBLE {
        Dial::Host
    } else if first.starts_with(b"GET ") || first.starts_with(&[0x16, 0x03]) {
        Dial::Probe
    } else {
        Dial::Unknown
    }
}

#[test]
fn only_the_preamble_and_known_probes_are_told_apart() {
    assert_eq!(classify_dial(b"EMLINK\x01\x00"), Dial::Host);
    assert_eq!(classify_dial(b"GET / HT"), Dial::Probe);
    assert_eq!(
        classify_dial(&[0x16, 0x03, 0x01, 0x02, 0x00, 0x01, 0x00, 0x01]),
        Dial::Probe
    );
    assert_eq!(classify_dial(b"EMLINK\x02\x00"), Dial::Unknown);
    assert_eq!(classify_dial(b"EMLI"), Dial::Unknown);
    assert_eq!(classify_dial(b""), Dial::Unknown);
    assert_eq!(classify_dial(&[0xde, 0xad, 0xbe, 0xef]), Dial::Unknown);
}

struct H264TestDecoder {
    decoder: ffmpeg_next::codec::decoder::Video,
    frame: ffmpeg_next::frame::Video,
    /// Width and height of the last picture that came out.
    size: (u32, u32),
}

impl H264TestDecoder {
    fn new() -> Self {
        Self::with_codec(ffmpeg_next::codec::Id::H264)
    }

    fn with_codec(id: ffmpeg_next::codec::Id) -> Self {
        let codec = ffmpeg_next::decoder::find(id).expect("test decoder");
        let context = ffmpeg_next::codec::Context::new_with_codec(codec);
        let decoder = context.decoder().video().expect("open test decoder");
        Self {
            decoder,
            frame: ffmpeg_next::frame::Video::empty(),
            size: (0, 0),
        }
    }

    /// Feed one Annex B access unit; returns the counter values of any frames
    /// that came out.
    fn decode(&mut self, annex_b: &[u8]) -> Vec<u64> {
        let packet = ffmpeg_next::Packet::copy(annex_b);
        if self.decoder.send_packet(&packet).is_err() {
            return Vec::new();
        }
        let mut counters = Vec::new();
        while self.decoder.receive_frame(&mut self.frame).is_ok() {
            self.size = (self.frame.width(), self.frame.height());
            let stride = self.frame.stride(0);
            let luma = self.frame.data(0);
            counters.push(decode_frame_counter_from_luma(luma, stride, SYNTH_W));
        }
        counters
    }
}

/// The reassembler's 100 ms expiry on the stream's own clock, the time the
/// host captured each frame: a frame expires only once frames captured
/// 100 ms after it arrive, never because the test thread was descheduled
/// between two of its fragments.
fn stream_time(origin: Instant, header: &MediaHeader) -> Instant {
    origin + Duration::from_micros(header.capture_ts_us)
}

/// Whether a stream's decoded frame counters rise within each stream epoch.
/// A pipeline restart (the host's own watchdog, on a starved machine) starts
/// a new epoch, which numbers its frames from 1 again.
fn rising_within_epochs(frames: &[(u32, u64)]) -> bool {
    frames
        .windows(2)
        .all(|pair| pair[0].0 != pair[1].0 || pair[1].1 > pair[0].1)
}

/// Adds one silence of a starved host to what each frame waiting through it
/// has waited in such silences, forgetting frames no longer waiting. True
/// when that takes a frame past the iPad's stall allowance, after which its
/// repair deadline runs out.
fn credit_starved_silence(
    waited: &mut HashMap<u32, Duration>,
    waiting: &[u32],
    gap: Duration,
) -> bool {
    waited.retain(|seq, _| waiting.contains(seq));
    let mut past = false;
    for &seq in waiting {
        let wait = waited.entry(seq).or_default();
        past |= *wait <= MAX_STALL_ALLOWANCE && *wait + gap > MAX_STALL_ALLOWANCE;
        *wait += gap;
    }
    past
}

/// The sequence numbers in host stats ranges written like `3-5,9`.
fn seq_ranges(ranges: &str) -> Vec<u32> {
    ranges
        .split(',')
        .filter_map(|range| {
            let mut ends = range.splitn(2, '-').map(|end| end.parse::<u32>());
            match (ends.next(), ends.next()) {
                (Some(Ok(start)), None) => Some(start..=start),
                (Some(Ok(start)), Some(Ok(end))) => Some(start..=end),
                _ => None,
            }
        })
        .flatten()
        .collect()
}

/// The fake iPad: one socket, HELLO2 handshake, media reassembly, reports.
struct FakeReceiver {
    socket: UdpSocket,
    host: String,
    session_id: u32,
    msg_seq: u32,
    last_report: Instant,
    host_caps: u16,
    hello_ack: HelloAck,
}

impl FakeReceiver {
    fn connect(host_port: u16) -> Self {
        Self::connect_full(host_port, CAP_DECODE_H264, 0)
    }

    #[cfg(not(windows))]
    fn connect_with_caps(host_port: u16, feature_caps: u16) -> Self {
        Self::connect_full(host_port, CAP_DECODE_H264, feature_caps)
    }

    fn connect_full(host_port: u16, decoder_caps: u16, feature_caps: u16) -> Self {
        Self::connect_preferred(host_port, decoder_caps, feature_caps, 0)
    }

    fn connect_preferred(
        host_port: u16,
        decoder_caps: u16,
        feature_caps: u16,
        preferred_fps: u8,
    ) -> Self {
        Self::connect_as(
            host_port,
            decoder_caps,
            feature_caps,
            preferred_fps,
            0xE2E0_0001,
        )
    }

    /// The handshake, then a ping, as every iPad since 0.3.0 sends the
    /// moment its HELLO_ACK lands.
    fn connect_as(
        host_port: u16,
        decoder_caps: u16,
        feature_caps: u16,
        preferred_fps: u8,
        client_nonce: u32,
    ) -> Self {
        let mut receiver = Self::handshake(
            host_port,
            decoder_caps,
            feature_caps,
            preferred_fps,
            client_nonce,
            0,
        );
        receiver.send(&ControlMessage::Ping(Ping { t1_us: 1 }));
        receiver
    }

    /// The handshake alone: the first report, 400 ms later, is the first
    /// thing the PC hears from this receiver.
    fn handshake(
        host_port: u16,
        decoder_caps: u16,
        feature_caps: u16,
        preferred_fps: u8,
        client_nonce: u32,
        device_id: u64,
    ) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").expect("receiver socket");
        socket
            .set_read_timeout(Some(Duration::from_millis(150)))
            .expect("read timeout");
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(4 * 1024 * 1024);
        let listen_port = socket.local_addr().unwrap().port();
        let host = format!("127.0.0.1:{host_port}");

        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce,
            listen_port,
            decoder_caps,
            feature_caps,
            screen_px_w: 2420,
            screen_px_h: 1668,
            screen_pt_w: 1210,
            screen_pt_h: 834,
            refresh_hz: 120,
            device_name: "E2E fake iPad".to_string(),
            device_id,
            preferred_fps,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let hello_bytes = encode_control(0, 1, &hello);

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut buf = [0u8; 2048];
        let mut last_hello = Instant::now() - Duration::from_secs(1);
        let mut datagrams_seen = 0u32;
        let mut media_seen = 0u32;
        let ack: HelloAck = loop {
            assert!(
                Instant::now() < deadline,
                "no HELLO_ACK within 20s (saw {datagrams_seen} datagrams, {media_seen} media)"
            );
            if last_hello.elapsed() >= Duration::from_millis(250) {
                socket.send_to(&hello_bytes, &host).expect("send hello2");
                last_hello = Instant::now();
            }
            let Ok((len, _)) = socket.recv_from(&mut buf) else {
                continue;
            };
            datagrams_seen += 1;
            match classify(&buf[..len]) {
                Classified::Control(_) => {
                    if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&buf[..len]) {
                        break ack;
                    }
                }
                Classified::Media { .. } => media_seen += 1,
                _ => {}
            }
        };

        assert_eq!(ack.status, HelloStatus::Ok);
        assert_ne!(ack.session_id, 0, "an OK ack must carry a session id");
        assert_eq!(ack.accepted_version, 2);
        assert_eq!(ack.liveness_timeout_ms, 3000);
        assert!(!ack.host_name.is_empty());

        Self {
            socket,
            host,
            session_id: ack.session_id,
            msg_seq: 1,
            last_report: Instant::now(),
            host_caps: ack.host_caps,
            hello_ack: ack,
        }
    }

    fn send(&mut self, message: &ControlMessage) {
        self.msg_seq += 1;
        let bytes = encode_control(self.session_id, self.msg_seq, message);
        self.socket
            .send_to(&bytes, &self.host)
            .expect("send control");
    }

    /// Keep the host's liveness window open (reports double as keepalive).
    fn maybe_report(&mut self, highest_seq: u32, frames_complete: u32) {
        if self.last_report.elapsed() >= Duration::from_millis(400) {
            self.last_report = Instant::now();
            self.send(&ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: 0,
                highest_seq,
                frames_complete,
                ..Default::default()
            }));
        }
    }
}

#[test]
fn audio_stream_end_to_end() {
    use eternal_wire::v2::audio::AudioHeader;
    use eternal_wire::v2::control::{FEATURE_WANTS_AUDIO, HOSTCAP_AUDIO};
    use std::sync::atomic::Ordering;
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_AUDIO", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    shared.max_dgram.store(576, Ordering::SeqCst);
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut buffer = [0; 2048];
        // No audio for `duration` of a stream that visibly runs, and until
        // `done`. A loaded machine can take longer than `duration` to send
        // 30 video packets, so the window lasts until it has.
        let assert_video_without_audio =
            |receiver: &mut FakeReceiver, duration: Duration, done: &dyn Fn() -> bool| {
                let started = Instant::now();
                let mut buffer = [0; 2048];
                let mut video = 0;
                while started.elapsed() < duration || video < 30 || !done() {
                    // Only a backstop for a stalled host.
                    assert!(
                        started.elapsed() < Duration::from_secs(60),
                        "video stopped while audio was off: {video} packets, done={}",
                        done()
                    );
                    receiver.maybe_report(0, 0);
                    if let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) {
                        match classify(&buffer[..len]) {
                            Classified::Audio { .. } => {
                                panic!("audio was sent without both peers opting in")
                            }
                            Classified::Media { .. } => video += 1,
                            _ => {}
                        }
                    }
                }
            };
        let always = || true;

        let mut legacy = FakeReceiver::connect(listen_port);
        assert_ne!(legacy.host_caps & HOSTCAP_AUDIO, 0);
        assert_video_without_audio(&mut legacy, Duration::from_millis(600), &always);
        legacy.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
        drop(legacy);
        std::thread::sleep(Duration::from_millis(100));

        shared.audio_enabled.store(false, Ordering::SeqCst);
        let mut receiver =
            FakeReceiver::connect_full(listen_port, CAP_DECODE_H264, FEATURE_WANTS_AUDIO);
        assert_video_without_audio(&mut receiver, Duration::from_millis(600), &always);
        shared.audio_enabled.store(true, Ordering::SeqCst);
        let codec = ffmpeg_next::decoder::find_by_name("opus").unwrap();
        let mut context = ffmpeg_next::codec::Context::new_with_codec(codec);
        unsafe {
            ffmpeg_next::ffi::av_channel_layout_default(&mut (*context.as_mut_ptr()).ch_layout, 2);
            (*context.as_mut_ptr()).sample_rate = 48_000;
        }
        let mut decoder = context.decoder().audio().unwrap();
        let mut previous: Option<AudioHeader> = None;
        let mut audio_packets = 0;
        let mut quiet_packets = 0;
        let mut missing = 0;
        // Every sequence number the host recorded dropping.
        let mut recorded = std::collections::HashSet::new();
        let mut pcm = Vec::new();
        // A backstop for a stalled host. 130 packets take 2.6 s, and hold
        // one 100 ms silence; when the host dropped some of it, the next
        // comes two seconds later.
        let deadline = Instant::now() + Duration::from_secs(60);
        while audio_packets < 130 || quiet_packets < 5 {
            assert!(
                Instant::now() < deadline,
                "only {audio_packets} audio packets arrived, {quiet_packets} of them quiet"
            );
            receiver.maybe_report(0, 0);
            let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
                continue;
            };
            if !matches!(classify(&buffer[..len]), Classified::Audio { .. }) {
                continue;
            }
            assert!(len <= 576);
            let (header, payload) = AudioHeader::decode(&buffer[..len]).unwrap();
            assert_eq!(header.session_id, receiver.session_id);
            // The host records each drop by number before a later packet
            // goes out. Its lists hold 32 ranges, which a loaded run fills,
            // so empty them into `recorded` at every packet.
            {
                let mut stats = eternal_host::stats::PIPELINE_STATS.lock();
                let audio = &mut stats.audio;
                for list in [&mut audio.late_seqs, &mut audio.failed_seqs] {
                    let taken = std::mem::take(list).to_string();
                    assert!(
                        !taken.ends_with('+'),
                        "the host's list of dropped audio filled between two packets: {taken}"
                    );
                    recorded.extend(seq_ranges(&taken));
                }
            }
            if let Some(previous) = previous {
                // A loaded host drops packets that miss their send deadline
                // or find the queue full. It records each drop, and marks the
                // next packet it sends as a discontinuity. Any other missing
                // packet is lost numbering.
                let skipped = header
                    .audio_seq
                    .wrapping_sub(previous.audio_seq)
                    .wrapping_sub(1);
                if skipped > 0 {
                    missing += u64::from(skipped);
                    for seq in (1..=skipped).map(|n| previous.audio_seq.wrapping_add(n)) {
                        assert!(
                            recorded.contains(&seq),
                            "audio {seq} is missing but the host did not record dropping it"
                        );
                    }
                    assert!(
                        header.discontinuity,
                        "audio skipped to {} after {} without a DISCONTINUITY",
                        header.audio_seq, previous.audio_seq
                    );
                }
                assert!(header.capture_ts_us > previous.capture_ts_us);
                assert_eq!(header.stream_epoch, previous.stream_epoch);
            } else {
                assert!(
                    header.discontinuity,
                    "first audio packet lacks DISCONTINUITY"
                );
            }
            if header.discontinuity {
                decoder.flush();
            }
            decoder
                .send_packet(&ffmpeg_next::Packet::copy(payload))
                .unwrap();
            let mut frame = ffmpeg_next::frame::Audio::empty();
            decoder.receive_frame(&mut frame).unwrap();
            assert_eq!(frame.samples(), 960);
            pcm.extend_from_slice(frame.plane::<f32>(0));
            previous = Some(header);
            audio_packets += 1;
            quiet_packets += usize::from(payload.len() < 10);
        }
        let window = &pcm[4800..9600];
        let mut re = 0.0;
        let mut im = 0.0;
        for (i, &value) in window.iter().enumerate() {
            let phase = std::f64::consts::TAU * 1000.0 * i as f64 / 48000.0;
            re += f64::from(value) * phase.cos();
            im += f64::from(value) * phase.sin();
        }
        let tone_db = 20.0 * (2.0 * re.hypot(im) / window.len() as f64).log10();
        assert!(tone_db > -20.0, "1 kHz tone too quiet: {tone_db} dBFS");
        assert!(
            quiet_packets >= 5,
            "100 ms silence did not produce small Opus packets"
        );
        // Dropping is how a loaded host keeps audio current, but not most of
        // it. On devbox1 it dropped up to 6 per 190 sent at load ~350, and
        // up to 76 per 130 at load ~860 with 750 busy loops beside it.
        assert!(
            missing <= audio_packets,
            "the host dropped {missing} audio packets and sent {audio_packets}"
        );
        eprintln!(
            "Audio E2E decoded={audio_packets}, tone={tone_db:.2} dBFS, quiet={quiet_packets}, missing={missing}"
        );

        shared.audio_enabled.store(false, Ordering::SeqCst);
        // Audio the host sent before it saw the switch may still be queued
        // here. The host checks the switch as it sends, from the loop that
        // also sends video, so everything after a frame captured since then
        // was sent with audio off. A fixed drain time was not enough on a
        // loaded machine.
        let off_us = eternal_host::clock::host_now_us();
        let drain_deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(
                Instant::now() < drain_deadline,
                "no video captured after audio was turned off"
            );
            receiver.maybe_report(0, 0);
            let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
                continue;
            };
            if !matches!(classify(&buffer[..len]), Classified::Media { .. }) {
                continue;
            }
            let (header, _) = MediaHeader::decode(&buffer[..len]).unwrap();
            if header.capture_ts_us > off_us {
                break;
            }
        }
        assert_video_without_audio(&mut receiver, Duration::from_millis(600), &always);

        // Force an actual source-open error. It must disable audio for this
        // session, without opening a Windows endpoint or restarting video.
        let generation = eternal_host::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst);
        std::env::set_var("ETERNAL_AUDIO", "invalid-test-source");
        shared.audio_enabled.store(true, Ordering::SeqCst);
        // Until the audio stage has tried the source, however long a loaded
        // machine takes to get there.
        let failed = || {
            eternal_host::stats::PIPELINE_STATS
                .lock()
                .audio
                .error
                .is_some()
        };
        assert_video_without_audio(&mut receiver, Duration::from_millis(600), &failed);
        assert_eq!(
            eternal_host::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst),
            generation
        );
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    }));
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    supervisor.join().unwrap();
    std::env::remove_var("ETERNAL_AUDIO");
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// What one fake iPad saw for `window`: the largest media datagram, whether
/// a keyframe came, and the latest heartbeat frame count.
fn media_seen(receiver: &mut FakeReceiver, window: Duration) -> (usize, bool, Option<u32>) {
    let started = Instant::now();
    let mut buffer = [0; 2048];
    let (mut largest, mut keyframe, mut frames_sent) = (0, false, None);
    while started.elapsed() < window {
        receiver.maybe_report(0, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
            continue;
        };
        match classify(&buffer[..len]) {
            Classified::Media { flags } => {
                largest = largest.max(len);
                keyframe |= flags & 1 != 0;
            }
            Classified::Control(_) => {
                if let Ok((_, ControlMessage::Heartbeat(heartbeat))) = parse_control(&buffer[..len])
                {
                    frames_sent = heartbeat.frames_sent;
                }
            }
            _ => {}
        }
    }
    (largest, keyframe, frames_sent)
}

/// An iPad that said it may ask for smaller media datagrams gets them for
/// the rest of its session, starting with a keyframe, and heartbeats that
/// count the frames sent. An iPad that didn't say so gets neither, and its
/// request is the keyframe request it always was.
#[test]
fn an_ipad_gets_the_smaller_media_datagrams_it_asks_for() {
    use eternal_wire::v2::control::{FEATURE_MEDIA_SIZE, HOSTCAP_MEDIA_SIZE};
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let sized = |max_media_dgram| {
            ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: 0,
                last_complete_seq: 0,
                reason: KeyframeReason::Startup,
                max_media_dgram,
            })
        };
        for offered in [true, false] {
            let features = if offered { FEATURE_MEDIA_SIZE } else { 0 };
            let mut receiver = FakeReceiver::connect_full(listen_port, CAP_DECODE_H264, features);
            assert_eq!(receiver.host_caps & HOSTCAP_MEDIA_SIZE != 0, offered);
            let (largest, _, frames_sent) = media_seen(&mut receiver, Duration::from_secs(2));
            assert!(
                largest > 1000,
                "{offered}: the keyframe goes in full-size datagrams ({largest})"
            );
            assert_eq!(
                frames_sent.is_some_and(|frames| frames > 0),
                offered,
                "{frames_sent:?}"
            );
            if !offered {
                assert_eq!(frames_sent, None);
            }

            receiver.send(&sized(576));
            // Frames already queued may still be large; what follows isn't.
            let (_, queued_keyframe, _) = media_seen(&mut receiver, Duration::from_millis(500));
            let (largest, keyframe, _) = media_seen(&mut receiver, Duration::from_secs(2));
            if offered {
                assert!(
                    queued_keyframe || keyframe,
                    "the smaller size starts with a keyframe"
                );
                assert!(largest > 0 && largest <= 576, "{largest}");
            } else {
                assert!(largest > 576, "{largest}");
            }
            receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
            std::thread::sleep(Duration::from_millis(200));
        }
        // The size was this session's: the next one starts at the PC's.
        let mut receiver =
            FakeReceiver::connect_full(listen_port, CAP_DECODE_H264, FEATURE_MEDIA_SIZE);
        let (largest, _, _) = media_seen(&mut receiver, Duration::from_secs(2));
        assert!(largest > 1000, "{largest}");
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    }));
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    supervisor.join().unwrap();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// The first keyframe `receiver` gets after frame `after`, arriving before
/// `until`: its stream epoch and frame number.
fn keyframe_after(receiver: &mut FakeReceiver, after: u32, until: Instant) -> Option<(u32, u32)> {
    let mut buffer = [0; 2048];
    while Instant::now() < until {
        receiver.maybe_report(0, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
            continue;
        };
        if let Ok((header, _)) = MediaHeader::decode(&buffer[..len]) {
            if header.is_keyframe && !header.is_retransmit && header.frame_seq > after {
                return Some((header.stream_epoch, header.frame_seq));
            }
        }
    }
    None
}

/// Under Wi-Fi loss the next frame is often lost soon after a recovery IDR
/// lands. The iPad then asks again at once, naming a frame from that
/// keyframe on, and the PC sends that loss its own IDR inside its 500 ms
/// request window rather than after it. Each round asks for a keyframe,
/// waits for it, and asks again naming it; the second IDR must arrive less
/// than 500 ms after the first request, which no IDR granted on the window
/// can. At 10 fps the encoder's own IDR comes 3 s after the last one, so
/// none falls in a round.
#[test]
fn a_loss_soon_after_a_recovery_gets_its_own_keyframe() {
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    shared
        .target_fps
        .store(10, std::sync::atomic::Ordering::SeqCst);
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut receiver = FakeReceiver::connect(listen_port);
        let gap_loss = |stream_epoch, last_complete_seq| {
            ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch,
                last_complete_seq,
                reason: KeyframeReason::GapLoss,
                max_media_dgram: 0,
            })
        };
        let (epoch, mut last) =
            keyframe_after(&mut receiver, 0, Instant::now() + Duration::from_secs(10))
                .expect("the opening keyframe");
        let mut in_window = Vec::new();
        for _ in 0..6 {
            // Past the window of the round before.
            let _ = keyframe_after(
                &mut receiver,
                u32::MAX,
                Instant::now() + Duration::from_millis(700),
            );
            let asked = Instant::now();
            receiver.send(&gap_loss(epoch, last));
            let (_, recovery) = keyframe_after(&mut receiver, last, asked + Duration::from_secs(2))
                .expect("the first loss gets an IDR");
            receiver.send(&gap_loss(epoch, recovery));
            let answer =
                keyframe_after(&mut receiver, recovery, asked + Duration::from_millis(500));
            in_window.push(answer.is_some());
            last = answer.map_or(recovery, |(_, seq)| seq);
        }
        let answered = in_window.iter().filter(|answered| **answered).count();
        assert!(
            answered >= 4,
            "a new loss is answered inside the window: {in_window:?}"
        );
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    }));
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    supervisor.join().unwrap();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// Native first-second audio measurement across repeated connects with the
/// PC's real WASAPI loopback (inaudible: it only reads the mix).
#[cfg(windows)]
#[test]
#[ignore = "opens the default output for loopback; run natively"]
fn wasapi_connect_first_second_audio() {
    use eternal_wire::v2::audio::AudioHeader;
    use eternal_wire::v2::control::FEATURE_WANTS_AUDIO;
    use std::sync::atomic::Ordering;
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_AUDIO");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let connects: usize = std::env::var("EM_CONNECTS").map_or(8, |value| value.parse().unwrap());
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut buffer = [0; 2048];
        for connect in 0..connects {
            let mut receiver =
                FakeReceiver::connect_full(listen_port, CAP_DECODE_H264, FEATURE_WANTS_AUDIO);
            let (mut packets, mut gaps, mut first) = (0, 0, None);
            let mut previous: Option<u32> = None;
            let until = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < until {
                receiver.maybe_report(0, 0);
                let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
                    continue;
                };
                if !matches!(classify(&buffer[..len]), Classified::Audio { .. }) {
                    continue;
                }
                let (header, _) = AudioHeader::decode(&buffer[..len]).unwrap();
                first.get_or_insert((
                    header.audio_seq,
                    eternal_host::clock::host_now_us().saturating_sub(header.capture_ts_us),
                ));
                if let Some(previous) = previous {
                    gaps += header.audio_seq.wrapping_sub(previous).saturating_sub(1);
                }
                previous = Some(header.audio_seq);
                packets += 1;
            }
            let stats = eternal_host::stats::PIPELINE_STATS.lock().audio.clone();
            let (first_seq, first_age_us) = first.unwrap_or((u32::MAX, 0));
            println!(
                "CONNECT {connect} packets={packets} first_seq={first_seq} first_age_us={first_age_us} gaps={gaps} dropped={} stale={} queue_full={} send_failed={} device={}",
                stats.dropped, stats.stale_dropped, stats.capture_queue_dropped, stats.send_failed, stats.device
            );
            receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
            drop(receiver);
            assert_eq!(
                (first_seq, gaps, stats.dropped),
                (0, 0, 0),
                "connect {connect}"
            );
            std::thread::sleep(Duration::from_millis(700));
        }
    }));
    shared.audio_enabled.store(false, Ordering::SeqCst);
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    supervisor.join().unwrap();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn synthetic_stream_end_to_end_v2() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();

    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            gpu_info,
            supervisor_tx_clone,
            supervisor_rx,
        );
    });

    let mut receiver = FakeReceiver::connect(listen_port);

    let deadline = Instant::now() + DEADLINE;
    let mut reassembler = Reassembler::new();
    let mut decoder = H264TestDecoder::new();
    let mut datagram = [0u8; 2048];

    let mut first_frame_checked = false;
    let mut decoded_counters: Vec<u64> = Vec::new();
    let mut heartbeats_seen = 0u32;
    let mut keyframe_requested_at: Option<u64> = None;
    let mut forced_keyframe_seen = false;
    let mut highest_seq = 0u32;

    while decoded_counters.len() < WANT_DECODED_FRAMES
        || !forced_keyframe_seen
        || heartbeats_seen == 0
    {
        assert!(
            Instant::now() < deadline,
            "timed out: {} decoded frames, forced_keyframe_seen={forced_keyframe_seen}, \
             heartbeats={heartbeats_seen} (reassembly: {:?})",
            decoded_counters.len(),
            reassembler.counters()
        );

        receiver.maybe_report(highest_seq, decoded_counters.len() as u32);

        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        let bytes = &datagram[..len];

        match classify(bytes) {
            Classified::Control(_) => {
                if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(bytes) {
                    // Heartbeats before the first capture carry no size.
                    let size = (hb.stream_config.width, hb.stream_config.height);
                    if size != (0, 0) {
                        heartbeats_seen += 1;
                        assert_eq!(size, (SYNTH_W as u16, SYNTH_H as u16));
                    }
                }
            }
            Classified::Media { .. } => {
                let (header, payload) = MediaHeader::decode(bytes).expect("valid media datagram");
                assert_eq!(
                    header.session_id, receiver.session_id,
                    "media must be stamped with the negotiated session id"
                );
                highest_seq = highest_seq.max(header.frame_seq);

                let outcome = reassembler.add_fragment(
                    header.frame_seq,
                    header.frag_index,
                    header.frag_count,
                    header.stream_epoch,
                    payload,
                    Instant::now(),
                );
                let AddOutcome::Completed(frame_bytes) = outcome else {
                    continue;
                };

                // v2 media payload is raw Annex B — no FlatBuffer wrapper.
                if !first_frame_checked {
                    first_frame_checked = true;
                    assert!(
                        header.is_keyframe,
                        "first delivered frame must be a keyframe"
                    );
                    assert!(
                        contains_nal_type(&frame_bytes, 7),
                        "startup keyframe must carry an SPS"
                    );
                    assert!(
                        contains_nal_type(&frame_bytes, 8),
                        "startup keyframe must carry a PPS"
                    );
                    assert!(
                        contains_nal_type(&frame_bytes, 5),
                        "startup keyframe must carry an IDR slice"
                    );
                }

                if keyframe_requested_at.is_none() && decoded_counters.len() >= 5 {
                    // Ask for an IDR mid-GOP. x264's natural GOP is 30, so a
                    // keyframe well before seq+25 proves the request worked.
                    keyframe_requested_at = Some(header.frame_seq as u64);
                    receiver.send(&ControlMessage::KeyframeRequest(KeyframeRequest {
                        stream_epoch: header.stream_epoch,
                        last_complete_seq: header.frame_seq,
                        reason: KeyframeReason::GapLoss,
                        max_media_dgram: 0,
                    }));
                }
                if let Some(at) = keyframe_requested_at {
                    if header.is_keyframe
                        && header.frame_seq as u64 > at
                        && (header.frame_seq as u64) < at + 25
                    {
                        forced_keyframe_seen = true;
                    }
                }

                // The picture carries the capture number, which skips frames
                // the encoder never took; the wire numbers frames without gaps.
                decoded_counters.extend(decoder.decode(&frame_bytes));
            }
            other => panic!("unexpected datagram from host: {other:?}"),
        }
    }

    assert!(
        heartbeats_seen >= 1,
        "host heartbeats must arrive while streaming"
    );
    for pair in decoded_counters.windows(2) {
        assert!(
            pair[1] > pair[0],
            "decoded frame counters must strictly increase: {:?}",
            pair
        );
    }

    // ---- BYE stops the media stream promptly ----
    receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));

    let quiet_deadline = Instant::now() + Duration::from_secs(3);
    let mut last_media = Instant::now();
    loop {
        match receiver.socket.recv_from(&mut datagram) {
            Ok((len, _)) => {
                if matches!(classify(&datagram[..len]), Classified::Media { .. }) {
                    last_media = Instant::now();
                }
            }
            Err(_) => {
                if last_media.elapsed() >= Duration::from_millis(800) {
                    break; // media stream went quiet after BYE
                }
            }
        }
        assert!(
            Instant::now() < quiet_deadline,
            "media kept flowing more than 3s after BYE"
        );
    }

    // ---- Clean shutdown within a bounded window ----
    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");

    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

/// The host's summary of a session names the nonce the iPad sent, once, when
/// the iPad says goodbye after the first video.
#[test]
fn a_session_ends_with_one_summary_naming_the_clients_nonce() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor = {
        let (shared, supervisor_tx) = (shared.clone(), supervisor_tx.clone());
        std::thread::spawn(move || {
            eternal_host::supervisor::run(
                listen_port,
                shared,
                gpu_info,
                supervisor_tx,
                supervisor_rx,
            );
        })
    };

    const NONCE: u32 = 0x5E55_1011;
    let mut receiver = FakeReceiver::connect_as(listen_port, CAP_DECODE_H264, 0, 0, NONCE);
    let deadline = Instant::now() + DEADLINE;
    let mut datagram = [0u8; 2048];
    loop {
        assert!(Instant::now() < deadline, "no video within {DEADLINE:?}");
        receiver.maybe_report(0, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        if matches!(classify(&datagram[..len]), Classified::Media { .. }) {
            break;
        }
    }
    assert!(
        summaries_with_nonce(NONCE).is_empty(),
        "the session is still on"
    );
    // Within the supervisor's next look.
    #[cfg(target_os = "macos")]
    let full_speed = |wanted| {
        use eternal_host::power::AT_FULL_SPEED;
        let deadline = Instant::now() + Duration::from_secs(3);
        while AT_FULL_SPEED.load(std::sync::atomic::Ordering::SeqCst) != wanted {
            assert!(Instant::now() < deadline, "App Nap: never {wanted}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    #[cfg(target_os = "macos")]
    full_speed(true);
    receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    let deadline = Instant::now() + Duration::from_secs(3);
    while summaries_with_nonce(NONCE).is_empty() {
        assert!(
            Instant::now() < deadline,
            "no summary within 3 s of the goodbye"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    #[cfg(target_os = "macos")]
    full_speed(false);
    // A late heartbeat tick or goodbye copy adds nothing.
    std::thread::sleep(Duration::from_millis(600));

    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");

    let lines = summaries_with_nonce(NONCE);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    let start = format!(
        "session_summary v=1 role=pc session_id={} nonce=000000005e551011 transport=wifi \
         mode=mirror stage=video_sent outcome=streamed failure=none fallback=none end=goodbye ttff_ms=",
        receiver.session_id
    );
    assert!(line.starts_with(&start), "{line}");
    let (os, hw) = if cfg!(target_os = "macos") {
        (" os=macos:", " hw=mac ")
    } else if cfg!(target_os = "linux") {
        (" os=linux:", " hw=pc ")
    } else {
        (" os=win:", " hw=pc ")
    };
    assert!(line.contains(os) && line.contains(hw), "{line}");
    if let Some(path) = std::env::var_os("ETERNAL_SUMMARY_DUMP") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        // One write: tests running at once must not interleave lines.
        file.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
}

/// A hybrid laptop where Windows won't share the screen from the graphics
/// card EternalMonitor runs on (capture fails with DXGI_ERROR_UNSUPPORTED,
/// faked here). The iPad got 10 s of black, then "no picture", while only
/// the PC's window said why. Now the session's heartbeats tell it after the
/// refusal lasts 2 s, the summary names a capture failure, and once Windows
/// lets capture work, the next session streams with no notice.
#[cfg(debug_assertions)]
#[test]
fn a_screen_refused_from_this_graphics_card_is_told_to_the_ipad() {
    use eternal_wire::v2::control::{NOTICE_NONE, NOTICE_UNSUPPORTED_GPU};
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_REFUSE_GPU", "1");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor = {
        let (shared, supervisor_tx) = (shared.clone(), supervisor_tx.clone());
        std::thread::spawn(move || {
            eternal_host::supervisor::run(
                listen_port,
                shared,
                gpu_info,
                supervisor_tx,
                supervisor_rx,
            );
        })
    };

    // The session the iPad gives up on: heartbeats, no video.
    const REFUSED: u32 = 0x6B0_0001;
    let mut receiver = FakeReceiver::connect_as(listen_port, CAP_DECODE_H264, 0, 0, REFUSED);
    let accepted = Instant::now();
    let mut datagram = [0u8; 2048];
    let mut told_after = None;
    while told_after.is_none() {
        assert!(
            accepted.elapsed() < Duration::from_secs(8),
            "no notice within 8 s of the session"
        );
        receiver.maybe_report(0, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        match classify(&datagram[..len]) {
            Classified::Media { .. } => panic!("video went out from a refused screen"),
            Classified::Control(_) => {
                if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(&datagram[..len]) {
                    if hb.notice == NOTICE_UNSUPPORTED_GPU {
                        told_after = Some(accepted.elapsed());
                    } else {
                        assert_eq!(hb.notice, NOTICE_NONE);
                    }
                }
            }
            _ => {}
        }
    }
    let told_after = told_after.unwrap();
    assert!(
        told_after >= Duration::from_millis(1500),
        "told after {told_after:?}: a refusal that lasts a moment says nothing"
    );
    // The iPad's first-picture wait runs out.
    receiver.send(&ControlMessage::Bye(ByeReason::Error));
    receiver.send(&ControlMessage::Bye(ByeReason::Error));
    let deadline = Instant::now() + Duration::from_secs(3);
    while summaries_with_nonce(REFUSED).is_empty() {
        assert!(
            Instant::now() < deadline,
            "no summary within 3 s of the goodbye"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let line = summaries_with_nonce(REFUSED)[0].clone();
    assert!(
        line.contains(" stage=accepted outcome=no_picture failure=capture_failed "),
        "{line}"
    );

    // Windows lets capture work again (the user switched the card).
    std::env::remove_var("ETERNAL_SYNTH_REFUSE_GPU");
    const WORKS: u32 = 0x6B0_0002;
    let mut receiver = FakeReceiver::connect_as(listen_port, CAP_DECODE_H264, 0, 0, WORKS);
    let deadline = Instant::now() + DEADLINE;
    let mut video = false;
    let mut notices_after_video = Vec::new();
    while notices_after_video.len() < 2 {
        assert!(
            Instant::now() < deadline,
            "no video and heartbeats within {DEADLINE:?}"
        );
        receiver.maybe_report(0, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        match classify(&datagram[..len]) {
            Classified::Media { .. } => video = true,
            Classified::Control(_) if video => {
                if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(&datagram[..len]) {
                    notices_after_video.push(hb.notice);
                }
            }
            _ => {}
        }
    }
    assert_eq!(notices_after_video, [NOTICE_NONE, NOTICE_NONE]);
    receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));

    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
    if let Some(path) = std::env::var_os("ETERNAL_SUMMARY_DUMP") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
}

/// Repair is negotiated and exercised through the real encoder and transport.
#[test]
fn lossy_stream_recovers_and_adapts() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_DROP", "0.05");
    std::env::set_var("ETERNAL_REORDER", "0.02");
    let (port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    let (tx, rx) = mpsc::channel();
    let pipeline_shared = shared.clone();
    let pipeline_tx = tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            port,
            pipeline_shared,
            GpuInfo::software_fallback(),
            pipeline_tx,
            rx,
        );
    });
    let mut receiver = FakeReceiver::connect_full(
        port,
        CAP_DECODE_H264,
        eternal_wire::v2::control::FEATURE_SUPPORTS_NACK,
    );
    #[cfg(not(target_os = "macos"))]
    receiver
        .socket
        .set_read_timeout(Some(Duration::from_millis(2)))
        .unwrap();
    #[cfg(target_os = "macos")]
    let repair_poll = {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        // SO_RCVTIMEO can coalesce a 2 ms wait beyond the frame's repair
        // deadline. Match the app's 1 ms repair timer while also waking as
        // soon as a packet arrives. No spin loop or relaxed deadline.
        receiver.socket.set_nonblocking(true).unwrap();
        let fd = unsafe { libc::kqueue() };
        assert!(
            fd >= 0,
            "repair kqueue: {}",
            std::io::Error::last_os_error()
        );
        let queue = unsafe { OwnedFd::from_raw_fd(fd) };
        let changes = [
            libc::kevent {
                ident: receiver.socket.as_raw_fd() as usize,
                filter: libc::EVFILT_READ,
                flags: libc::EV_ADD,
                fflags: 0,
                data: 0,
                udata: std::ptr::null_mut(),
            },
            libc::kevent {
                ident: 1,
                filter: libc::EVFILT_TIMER,
                flags: libc::EV_ADD,
                fflags: libc::NOTE_USECONDS | libc::NOTE_CRITICAL,
                data: 1_000,
                udata: std::ptr::null_mut(),
            },
        ];
        let result = unsafe {
            libc::kevent(
                queue.as_raw_fd(),
                changes.as_ptr(),
                changes.len() as i32,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        assert_eq!(
            result,
            0,
            "repair poll: {}",
            std::io::Error::last_os_error()
        );
        queue
    };
    let mut assembler = Reassembler::new();
    assembler.configure_repair(
        true,
        Duration::from_micros(16_667),
        Duration::from_millis(1),
    );
    // Repair deadlines run on the fake iPad's own clock, which stops while
    // this thread is descheduled: each pass of the loop below counts at most
    // MAX_PASS. On the wall clock, a test thread descheduled past a deadline
    // read its datagrams late, the repair already waiting among them, and
    // expired that frame and asked for a keyframe. The capture clock fails
    // the other way: draining that backlog moves it hundreds of ms at once,
    // past the deadlines of gaps the backlog shows. A pass waits at most
    // 1 ms on macOS and 2 ms elsewhere (about 16 ms with Windows' timer), so
    // on a machine with time to spare this clock is the wall clock, and a
    // repair the host sends late is late on it too.
    const MAX_PASS: Duration = Duration::from_millis(20);
    let mut ipad_now = Instant::now();
    let mut pass_started = ipad_now;
    // While the PC sends nothing, the iPad stops a waiting frame's repair
    // deadline, by at most MAX_STALL_ALLOWANCE in all per frame; past that it
    // asks for a keyframe, as specified. On a starved machine the host's
    // sender went silent for 350-600 ms twice in one run with a frame
    // waiting for its repair, and the fake iPad rightly asked twice. So a
    // stall episode, a waiting frame whose silences on the iPad's clock add
    // up past the allowance, may cost one request, at most
    // MAX_STALL_EPISODES a run. Only a starved host's silences add up: one
    // longer than two frame periods, in which the encoder finished at most
    // the frame that ends it, with at most STARVED_BACKLOG frames encoded
    // and unsent at its end. A sender that stops to serve each NACK while
    // the encoder runs on has frames piling up behind it, its four-frame
    // channel full and one more held, so its silences never count. Without
    // an episode the bound stays one.
    const FRAME_PERIOD: Duration = Duration::from_micros(16_667);
    const MAX_STALL_EPISODES: u32 = 3;
    const STARVED_BACKLOG: u64 = 3;
    let host_frames = || {
        let stats = eternal_host::stats::PIPELINE_STATS.lock();
        (stats.encode_frame_count, stats.transport_packets_sent)
    };
    let starved_silence =
        |last: Option<(Instant, u64)>, now: Instant, encoded: u64, unsent: u64| {
            last.and_then(|(at, encoded_then)| {
                let gap = now - at;
                (gap > FRAME_PERIOD * 2 && encoded <= encoded_then + 1 && unsent <= STARVED_BACKLOG)
                    .then_some(gap)
            })
        };
    // The iPad's time and the host's encoded frames at the last media
    // datagram, and the frames waiting after it.
    let mut last_media: Option<(Instant, u64)> = None;
    let mut waiting: Vec<u32> = Vec::new();
    // The fewest frames encoded and not sent: those the host skipped before
    // the session's first keyframe.
    let mut never_sent = u64::MAX;
    let mut starved_waits = HashMap::new();
    let mut stall_episodes = 0u32;
    // Match the app's independent decode queue. Synchronous software decode
    // here can stall socket reads through a repair deadline on a busy runner,
    // even when the retransmit is already waiting in the kernel buffer.
    let (decode_tx, decode_rx) = mpsc::sync_channel::<Vec<u8>>(3);
    let decoding = std::thread::spawn(move || {
        let mut decoder = H264TestDecoder::new();
        let mut decoded = 0usize;
        for frame in decode_rx {
            decoded += decoder.decode(&frame).len();
        }
        decoded
    });
    let mut decode_queue_drops = 0;
    let mut requests = 0u32;
    let mut abr_down = false;
    let started = Instant::now();
    let mut media_trace = Vec::new();
    let mut nack_trace = Vec::new();
    let mut recovery_sequences = Vec::new();
    let mut bytes = [0; 2048];
    // Fifteen seconds of stream, and on a slow machine as long as it takes
    // to send the 600 packets that make it a sustained one, up to a minute.
    let sent_so_far = || {
        eternal_host::stats::PIPELINE_STATS
            .lock()
            .transport_packets_sent
    };
    while started.elapsed() < Duration::from_secs(15)
        || (started.elapsed() < Duration::from_secs(60) && sent_so_far() < 600)
    {
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            let mut event = std::mem::MaybeUninit::<libc::kevent>::uninit();
            let result = unsafe {
                libc::kevent(
                    repair_poll.as_raw_fd(),
                    std::ptr::null(),
                    0,
                    event.as_mut_ptr(),
                    1,
                    std::ptr::null(),
                )
            };
            if result == -1
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            assert_eq!(
                result,
                1,
                "repair wait: {}",
                std::io::Error::last_os_error()
            );
            assert_eq!(unsafe { event.assume_init() }.flags & libc::EV_ERROR, 0);
        }
        let woke = Instant::now();
        ipad_now += (woke - pass_started).min(MAX_PASS);
        pass_started = woke;
        if let Ok((len, _)) = receiver.socket.recv_from(&mut bytes) {
            if let Ok((header, payload)) = MediaHeader::decode(&bytes[..len]) {
                if header.session_id == receiver.session_id {
                    media_trace.push((
                        started.elapsed().as_micros(),
                        header.frame_seq,
                        header.frag_index,
                        header.is_retransmit,
                    ));
                    let (encoded, sent) = host_frames();
                    let unsent = encoded.saturating_sub(sent);
                    never_sent = never_sent.min(unsent);
                    if let Some(gap) =
                        starved_silence(last_media, ipad_now, encoded, unsent - never_sent)
                    {
                        if credit_starved_silence(&mut starved_waits, &waiting, gap) {
                            stall_episodes += 1;
                            eprintln!(
                                "NACK_E2E_STALL_EPISODE silent_ms={} elapsed_ms={}",
                                gap.as_millis(),
                                started.elapsed().as_millis()
                            );
                        }
                    }
                    assembler.add_media(header, payload, ipad_now);
                    last_media = Some((ipad_now, encoded));
                    waiting = assembler.waiting_frames().collect();
                }
            } else if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(&bytes[..len]) {
                abr_down |= hb.stream_config.bitrate_bps < 15_000_000;
            }
        }
        assembler.tick(ipad_now);
        for nack in assembler.take_nacks() {
            nack_trace.push((started.elapsed().as_micros(), nack.clone()));
            receiver.send(&ControlMessage::Nack(nack));
        }
        if let Some((epoch, seq)) = assembler.take_keyframe_request() {
            requests += 1;
            recovery_sequences.push(seq);
            eprintln!(
                "NACK_E2E_RECOVERY elapsed_ms={} last_complete={seq} counters={:?}",
                started.elapsed().as_millis(),
                assembler.counters()
            );
            receiver.send(&ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: epoch,
                last_complete_seq: seq,
                reason: KeyframeReason::GapLoss,
                max_media_dgram: 0,
            }));
        }
        for frame in assembler.take_ready() {
            if decode_tx.try_send(frame.payload).is_err() {
                decode_queue_drops += 1;
            }
        }
        if receiver.last_report.elapsed() >= Duration::from_millis(400) {
            receiver.last_report = Instant::now();
            let c = assembler.counters();
            receiver.send(&ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: c.stream_epoch,
                highest_seq: c.highest_seq,
                frames_complete: c.frames_complete as u32,
                frames_dropped: c.frames_dropped as u32,
                frags_received: c.frags_received as u32,
                frags_lost: c.frags_lost as u32,
                frags_repaired: c.frags_repaired as u32,
                nacks_sent: c.nacks_sent as u32,
                assembler_depth: c.assembler_depth,
                jitter_us: c.jitter_us,
                ..Default::default()
            }));
        }
    }
    let (encoded, sent) = host_frames();
    let unsent = encoded.saturating_sub(sent).saturating_sub(never_sent);
    if let Some(gap) = starved_silence(last_media, ipad_now, encoded, unsent) {
        stall_episodes += u32::from(credit_starved_silence(&mut starved_waits, &waiting, gap));
    }
    let counters = assembler.counters();
    let (sent, retransmits) = {
        let stats = eternal_host::stats::PIPELINE_STATS.lock();
        (stats.transport_packets_sent, stats.transport_retransmits)
    };
    std::env::remove_var("ETERNAL_DROP");
    std::env::remove_var("ETERNAL_REORDER");
    shared.stop();
    tx.send(SupervisorCommand::Shutdown).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("bounded shutdown");
    drop(decode_tx);
    let decoded = decoding.join().expect("decoder thread");
    if requests > 1 {
        for retired in recovery_sequences {
            for event in &media_trace {
                if (retired..=retired + 3).contains(&event.1) {
                    eprintln!(
                        "REPAIR_MEDIA us={} seq={} frag={} retransmit={}",
                        event.0, event.1, event.2, event.3
                    );
                }
            }
            for (at, nack) in &nack_trace {
                if (retired..=retired + 3).contains(&nack.frame_seq) {
                    eprintln!("REPAIR_NACK us={at} {nack:?}");
                }
            }
        }
    }
    eprintln!("NACK_E2E decoded={decoded} sent={sent} requests={requests} stall_episodes={stall_episodes} retransmits={retransmits} decode_queue_drops={decode_queue_drops} counters={counters:?}");
    assert!(
        sent >= 600,
        "fifteen-second stream must make sustained progress"
    );
    assert!(
        decoded as f64 / sent as f64 >= 0.97,
        "at least 97% of sent frames must decode"
    );
    assert!(
        requests <= 1 + stall_episodes.min(MAX_STALL_EPISODES),
        "no keyframe storm during the fifteen-second window: {requests} requests, \
         {stall_episodes} stall episodes of a starved host, at most \
         {MAX_STALL_EPISODES} excused"
    );
    assert!(
        counters.frags_repaired > 0 && retransmits > 0,
        "negotiated repair must actually run"
    );
    assert!(
        abr_down,
        "repairs above five percent must reduce the bitrate"
    );
}

/// Under injected fragment loss the system must keep delivering decodable
/// video (keyframe requests beat the GOP) and the ABR must step the bitrate
/// down from its 15 Mbps start.
#[test]
fn lossy_legacy_stream_uses_keyframe_recovery() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_DROP", "0.05");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();

    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            gpu_info,
            supervisor_tx_clone,
            supervisor_rx,
        );
    });

    let mut receiver = FakeReceiver::connect(listen_port);

    let deadline = Instant::now() + DEADLINE;
    let mut reassembler = Reassembler::new();
    let mut decoder = H264TestDecoder::new();
    let mut datagram = [0u8; 2048];

    let mut decoded = 0usize;
    let mut abr_stepped_down = false;
    let mut keyframe_requests = 0u32;
    let mut last_progress = Instant::now();
    let mut highest_seq = 0u32;
    let mut current_epoch = 0u32;

    while decoded < 40 || !abr_stepped_down {
        assert!(
            Instant::now() < deadline,
            "timed out: decoded={decoded}, abr_stepped_down={abr_stepped_down}, \
             keyframe_requests={keyframe_requests}, counters={:?}",
            reassembler.counters()
        );

        // Real loss accounting: the reassembler's counters feed the reports
        // that drive the host ABR.
        let counters = reassembler.counters();
        if receiver.last_report.elapsed() >= Duration::from_millis(400) {
            receiver.last_report = Instant::now();
            receiver.send(&ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: current_epoch,
                highest_seq,
                frames_complete: counters.frames_complete as u32,
                frames_dropped: counters.frames_dropped as u32,
                frags_received: counters.frags_received as u32,
                frags_lost: counters.frags_lost as u32,
                ..Default::default()
            }));
        }

        // Client-side recovery: stuck for 400ms -> ask for a keyframe.
        if last_progress.elapsed() >= Duration::from_millis(400) {
            last_progress = Instant::now();
            keyframe_requests += 1;
            receiver.send(&ControlMessage::KeyframeRequest(KeyframeRequest {
                stream_epoch: current_epoch,
                last_complete_seq: highest_seq,
                reason: KeyframeReason::GapLoss,
                max_media_dgram: 0,
            }));
        }

        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        let bytes = &datagram[..len];

        match classify(bytes) {
            Classified::Control(_) => {
                if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(bytes) {
                    if hb.stream_config.bitrate_bps < 15_000_000 {
                        abr_stepped_down = true;
                    }
                }
            }
            Classified::Media { .. } => {
                let Ok((header, payload)) = MediaHeader::decode(bytes) else {
                    continue;
                };
                highest_seq = highest_seq.max(header.frame_seq);
                current_epoch = header.stream_epoch;
                if let AddOutcome::Completed(frame_bytes) = reassembler.add_fragment(
                    header.frame_seq,
                    header.frag_index,
                    header.frag_count,
                    header.stream_epoch,
                    payload,
                    Instant::now(),
                ) {
                    let frames = decoder.decode(&frame_bytes);
                    if !frames.is_empty() {
                        decoded += frames.len();
                        last_progress = Instant::now();
                    }
                }
            }
            _ => {}
        }
    }

    let counters = reassembler.counters();
    assert!(
        counters.frags_lost > 0,
        "injected drop must surface as fragment loss"
    );

    std::env::remove_var("ETERNAL_DROP");

    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

/// Mirror of a 5120x1440 monitor from a real graphics card, which goes out
/// as HEVC. An iPad that reports the frames but no picture gets H.264 from
/// the processor well before it gives up at 10 s, on the same connection.
/// One that shows the picture keeps HEVC. Skipped without such a card.
#[cfg(windows)]
#[test]
fn an_ipad_that_shows_no_large_hevc_gets_h264_before_it_gives_up() {
    use eternal_wire::v2::control::CAP_DECODE_HEVC;

    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", "5120x1440");
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    let encoder = std::env::var("ETERNAL_TEST_ENCODER").unwrap_or_else(|_| "h264_amf".into());
    *shared.encoder_override.lock() = Some(encoder);
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_sender = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::software_fallback(),
            supervisor_sender,
            supervisor_rx,
        )
    });

    // When the first HEVC and the first H.264 keyframe after it were whole,
    // since the iPad began to connect.
    let watch = |nonce: u32, asks: bool, shows: bool| {
        let started = Instant::now();
        let caps = CAP_DECODE_H264 | CAP_DECODE_HEVC;
        let mut receiver = FakeReceiver::connect_as(listen_port, caps, 0, 0, nonce);
        // An iPad reports by the clock. After a longer wait here, each report
        // would follow the first packet of a frame, with the rest on its way.
        let wait = Some(Duration::from_millis(5));
        receiver.socket.set_read_timeout(wait).unwrap();
        let mut reassembler = Reassembler::new();
        let mut datagram = [0u8; 2048];
        let (mut epoch, mut decoded) = (0, 0u16);
        let mut last_ask = Instant::now();
        let (mut hevc, mut h264) = (None, None);
        while h264.is_none() && started.elapsed() < Duration::from_secs(10) {
            if receiver.last_report.elapsed() >= Duration::from_millis(500) {
                receiver.last_report = Instant::now();
                let counters = reassembler.counters();
                receiver.send(&ControlMessage::ReceiverReport(ReceiverReport {
                    stream_epoch: epoch,
                    highest_seq: counters.highest_seq,
                    frames_complete: counters.frames_complete as u32,
                    frames_dropped: counters.frames_dropped as u32,
                    frags_received: counters.frags_received as u32,
                    frags_lost: counters.frags_lost as u32,
                    assembler_depth: reassembler.waiting_frames().count() as u8,
                    decode_fps_x10: std::mem::take(&mut decoded) * 20,
                    ..Default::default()
                }));
            }
            if asks && hevc.is_some() && last_ask.elapsed() >= Duration::from_millis(600) {
                last_ask = Instant::now();
                receiver.send(&ControlMessage::KeyframeRequest(KeyframeRequest {
                    stream_epoch: epoch,
                    last_complete_seq: 0,
                    reason: KeyframeReason::DecodeError,
                    max_media_dgram: 0,
                }));
            }
            let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
                continue;
            };
            let Ok((header, payload)) = MediaHeader::decode(&datagram[..len]) else {
                continue;
            };
            epoch = header.stream_epoch;
            if let AddOutcome::Completed(frame) = reassembler.add_fragment(
                header.frame_seq,
                header.frag_index,
                header.frag_count,
                header.stream_epoch,
                payload,
                Instant::now(),
            ) {
                decoded += u16::from(shows);
                if eternal_wire::hevc::contains_parameter_sets(&frame) {
                    hevc.get_or_insert_with(|| started.elapsed());
                } else if hevc.is_some() && header.is_keyframe {
                    assert!(contains_nal_type(&frame, 7), "not H.264");
                    h264 = Some(started.elapsed());
                }
            }
        }
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
        eprintln!(
            "LARGE_HEVC asks={asks} shows={shows} hevc={hevc:?} h264={h264:?} {:?}",
            reassembler.counters()
        );
        (hevc, h264)
    };

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (hevc, h264) = watch(1, false, false);
        if hevc.is_none() {
            eprintln!("skipping: no graphics card here encodes 5120x1440 as HEVC");
            return;
        }
        assert!(h264.expect("no H.264") < Duration::from_secs(8));
        let (_, h264) = watch(2, true, false);
        assert!(h264.expect("no H.264") < Duration::from_secs(8));
        let (hevc, h264) = watch(3, false, true);
        assert!(hevc.is_some() && h264.is_none(), "{hevc:?} {h264:?}");
    }));
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    supervisor.join().unwrap();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

/// HEVC negotiation end to end: with the host preference on and a client
/// advertising HEVC decode, the encoder switches to H.265 mid-session —
/// keyframes carry VPS/SPS/PPS, pictures decode with advancing counters, and
/// heartbeats advertise codec=HEVC. The switch is a live reopen, so a stray
/// H.264 access unit from before the handoff is tolerated (the iPad's decoder
/// sniffs the codec per keyframe for exactly this reason).
///
/// On a starved machine libx265 can stay silent past the supervisor's 3 s
/// encoder watchdog, which restarts the pipeline: a known limitation of
/// that watchdog, not of HEVC. The restarted stream is a new epoch and must
/// negotiate HEVC again, from an IRAP with parameter sets, so every check
/// here holds within each epoch. Only one such restart, the watchdog's, is
/// allowed, and the last epoch alone must decode the frames: an encoder that
/// keeps failing does not pass by adding up short epochs.
#[test]
fn hevc_stream_negotiates_and_decodes() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    if ffmpeg_next::encoder::find_by_name("libx265").is_none() {
        eprintln!("libx265 not present in this FFmpeg build — skipping HEVC E2E");
        return;
    }
    stream_hevc_and_decode(Some("libx264"), GpuInfo::software_fallback());
}

/// The macOS host's default path: the direct VideoToolbox encoder, no
/// override, streaming HEVC to a client that decodes it. Ignored by default
/// because CI's macOS VMs have no hardware encoder; run it on a Mac with
/// `cargo test -p eternal-host --test e2e_synthetic videotoolbox -- --ignored`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs a hardware VideoToolbox encoder"]
fn videotoolbox_hevc_stream_negotiates_and_decodes() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    stream_hevc_and_decode(None, GpuInfo::detect());
}

/// A 120 Hz request at full Duo size that the direct VideoToolbox encoder
/// thins (H.264 runs at 60 at most): HELLO_ACK, STREAM_CONFIG and heartbeats
/// must carry the 60 it encodes at, because the iPad times gap detection and
/// repair deadlines by that rate. The planned rate must arrive before the
/// session's first media datagram.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs a hardware VideoToolbox encoder"]
fn videotoolbox_advertises_the_rate_it_encodes() {
    use std::sync::atomic::Ordering;
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    std::env::set_var("ETERNAL_SYNTH_SIZE", "2670x1878");
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    shared.target_fps.store(120, Ordering::SeqCst);
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            GpuInfo::detect(),
            supervisor_tx_clone,
            supervisor_rx,
        );
    });
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut receiver = FakeReceiver::connect_full(listen_port, CAP_DECODE_H264, 0);
        eprintln!("HELLO_ACK fps={}", receiver.hello_ack.stream_config.fps);
        let mut announced: Vec<(&str, u16)> = Vec::new();
        let mut media_seen = 0u32;
        let mut first_media_after: Option<usize> = None;
        let mut heartbeats_at_60 = 0;
        let mut buffer = [0u8; 2048];
        let deadline = Instant::now() + Duration::from_secs(15);
        while heartbeats_at_60 < 2 || media_seen < 30 {
            assert!(
                Instant::now() < deadline,
                "advertised rates {announced:?}, {media_seen} media datagrams"
            );
            receiver.maybe_report(0, 0);
            let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
                continue;
            };
            match classify(&buffer[..len]) {
                Classified::Control(_) => match parse_control(&buffer[..len]) {
                    Ok((_, ControlMessage::Heartbeat(heartbeat))) => {
                        announced.push(("heartbeat", heartbeat.stream_config.fps));
                        if heartbeat.stream_config.fps == 60 {
                            heartbeats_at_60 += 1;
                        }
                    }
                    Ok((_, ControlMessage::StreamConfig(config))) => {
                        announced.push(("stream_config", config.fps));
                    }
                    _ => {}
                },
                Classified::Media { .. } => {
                    media_seen += 1;
                    first_media_after.get_or_insert(announced.len());
                }
                _ => {}
            }
        }
        eprintln!("ADVERTISED {announced:?} first media after {first_media_after:?}");
        let before_media = &announced[..first_media_after.unwrap()];
        assert!(
            receiver.hello_ack.stream_config.fps == 60
                || before_media.iter().any(|(_, fps)| *fps == 60),
            "the planned 60 must be announced before media: ack {} then {before_media:?}",
            receiver.hello_ack.stream_config.fps
        );
        let last_heartbeat = announced
            .iter()
            .rfind(|(kind, _)| *kind == "heartbeat")
            .unwrap();
        assert_eq!(last_heartbeat.1, 60);
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    }));
    shared.stop();
    supervisor_tx.send(SupervisorCommand::Shutdown).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("bounded shutdown");
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

/// Streams the synthetic source as HEVC to a fake client that advertises
/// HEVC decode, and checks the handoff, the codec on the wire and the
/// decoded frame counters.
fn stream_hevc_and_decode(encoder_override: Option<&str>, gpu_info: GpuInfo) {
    use eternal_wire::v2::control::{CAP_DECODE_HEVC, CODEC_HEVC};

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = encoder_override.map(str::to_string);
    shared
        .hevc_enabled
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            gpu_info,
            supervisor_tx_clone,
            supervisor_rx,
        );
    });

    let mut receiver =
        FakeReceiver::connect_full(listen_port, CAP_DECODE_H264 | CAP_DECODE_HEVC, 0);

    // Only a backstop: at load ~545 libx265 took 9 s for its first picture
    // and made 18 in 30 s.
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut reassembler = Reassembler::new();
    let mut decoder = H264TestDecoder::with_codec(ffmpeg_next::codec::Id::HEVC);
    let mut datagram = [0u8; 2048];

    // Decoded counters with their stream epochs, the epochs that began
    // with an HEVC IRAP, and the completed frames, newest last.
    let mut decoded_hevc: Vec<(u32, u64)> = Vec::new();
    let mut hevc_epochs: Vec<u32> = Vec::new();
    let mut recent = Vec::new();
    let mut hevc_parameter_sets_seen = false;
    let mut hevc_codec_advertised = false;
    let mut highest_seq = 0u32;
    let origin = Instant::now();
    // The supervisor's restarts logged before the first HEVC epoch.
    let mut restarts_before = 0;
    let decoded_last_epoch = |decoded: &[(u32, u64)], epochs: &[u32]| {
        decoded
            .iter()
            .filter(|(epoch, _)| Some(epoch) == epochs.last())
            .count()
    };

    while decoded_last_epoch(&decoded_hevc, &hevc_epochs) < WANT_DECODED_FRAMES
        || !hevc_parameter_sets_seen
        || !hevc_codec_advertised
    {
        assert!(
            Instant::now() < deadline,
            "timed out: decoded={}, epochs={hevc_epochs:?}, vps_seen={hevc_parameter_sets_seen}, \
             advertised={hevc_codec_advertised} (reassembly: {:?})",
            decoded_last_epoch(&decoded_hevc, &hevc_epochs),
            reassembler.counters()
        );

        receiver.maybe_report(highest_seq, decoded_hevc.len() as u32);

        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        let bytes = &datagram[..len];

        match classify(bytes) {
            Classified::Control(_) => {
                if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(bytes) {
                    if hb.stream_config.codec == CODEC_HEVC {
                        hevc_codec_advertised = true;
                    }
                }
            }
            Classified::Media { .. } => {
                let (header, payload) = MediaHeader::decode(bytes).expect("valid media datagram");
                highest_seq = highest_seq.max(header.frame_seq);
                let AddOutcome::Completed(frame_bytes) = reassembler.add_fragment(
                    header.frame_seq,
                    header.frag_index,
                    header.frag_count,
                    header.stream_epoch,
                    payload,
                    stream_time(origin, &header),
                ) else {
                    continue;
                };
                let parameter_sets = eternal_wire::hevc::contains_parameter_sets(&frame_bytes);
                recent.push((header.stream_epoch, header.frame_seq, parameter_sets));
                if recent.len() > 8 {
                    recent.remove(0);
                }

                // Ignore anything before the HEVC handoff (a leftover H.264
                // access unit from the pre-switch encoder session). After
                // it, a restarted pipeline's first frame is its HEVC IRAP.
                if !hevc_epochs.contains(&header.stream_epoch) {
                    if parameter_sets {
                        hevc_parameter_sets_seen = true;
                        hevc_epochs.push(header.stream_epoch);
                        let restarts = RESTARTS.lock().unwrap().clone();
                        if hevc_epochs.len() == 1 {
                            restarts_before = restarts.len();
                        } else {
                            let restarts = &restarts[restarts_before..];
                            assert!(
                                hevc_epochs.len() == 2
                                    && restarts.len() == 1
                                    && restarts[0].starts_with("encoder silent for "),
                                "only the encoder watchdog, once, may restart the HEVC \
                                 stream: epochs {hevc_epochs:?}, restarts {restarts:?}"
                            );
                        }
                        assert!(
                            eternal_wire::hevc::contains_keyframe(&frame_bytes),
                            "the first HEVC frame must be an IRAP keyframe"
                        );
                        assert!(
                            header.is_keyframe,
                            "the wire keyframe flag must be set on the HEVC IRAP"
                        );
                    } else if hevc_parameter_sets_seen {
                        panic!(
                            "a restarted stream must start with an HEVC IRAP; \
                             epoch, frame and parameter sets, newest last: {recent:?}"
                        );
                    } else {
                        continue;
                    }
                }

                decoded_hevc.extend(
                    decoder
                        .decode(&frame_bytes)
                        .into_iter()
                        .map(|counter| (header.stream_epoch, counter)),
                );
            }
            _ => {}
        }
    }

    eprintln!(
        "HEVC_E2E epochs={hevc_epochs:?} decoded={}",
        decoded_hevc.len()
    );
    assert!(
        rising_within_epochs(&decoded_hevc),
        "HEVC counters must advance within each epoch: {decoded_hevc:?}"
    );

    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

/// Input relay, wire to injection: a client that asked for input in HELLO2
/// sends touches/scrolls; the host maps them through the synthetic capture
/// geometry and "injects" them into the off-Windows recorder. Duplicate edges
/// (sent twice for loss tolerance) must inject exactly once.
#[cfg(not(windows))]
#[test]
fn input_relay_maps_touches_end_to_end() {
    input_relay(false);
}

/// A full supervisor and an input-capable receiver, with audio enabled on both
/// sides. The tablet relays pointing and drawing, nothing else, without ever
/// sending media.
#[cfg(not(windows))]
#[test]
fn graphics_tablet_relays_input_without_media() {
    input_relay(true);
}

/// An iPad app from before the graphics tablet, and a PC left in that mode.
/// The PC goes back to what it shared before, and the iPad gets its picture.
#[cfg(not(windows))]
#[test]
fn an_older_ipad_gets_a_picture_from_a_pc_left_as_a_tablet() {
    use eternal_host::control::CaptureTarget;
    use eternal_wire::v2::control::{FEATURE_WANTS_INPUT, HOSTCAP_TABLET};
    use std::sync::atomic::Ordering;
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");
    // Here no second screen can come on: the iPad gets the mirror.
    for shared_before in [CaptureTarget::PrimaryAuto, CaptureTarget::VirtualExtended] {
        let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
        shared.pairing.lock().required = false;
        shared.tablet_requested.store(true, Ordering::SeqCst);
        *shared.capture_target.lock() = shared_before.clone();
        *shared.encoder_override.lock() = Some("libx264".to_string());
        let (supervisor_tx, supervisor_rx) = mpsc::channel();
        let supervisor = std::thread::spawn({
            let (shared, tx) = (shared.clone(), supervisor_tx.clone());
            move || {
                let gpu = GpuInfo::software_fallback();
                eternal_host::supervisor::run(listen_port, shared, gpu, tx, supervisor_rx);
            }
        });
        let mut receiver = FakeReceiver::connect_with_caps(listen_port, FEATURE_WANTS_INPUT);
        assert_eq!(receiver.host_caps & HOSTCAP_TABLET, 0);
        wait_for_first_picture(&mut receiver);
        assert!(!shared.tablet_requested.load(Ordering::SeqCst));
        assert_eq!(*shared.capture_target.lock(), shared_before);
        supervisor_tx.send(SupervisorCommand::Shutdown).unwrap();
        supervisor.join().unwrap();
    }
}

#[cfg(not(windows))]
fn wait_for_tablet_mapping(receiver: &mut FakeReceiver) -> u16 {
    use eternal_wire::v2::control::{HOSTCAP_AUDIO, HOSTCAP_POINTER, HOSTCAP_TABLET};
    assert_ne!(receiver.host_caps & HOSTCAP_TABLET, 0);
    assert_eq!(receiver.host_caps & (HOSTCAP_AUDIO | HOSTCAP_POINTER), 0);
    assert_eq!(receiver.hello_ack.stream_config.fps, 0);
    let mut datagram = [0; 2048];
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(Instant::now() < deadline, "no tablet mapping");
        receiver.maybe_report(0, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        match parse_control(&datagram[..len])
            .expect("unexpected media in tablet mode")
            .1
        {
            // The receiver retries HELLO every 250 ms until the first reply.
            // A delayed duplicate must match that reply, including the session,
            // tablet capabilities and zero frame rate.
            ControlMessage::HelloAck(ack) => {
                assert!(
                    ack == receiver.hello_ack,
                    "tablet HELLO_ACK changed on retry"
                );
            }
            ControlMessage::Pong(_) => (),
            ControlMessage::Heartbeat(h) => {
                let c = h.stream_config;
                assert_eq!((c.fps, c.bitrate_bps), (0, 0));
                if (u32::from(c.width), u32::from(c.height)) == (SYNTH_W, SYNTH_H) {
                    return c.stream_epoch as u16;
                }
            }
            message => panic!("unexpected tablet packet: {message:?}"),
        }
    }
}

#[cfg(not(windows))]
fn wait_for_first_picture(receiver: &mut FakeReceiver) {
    // Wait for one completed frame: capture is then certainly up, which means
    // the capture geometry the relay maps through has been published.
    let deadline = Instant::now() + DEADLINE;
    let mut reassembler = Reassembler::new();
    let mut datagram = [0u8; 2048];
    let mut highest_seq = 0u32;
    'media: loop {
        assert!(Instant::now() < deadline, "no media before input phase");
        receiver.maybe_report(highest_seq, 0);
        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        if let Classified::Media { .. } = classify(&datagram[..len]) {
            let (header, payload) = MediaHeader::decode(&datagram[..len]).unwrap();
            highest_seq = highest_seq.max(header.frame_seq);
            if let AddOutcome::Completed(_) = reassembler.add_fragment(
                header.frame_seq,
                header.frag_index,
                header.frag_count,
                header.stream_epoch,
                payload,
                Instant::now(),
            ) {
                break 'media;
            }
        }
    }
}

#[cfg(not(windows))]
fn scroll_keys_and_middle_button_follow(
    recorded: &[eternal_host::input::Injection],
    (x0, y0): (u16, u16),
) {
    use eternal_host::input::Injection;
    // Scroll: pointer placed at ~center, then a wheel tick down.
    let Injection::MoveAbs { x, y } = recorded[5] else {
        panic!("expected scroll pointer move, got {:?}", recorded[5]);
    };
    assert!((i32::from(x) - 32_768).unsigned_abs() < 300, "scroll x {x}");
    assert!((i32::from(y) - 32_768).unsigned_abs() < 300, "scroll y {y}");
    assert_eq!(recorded[6], Injection::Wheel { delta: -120 });
    assert_eq!(
        &recorded[7..],
        &[
            Injection::KeyDown {
                scan: 0x4d,
                extended: true
            },
            Injection::KeyUp {
                scan: 0x4d,
                extended: true
            },
            Injection::Unicode(72),
            Injection::MoveAbs { x: x0, y: y0 },
            Injection::MoveAbs { x: x0, y: y0 },
            Injection::MiddleDown { x: x0, y: y0 },
            Injection::MoveAbs { x: x0, y: y0 },
            Injection::MiddleUp { x: x0, y: y0 },
        ]
    );
    assert_eq!(recorded.len(), 15, "no extra injections: {recorded:?}");
}

#[cfg(not(windows))]
fn input_relay(tablet: bool) {
    use eternal_host::input::{
        desktop_pixel_to_abs, recorder, Injection, VirtualScreen, KIND_HOVER, KIND_KEY,
        KIND_MOUSE_ABS, KIND_SCROLL, KIND_TEXT, KIND_TOUCH,
    };
    use eternal_wire::v2::control::{InputEvent, FEATURE_WANTS_INPUT};
    use std::sync::atomic::Ordering;
    // Off Windows the synthetic output is the whole virtual screen. Absolute
    // coordinates aim at pixel centres.
    let screen = VirtualScreen {
        left: 0,
        top: 0,
        width: SYNTH_W,
        height: SYNTH_H,
    };
    let (x0, y0) = desktop_pixel_to_abs(0, 0, screen);
    let (x1, y1) = desktop_pixel_to_abs(SYNTH_W as i32 - 1, SYNTH_H as i32 - 1, screen);

    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    if tablet {
        // Other tests in this process have already run video supervisors.
        // A fresh process starts with empty capture and encoding counters.
        *eternal_host::stats::PIPELINE_STATS.lock() = Default::default();
        std::env::set_var("ETERNAL_AUDIO", "synthetic");
        shared.audio_enabled.store(true, Ordering::SeqCst);
        shared.tablet_requested.store(true, Ordering::SeqCst);
    }
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();

    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            gpu_info,
            supervisor_tx_clone,
            supervisor_rx,
        );
    });

    let features = if tablet {
        use eternal_wire::v2::control::{
            FEATURE_DRAWS_POINTER, FEATURE_TABLET, FEATURE_WANTS_AUDIO,
        };
        FEATURE_WANTS_INPUT | FEATURE_TABLET | FEATURE_WANTS_AUDIO | FEATURE_DRAWS_POINTER
    } else {
        FEATURE_WANTS_INPUT
    };
    let mut receiver = FakeReceiver::connect_with_caps(listen_port, features);
    let mapping = if tablet {
        wait_for_tablet_mapping(&mut receiver)
    } else {
        wait_for_first_picture(&mut receiver);
        0
    };

    let _ = recorder::take(); // start the assertion window clean

    let base = InputEvent {
        input_ver: 1,
        // A finger on a tablet is an absolute mouse.
        kind: if tablet { KIND_MOUSE_ABS } else { KIND_TOUCH },
        phase: 0, // began
        buttons: 1,
        event_id: 1,
        x_norm: 0,
        y_norm: 0,
        pressure_x1000: 0,
        scroll_dx: 0,
        scroll_dy: 0,
        // A tablet's events name their mapping and number their contacts.
        keycode: mapping,
        modifiers: u8::from(tablet),
        client_time_us: 0,
        tilt_x: 0,
        tilt_y: 0,
    };

    // Tap the top-left corner: began ×2 (edge redundancy), ended ×2.
    receiver.send(&ControlMessage::InputEvent(base));
    receiver.send(&ControlMessage::InputEvent(base));
    let ended = InputEvent {
        phase: 2,
        event_id: 2,
        ..base
    };
    receiver.send(&ControlMessage::InputEvent(ended));
    receiver.send(&ControlMessage::InputEvent(ended));
    // Drag to the bottom-right corner (a move), then a two-finger scroll up.
    receiver.send(&ControlMessage::InputEvent(InputEvent {
        phase: 1,
        event_id: 3,
        modifiers: 2 * u8::from(tablet),
        x_norm: 65_535,
        y_norm: 65_535,
        ..base
    }));
    receiver.send(&ControlMessage::InputEvent(InputEvent {
        kind: KIND_SCROLL,
        phase: 1,
        event_id: 4,
        x_norm: 32_768,
        y_norm: 32_768,
        buttons: 0,
        scroll_dy: -40,
        ..base
    }));

    for (event_id, kind, phase, keycode, buttons) in [
        (5, KIND_KEY, 0, 0x4f, 0),
        (6, KIND_KEY, 2, 0x4f, 0),
        (7, KIND_TEXT, 0, 72, 0),
        (8, KIND_HOVER, 1, 0, 0),
        (9, KIND_MOUSE_ABS, 0, 0, 4),
        (10, KIND_MOUSE_ABS, 2, 0, 4),
    ] {
        let event = InputEvent {
            event_id,
            kind,
            phase,
            keycode: if kind == KIND_HOVER { mapping } else { keycode },
            buttons,
            ..base
        };
        receiver.send(&ControlMessage::InputEvent(event));
        if phase != 1 {
            receiver.send(&ControlMessage::InputEvent(event));
        }
    }

    // Give the loopback datagrams a moment to be routed and injected. The
    // final middle-button release brings the count to 15, or a tablet's
    // hover to 6; a short settle catches any wrongly-injected duplicate.
    let expected = if tablet { 6 } else { 15 };
    let inject_deadline = Instant::now() + Duration::from_secs(5);
    while recorder::peek().len() < expected && Instant::now() < inject_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(150));
    let recorded = recorder::take();
    assert!(
        recorded.len() >= expected,
        "expected {expected} injections within 5s, got {recorded:?}"
    );

    // Tap at (0,0): move + left down, then move + left up — exactly once
    // despite each edge arriving twice.
    assert_eq!(
        &recorded[..4],
        &[
            Injection::MoveAbs { x: x0, y: y0 },
            Injection::LeftDown { x: x0, y: y0 },
            Injection::MoveAbs { x: x0, y: y0 },
            Injection::LeftUp { x: x0, y: y0 },
        ],
        "tap must inject exactly one click (recorded: {recorded:?})"
    );
    // Drag to the far corner maps to the last pixel's centre.
    assert_eq!(recorded[4], Injection::MoveAbs { x: x1, y: y1 });
    if tablet {
        // No scroll, keys, text or middle button: only the hover is left.
        assert_eq!(recorded[5..], [Injection::MoveAbs { x: x0, y: y0 }]);
    } else {
        scroll_keys_and_middle_button_follow(&recorded, (x0, y0));
    }

    // The same authenticated transport must carry a pressure-sensitive pen,
    // with no extra mouse press or replayed sample after the pen lifts.
    use eternal_host::input::{PenPhase, PenSample, KIND_PENCIL};
    let pen = InputEvent {
        input_ver: 2,
        kind: KIND_PENCIL,
        event_id: 11,
        modifiers: 3 * u8::from(tablet),
        pressure_x1000: 250,
        tilt_x: -40,
        tilt_y: 30,
        ..base
    };
    receiver.send(&ControlMessage::InputEvent(pen));
    receiver.send(&ControlMessage::InputEvent(pen));
    let moved = InputEvent {
        event_id: 12,
        phase: 1,
        pressure_x1000: 1000,
        ..pen
    };
    receiver.send(&ControlMessage::InputEvent(moved));
    receiver.send(&ControlMessage::InputEvent(InputEvent {
        event_id: 13,
        phase: 2,
        ..moved
    }));
    receiver.send(&ControlMessage::InputEvent(moved));
    let deadline = Instant::now() + Duration::from_secs(5);
    while recorder::peek().len() < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    let sample = PenSample {
        phase: PenPhase::Down,
        x: 0,
        y: 0,
        x_norm: 0,
        y_norm: 0,
        pressure: 256,
        tilt_x: -40,
        tilt_y: 30,
    };
    assert_eq!(
        recorder::take(),
        vec![
            Injection::Pen(sample),
            Injection::Pen(PenSample {
                phase: PenPhase::Move,
                pressure: 1024,
                ..sample
            }),
            Injection::Pen(PenSample {
                phase: PenPhase::Up,
                pressure: 0,
                ..sample
            })
        ]
    );

    if tablet {
        // Keep receiving through a second heartbeat after input. No capture,
        // audio, cursor images or encoder should have started with the stroke.
        wait_for_tablet_mapping(&mut receiver);
        {
            let stats = eternal_host::stats::PIPELINE_STATS.lock();
            assert_eq!(
                (stats.capture_frame_count, stats.encode_frame_count),
                (0, 0)
            );
        }
        // A change back to Mirror must not start video for the tablet's
        // session. That iPad first gets a goodbye, then reconnects.
        shared.tablet_requested.store(false, Ordering::SeqCst);
        supervisor_tx.send(SupervisorCommand::RestartIfOn).unwrap();
        let deadline = Instant::now() + DEADLINE;
        let mut buf = [0; 2048];
        loop {
            assert!(
                Instant::now() < deadline,
                "no goodbye on leaving tablet mode"
            );
            let Ok((len, _)) = receiver.socket.recv_from(&mut buf) else {
                continue;
            };
            let (header, message) = parse_control(&buf[..len]).expect("media before reconnect");
            if let ControlMessage::Bye(reason) = message {
                assert_eq!(header.session_id, receiver.session_id);
                assert_eq!(reason, ByeReason::Error);
                break;
            }
        }
        let mut mirror =
            FakeReceiver::connect_as(listen_port, CAP_DECODE_H264, features, 0, 0xE2E0_0002);
        assert_ne!(mirror.session_id, receiver.session_id);
        assert_eq!(
            mirror.host_caps & eternal_wire::v2::control::HOSTCAP_TABLET,
            0
        );
        wait_for_first_picture(&mut mirror);
    }
    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

/// A screen with an odd size streams at the even size below it: libx264
/// refused 1680x945 and the pipeline gave up after six restarts. The iPad
/// is told the size it decodes, the picture is intact, and a touch on its
/// last pixel lands there while its far edge reaches the row and column left
/// out. Off Windows only: the input recorder stands in for real injection.
#[cfg(not(windows))]
#[test]
fn an_odd_screen_streams_cropped_and_input_still_reaches_its_edge() {
    use eternal_host::input::{
        desktop_pixel_to_abs, recorder, Injection, VirtualScreen, KIND_TOUCH,
    };
    use eternal_wire::v2::control::{InputEvent, FEATURE_WANTS_INPUT};
    const ODD_W: u32 = SYNTH_W + 1;
    const ODD_H: u32 = SYNTH_H + 1;

    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{ODD_W}x{ODD_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();

    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            gpu_info,
            supervisor_tx_clone,
            supervisor_rx,
        );
    });

    let mut receiver = FakeReceiver::connect_with_caps(listen_port, FEATURE_WANTS_INPUT);
    let deadline = Instant::now() + DEADLINE;
    let mut reassembler = Reassembler::new();
    let mut decoder = H264TestDecoder::new();
    let mut datagram = [0u8; 2048];
    let mut decoded_counters: Vec<u64> = Vec::new();
    let mut heartbeats_seen = 0u32;
    let mut highest_seq = 0u32;
    while decoded_counters.len() < WANT_DECODED_FRAMES || heartbeats_seen == 0 {
        assert!(
            Instant::now() < deadline,
            "timed out: {} decoded frames, heartbeats={heartbeats_seen}",
            decoded_counters.len()
        );
        receiver.maybe_report(highest_seq, decoded_counters.len() as u32);
        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        let bytes = &datagram[..len];
        match classify(bytes) {
            Classified::Control(_) => {
                // Heartbeats before the first capture carry no size.
                if let Ok((_, ControlMessage::Heartbeat(hb))) = parse_control(bytes) {
                    let size = (hb.stream_config.width, hb.stream_config.height);
                    if size != (0, 0) {
                        heartbeats_seen += 1;
                        assert_eq!(size, (SYNTH_W as u16, SYNTH_H as u16));
                    }
                }
            }
            Classified::Media { .. } => {
                let (header, payload) = MediaHeader::decode(bytes).expect("valid media datagram");
                highest_seq = highest_seq.max(header.frame_seq);
                let AddOutcome::Completed(frame_bytes) = reassembler.add_fragment(
                    header.frame_seq,
                    header.frag_index,
                    header.frag_count,
                    header.stream_epoch,
                    payload,
                    Instant::now(),
                ) else {
                    continue;
                };
                let counters = decoder.decode(&frame_bytes);
                if !counters.is_empty() {
                    assert_eq!(decoder.size, (SYNTH_W, SYNTH_H));
                }
                decoded_counters.extend(counters);
            }
            _ => {}
        }
    }
    // Real pictures: the counter in the top-left corner reads back and rises.
    for pair in decoded_counters.windows(2) {
        assert!(pair[1] > pair[0], "decoded counters must rise: {pair:?}");
    }

    let _ = recorder::take();
    let screen = VirtualScreen {
        left: 0,
        top: 0,
        width: ODD_W,
        height: ODD_H,
    };
    // TouchRelay.swift: the touch's fraction of the 640x360 picture.
    let centre = |pixel: u32, pixels: u32| {
        ((f64::from(pixel) + 0.5) / f64::from(pixels) * 65_535.0).round() as u16
    };
    let tap = InputEvent {
        input_ver: 1,
        kind: KIND_TOUCH,
        phase: 0,
        buttons: 1,
        event_id: 1,
        x_norm: centre(SYNTH_W - 1, SYNTH_W),
        y_norm: centre(SYNTH_H - 1, SYNTH_H),
        pressure_x1000: 0,
        scroll_dx: 0,
        scroll_dy: 0,
        keycode: 0,
        modifiers: 0,
        client_time_us: 0,
        tilt_x: 0,
        tilt_y: 0,
    };
    for event in [
        tap,
        InputEvent {
            phase: 1,
            event_id: 2,
            x_norm: 65_535,
            y_norm: 65_535,
            ..tap
        },
        InputEvent {
            phase: 2,
            event_id: 3,
            x_norm: 65_535,
            y_norm: 65_535,
            ..tap
        },
    ] {
        receiver.send(&ControlMessage::InputEvent(event));
    }
    let inject_deadline = Instant::now() + Duration::from_secs(5);
    while recorder::peek().len() < 5 && Instant::now() < inject_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(150));
    let (lx, ly) = desktop_pixel_to_abs(SYNTH_W as i32 - 1, SYNTH_H as i32 - 1, screen);
    let (ex, ey) = desktop_pixel_to_abs(ODD_W as i32 - 1, ODD_H as i32 - 1, screen);
    assert_eq!(
        recorder::take(),
        [
            Injection::MoveAbs { x: lx, y: ly },
            Injection::LeftDown { x: lx, y: ly },
            Injection::MoveAbs { x: ex, y: ey },
            Injection::MoveAbs { x: ex, y: ey },
            Injection::LeftUp { x: ex, y: ey },
        ]
    );

    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

/// An encoder crash mid-stream must be contained by the supervisor: automatic
/// restart with backoff, a fresh stream epoch, and the SAME session resuming
/// (the client never re-handshakes; its assembler resets on the epoch bump).
#[test]
fn encoder_crash_auto_restarts_and_stream_recovers() {
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();

    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::remove_var("ETERNAL_DROP");
    std::env::set_var("ETERNAL_FAULT_ENCODER_AFTER", "45");

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let gpu_info = GpuInfo::software_fallback();

    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor_shared = shared.clone();
    let supervisor_tx_clone = supervisor_tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(
            listen_port,
            supervisor_shared,
            gpu_info,
            supervisor_tx_clone,
            supervisor_rx,
        );
    });

    let mut receiver = FakeReceiver::connect(listen_port);
    let original_session = receiver.session_id;

    let deadline = Instant::now() + DEADLINE;
    let mut reassembler = Reassembler::new();
    let mut decoder = H264TestDecoder::new();
    let mut datagram = [0u8; 2048];

    let mut epochs_seen: Vec<u32> = Vec::new();
    let mut decoded_first_epoch = 0usize;
    let mut decoded_second_epoch = 0usize;
    // The picture freezes from the first epoch's last datagram to the
    // second epoch's first.
    let mut last_first_epoch: Option<Instant> = None;
    let mut recovery_gap = Duration::ZERO;
    let mut highest_seq = 0u32;
    let origin = Instant::now();

    while decoded_second_epoch < 30 {
        assert!(
            Instant::now() < deadline,
            "timed out: epochs={epochs_seen:?}, first={decoded_first_epoch}, \
             second={decoded_second_epoch}"
        );
        receiver.maybe_report(
            highest_seq,
            (decoded_first_epoch + decoded_second_epoch) as u32,
        );

        let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
            continue;
        };
        let bytes = &datagram[..len];
        let Classified::Media { .. } = classify(bytes) else {
            continue;
        };
        let Ok((header, payload)) = MediaHeader::decode(bytes) else {
            continue;
        };
        assert_eq!(
            header.session_id, original_session,
            "the session must survive the pipeline restart — no re-handshake"
        );
        highest_seq = highest_seq.max(header.frame_seq);
        if !epochs_seen.contains(&header.stream_epoch) {
            epochs_seen.push(header.stream_epoch);
            if epochs_seen.len() == 2 {
                if let Some(last) = last_first_epoch {
                    recovery_gap = last.elapsed();
                }
            }
        }
        if header.stream_epoch == epochs_seen[0] {
            last_first_epoch = Some(Instant::now());
        }

        if let AddOutcome::Completed(frame_bytes) = reassembler.add_fragment(
            header.frame_seq,
            header.frag_index,
            header.frag_count,
            header.stream_epoch,
            payload,
            stream_time(origin, &header),
        ) {
            let frames = decoder.decode(&frame_bytes).len();
            if header.stream_epoch == epochs_seen[0] {
                decoded_first_epoch += frames;
            } else {
                decoded_second_epoch += frames;
            }
        }
    }

    assert!(
        decoded_first_epoch >= 20,
        "should stream normally before the injected crash (got {decoded_first_epoch})"
    );
    assert_eq!(epochs_seen.len(), 2, "exactly one restart expected");
    assert!(
        epochs_seen[1] > epochs_seen[0],
        "the new generation must carry a higher stream epoch"
    );
    assert!(
        recovery_gap < Duration::from_secs(5),
        "recovery took {recovery_gap:?} — the backoff restart should be ~0.5-2s"
    );

    std::env::remove_var("ETERNAL_FAULT_ENCODER_AFTER");
    shared.stop();
    supervisor_tx
        .send(SupervisorCommand::Shutdown)
        .expect("send shutdown");
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

#[test]
fn pairing_flow_end_to_end() {
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    for name in [
        "ETERNAL_DROP",
        "ETERNAL_REORDER",
        "ETERNAL_JITTER_MS",
        "ETERNAL_FAULT_ENCODER_AFTER",
    ] {
        std::env::remove_var(name);
    }
    let (port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    assert!(
        shared.pairing.lock().required,
        "production defaults must require pairing"
    );
    *shared.encoder_override.lock() = Some("libx264".into());
    let (tx, rx) = mpsc::channel();
    let host_shared = shared.clone();
    let host_tx = tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(port, host_shared, GpuInfo::software_fallback(), host_tx, rx);
    });
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        // As FakeReceiver's. Windows' default is 64 KiB, less than a
        // keyframe here: one that arrives while this thread decodes can
        // lose fragments, and later frames then decode without their
        // reference, with wrong counters.
        let _ = socket2::SockRef::from(&socket).set_recv_buffer_size(4 * 1024 * 1024);
        let host = format!("127.0.0.1:{port}");
        let mut hello = Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: socket.local_addr().unwrap().port(),
            decoder_caps: CAP_DECODE_H264,
            feature_caps: 0,
            screen_px_w: 640,
            screen_px_h: 360,
            screen_pt_w: 640,
            screen_pt_h: 360,
            refresh_hz: 60,
            device_name: "Pairing test iPad".into(),
            device_id: 17,
            preferred_fps: 60,
            auth_token: [0; 16],
            pairing_code: 0,
        };
        // The deadline is only a backstop: the first exchange also waits for
        // the host to start, which a loaded machine can make slow.
        let exchange = |hello: &Hello2| -> HelloAck {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut last_send = Instant::now() - Duration::from_secs(1);
            let mut buffer = [0; 2048];
            loop {
                assert!(Instant::now() < deadline, "pairing handshake timed out");
                if last_send.elapsed() >= Duration::from_millis(250) {
                    socket
                        .send_to(
                            &encode_control(0, 1, &ControlMessage::Hello2(hello.clone())),
                            &host,
                        )
                        .unwrap();
                    last_send = Instant::now();
                }
                let Ok((len, _)) = socket.recv_from(&mut buffer) else {
                    continue;
                };
                if let Ok((_, ControlMessage::HelloAck(ack))) = parse_control(&buffer[..len]) {
                    if ack.client_nonce == hello.client_nonce {
                        return ack;
                    }
                }
            }
        };
        let denied = exchange(&hello);
        assert_eq!(denied.status, HelloStatus::Unauthorized);
        assert_eq!(denied.auth_token, [0; 16]);
        assert!(!shared.client_connected());
        for _ in 0..8 {
            let retry = exchange(&hello);
            assert_eq!(retry.status, HelloStatus::Unauthorized);
            assert_eq!(retry.auth_token, [0; 16]);
        }
        hello.client_nonce += 1;
        hello.pairing_code = shared.pairing.lock().code();
        let paired = exchange(&hello);
        assert_eq!(paired.status, HelloStatus::Ok);
        assert_ne!(paired.auth_token, [0; 16]);
        assert_ne!(hello.pairing_code, shared.pairing.lock().code());
        assert_eq!(
            exchange(&hello),
            paired,
            "lost ACK retry must succeed after code rotation"
        );
        let mut receiver = FakeReceiver {
            socket: socket.try_clone().unwrap(),
            host: format!("127.0.0.1:{port}"),
            session_id: paired.session_id,
            msg_seq: 1,
            last_report: Instant::now(),
            host_caps: paired.host_caps,
            hello_ack: paired.clone(),
        };
        let mut assembler = Reassembler::new();
        let origin = Instant::now();
        let mut decoder = H264TestDecoder::new();
        let mut frames = Vec::new();
        // Each whole frame's epoch and number and the counters decoded from it.
        let mut decoded = Vec::new();
        let mut buffer = [0; 2048];
        let deadline = Instant::now() + Duration::from_secs(60);
        while frames.len() < 20 {
            assert!(Instant::now() < deadline, "paired stream did not decode");
            receiver.maybe_report(0, frames.len() as u32);
            let Ok((len, _)) = socket.recv_from(&mut buffer) else {
                continue;
            };
            let Ok((header, payload)) = MediaHeader::decode(&buffer[..len]) else {
                continue;
            };
            assert_eq!(header.session_id, paired.session_id);
            if let AddOutcome::Completed(bytes) = assembler.add_fragment(
                header.frame_seq,
                header.frag_index,
                header.frag_count,
                header.stream_epoch,
                payload,
                stream_time(origin, &header),
            ) {
                let counters = decoder.decode(&bytes);
                frames.extend(
                    counters
                        .iter()
                        .map(|&counter| (header.stream_epoch, counter)),
                );
                decoded.push((header.stream_epoch, header.frame_seq, counters));
            }
        }
        assert!(
            rising_within_epochs(&frames),
            "decoded counters out of order: {decoded:?}"
        );
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
        // Reports keep the session from expiring meanwhile; the deadline is
        // only a backstop.
        let deadline = Instant::now() + Duration::from_secs(30);
        while shared.client_connected() {
            assert!(Instant::now() < deadline, "BYE did not end pairing session");
            receiver.maybe_report(0, frames.len() as u32);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            shared.session.lock().last_end(),
            Some((
                paired.session_id,
                EndReason::Goodbye(ByeReason::UserDisconnect)
            )),
            "the BYE must end the session"
        );
        hello.client_nonce += 1;
        hello.pairing_code = 0;
        hello.auth_token = paired.auth_token;
        let reconnected = exchange(&hello);
        assert_eq!(reconnected.status, HelloStatus::Ok);
        assert_ne!(reconnected.session_id, paired.session_id);
        // Reports keep the session from expiring meanwhile, here from their
        // own thread, so they go on through the revoked handshake.
        let keepalive = {
            let socket = socket.try_clone().unwrap();
            let host = host.clone();
            let shared = shared.clone();
            let session_id = reconnected.session_id;
            std::thread::spawn(move || {
                let mut msg_seq = 1;
                while shared.client_connected() {
                    msg_seq += 1;
                    let report = ControlMessage::ReceiverReport(ReceiverReport::default());
                    socket
                        .send_to(&encode_control(session_id, msg_seq, &report), &host)
                        .unwrap();
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
        };
        shared.pairing.lock().regenerate_token().unwrap();
        hello.client_nonce += 1;
        let revoked = exchange(&hello);
        assert_eq!(revoked.status, HelloStatus::Unauthorized);
        assert_eq!(revoked.auth_token, [0; 16]);
        let deadline = Instant::now() + Duration::from_secs(30);
        while shared.client_connected() {
            assert!(
                Instant::now() < deadline,
                "token reset did not revoke session"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        keepalive.join().unwrap();
        assert_eq!(
            shared.session.lock().last_end(),
            Some((reconnected.session_id, EndReason::Revoked)),
            "the token reset must end the session"
        );
    }));
    shared.stop();
    tx.send(SupervisorCommand::Shutdown).unwrap();
    supervisor.join().unwrap();
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn preferred_fps_caps_the_host() {
    use std::sync::atomic::Ordering;
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", "640x360");
    for name in [
        "ETERNAL_DROP",
        "ETERNAL_REORDER",
        "ETERNAL_JITTER_MS",
        "ETERNAL_FAULT_ENCODER_AFTER",
    ] {
        std::env::remove_var(name);
    }
    let (port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    shared.target_fps.store(120, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    let host_shared = shared.clone();
    let host_tx = tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(port, host_shared, GpuInfo::software_fallback(), host_tx, rx);
    });
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut receiver = FakeReceiver::connect_preferred(port, CAP_DECODE_H264, 0, 30);
        assert_eq!(receiver.hello_ack.stream_config.fps, 30);
        let mut assembler = Reassembler::new();
        let origin = Instant::now();
        let mut decoder = H264TestDecoder::new();
        let mut frames = Vec::new();
        let mut buffer = [0; 2048];
        let mut heartbeat_seen = false;
        // A backstop: at load ~700, libx264 made only 4 frames a second.
        let deadline = Instant::now() + Duration::from_secs(60);
        while frames.len() < 45 || !heartbeat_seen {
            assert!(Instant::now() < deadline, "capped stream must still decode");
            receiver.maybe_report(0, frames.len() as u32);
            let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
                continue;
            };
            if let Ok((_, ControlMessage::Heartbeat(heartbeat))) = parse_control(&buffer[..len]) {
                assert_eq!(heartbeat.stream_config.fps, 30);
                heartbeat_seen = true;
            }
            let Ok((header, payload)) = MediaHeader::decode(&buffer[..len]) else {
                continue;
            };
            if let AddOutcome::Completed(bytes) = assembler.add_fragment(
                header.frame_seq,
                header.frag_index,
                header.frag_count,
                header.stream_epoch,
                payload,
                stream_time(origin, &header),
            ) {
                let counters = decoder.decode(&bytes);
                frames.extend(
                    counters
                        .iter()
                        .map(|&counter| (header.stream_epoch, counter)),
                );
            }
        }
        assert!(
            rising_within_epochs(&frames),
            "decoded counters out of order: {frames:?}"
        );
        assert_eq!(shared.effective_fps(), 30);
        assert_eq!(shared.target_fps.load(Ordering::SeqCst), 120);
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
        // Reports keep the session from expiring meanwhile; the deadline is
        // only a backstop.
        let deadline = Instant::now() + Duration::from_secs(30);
        while shared.client_preferred_fps.load(Ordering::SeqCst) != 0 {
            assert!(
                Instant::now() < deadline,
                "disconnect must release the client cap"
            );
            receiver.maybe_report(0, frames.len() as u32);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            shared.session.lock().last_end(),
            Some((
                receiver.session_id,
                EndReason::Goodbye(ByeReason::UserDisconnect)
            )),
            "the BYE must release the cap"
        );
        assert_eq!(shared.effective_fps(), 120);
        shared.target_fps.store(30, Ordering::SeqCst);
        let mut receiver = FakeReceiver::connect_preferred(port, CAP_DECODE_H264, 0, 120);
        assert_eq!(receiver.hello_ack.stream_config.fps, 30);
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    }));
    shared.stop();
    tx.send(SupervisorCommand::Shutdown).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("bounded shutdown");
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

/// Smoother with a source that has only 60 pictures a second: the iPad hears
/// 60, as with Automatic. libx264 follows them, so its session stays at 120.
#[test]
fn smoother_plans_for_the_pictures_that_come() {
    only_60_of_120_pictures_come(false, 120, None);
}

/// libx265 doesn't follow them: it opens again for 60.
#[test]
fn smoother_rests_with_an_encoder_that_does_not_follow() {
    use eternal_host::picture::Instead;
    ffmpeg_next::init().unwrap();
    if ffmpeg_next::encoder::find_by_name("libx265").is_none() {
        eprintln!("libx265 not present in this FFmpeg build, skipping");
        return;
    }
    only_60_of_120_pictures_come(true, 60, Some(Instead::FewPictures));
}

fn only_60_of_120_pictures_come(
    hevc: bool,
    plans: u32,
    instead: Option<eternal_host::picture::Instead>,
) {
    use eternal_host::picture::Picture;
    use eternal_wire::v2::control::CAP_DECODE_HEVC;
    use std::sync::atomic::Ordering;
    let _env = test_env();
    init_test_tracing();
    ffmpeg_next::init().unwrap();
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_SIZE", "640x360");
    std::env::set_var("ETERNAL_SYNTH_HZ", "60");
    let (port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".into());
    shared.hevc_enabled.store(hevc, Ordering::SeqCst);
    shared.target_fps.store(120, Ordering::SeqCst);
    shared.picture.lock().choose(Some(Picture::Smoother));
    let (tx, rx) = mpsc::channel();
    let host_shared = shared.clone();
    let host_tx = tx.clone();
    let supervisor = std::thread::spawn(move || {
        eternal_host::supervisor::run(port, host_shared, GpuInfo::software_fallback(), host_tx, rx);
    });
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let caps = CAP_DECODE_H264 | if hevc { CAP_DECODE_HEVC } else { 0 };
        let mut receiver = FakeReceiver::connect_preferred(port, caps, 0, 120);
        assert_eq!(receiver.hello_ack.stream_config.fps, 120);
        let mut buffer = [0; 2048];
        let mut told = 120;
        let mut frames = 0;
        let deadline = Instant::now() + DEADLINE;
        while told != 60 {
            assert!(Instant::now() < deadline, "still told {told}");
            receiver.maybe_report(frames, frames);
            let Ok((len, _)) = receiver.socket.recv_from(&mut buffer) else {
                continue;
            };
            if let Ok((_, ControlMessage::Heartbeat(heartbeat))) = parse_control(&buffer[..len]) {
                told = heartbeat.stream_config.fps;
            } else if let Ok((header, _)) = MediaHeader::decode(&buffer[..len]) {
                frames = header.frame_seq;
            }
        }
        assert_eq!(shared.effective_fps(), plans);
        assert_eq!(shared.picture.lock().instead(), instead);
    }));
    shared.stop();
    tx.send(SupervisorCommand::Shutdown).unwrap();
    supervisor.join().expect("the host stops");
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

/// A live client that decodes nothing must keep its session for as long as it
/// sends reports, or (while typing) only keyboard events, and must expire
/// about LIVENESS_TIMEOUT after it really goes silent. CI's keyboard scenario
/// for PR #66 logged "Client liveness expired" during the test; this checks
/// the host side of that with the real supervisor and transport.
#[test]
fn quiet_clients_keep_their_session_until_they_go_silent() {
    use eternal_host::transport::session::LIVENESS_TIMEOUT;

    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor = {
        let (shared, tx) = (shared.clone(), supervisor_tx.clone());
        std::thread::spawn(move || {
            eternal_host::supervisor::run(
                listen_port,
                shared,
                GpuInfo::software_fallback(),
                tx,
                supervisor_rx,
            )
        })
    };

    #[cfg(not(windows))]
    let mut receiver = FakeReceiver::connect_with_caps(
        listen_port,
        eternal_wire::v2::control::FEATURE_WANTS_INPUT,
    );
    #[cfg(windows)]
    let mut receiver = FakeReceiver::connect(listen_port);
    let session = receiver.session_id;
    let mut datagram = [0u8; 2048];
    // Read (and ignore) video until `until`, without decoding anything.
    let mut drain_until = |receiver: &FakeReceiver, until: Instant| {
        while Instant::now() < until {
            let _ = receiver.socket.recv_from(&mut datagram);
        }
    };
    let still_connected = |phase: &str| {
        assert!(
            shared.client_connected(),
            "{phase}: host dropped a live client"
        );
        assert_eq!(shared.session.lock().session_id(), Some(session), "{phase}");
    };

    // Reports only, as the iPad sends while its decoder is stalled.
    let phase_end = Instant::now() + LIVENESS_TIMEOUT * 3;
    let mut sent = 0;
    let mut last_message;
    loop {
        receiver.last_report = Instant::now() - Duration::from_secs(1);
        receiver.maybe_report(0, 0);
        last_message = Instant::now();
        sent += 1;
        drain_until(&receiver, Instant::now() + Duration::from_millis(500));
        still_connected("reports only");
        if Instant::now() >= phase_end {
            break;
        }
    }
    assert!(sent >= 12, "{sent} reports");

    // Keyboard events only, no reports.
    #[cfg(not(windows))]
    {
        use eternal_host::input::KIND_KEY;
        use eternal_wire::v2::control::InputEvent;
        let phase_end = Instant::now() + LIVENESS_TIMEOUT * 3;
        let mut event_id = 100;
        while Instant::now() < phase_end {
            for phase in [0, 2] {
                event_id += 1;
                receiver.send(&ControlMessage::InputEvent(InputEvent {
                    input_ver: 1,
                    kind: KIND_KEY,
                    phase,
                    buttons: 0,
                    event_id,
                    x_norm: 0,
                    y_norm: 0,
                    pressure_x1000: 0,
                    scroll_dx: 0,
                    scroll_dy: 0,
                    keycode: 0x04,
                    modifiers: 0,
                    client_time_us: 0,
                    tilt_x: 0,
                    tilt_y: 0,
                }));
            }
            last_message = Instant::now();
            drain_until(&receiver, Instant::now() + Duration::from_secs(1));
            still_connected("keyboard only");
        }
    }

    // Silence: the session ends one liveness window later, as in 0.3.1. It
    // never counted a frame, so the host has no picture to hold it for.
    while shared.client_connected() && last_message.elapsed() < LIVENESS_TIMEOUT * 2 {
        drain_until(&receiver, Instant::now() + Duration::from_millis(20));
    }
    let expired_after = last_message.elapsed();
    assert!(!shared.client_connected(), "a silent client must expire");
    assert!(
        matches!(
            shared.session.lock().last_end(),
            Some((_, EndReason::Liveness))
        ),
        "{:?}",
        shared.session.lock().last_end()
    );
    assert!(
        expired_after >= LIVENESS_TIMEOUT - Duration::from_millis(300),
        "expired early: {expired_after:?}"
    );
    eprintln!(
        "QUIET_CLIENT reports_sent={sent} expired_after_ms={}",
        expired_after.as_millis()
    );

    shared.stop();
    let _ = supervisor_tx.send(SupervisorCommand::Shutdown);
    let _ = supervisor.join();
}

/// #183: an iPad that draws the pointer gets it apart from the video. Over a
/// still picture the pointer moves every frame while the host sends only an
/// IDR and its idle keepalive; an older iPad on the same host gets a frame
/// for every move and no pointer messages, as before.
#[test]
fn the_pointer_moves_without_video_frames_for_an_ipad_that_draws_it() {
    use eternal_host::capture::synthetic::pointer_path;
    use eternal_wire::v2::control::{FEATURE_DRAWS_POINTER, HOSTCAP_POINTER, POINTER_VISIBLE};
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_POINTER", "1");
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }

    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor = {
        let shared = shared.clone();
        let tx = supervisor_tx.clone();
        std::thread::spawn(move || {
            eternal_host::supervisor::run(
                listen_port,
                shared,
                GpuInfo::software_fallback(),
                tx,
                supervisor_rx,
            );
        })
    };
    // Positions on the synthetic path, to check every state against.
    let path: std::collections::HashSet<(i32, i32)> = (0..20_000)
        .map(|step| pointer_path(step, SYNTH_W, SYNTH_H))
        .collect();
    const WINDOW: Duration = Duration::from_secs(3);

    for (feature_caps, nonce) in [(FEATURE_DRAWS_POINTER, 0xE2E0_0183u32), (0, 0xE2E0_0184)] {
        let draws = feature_caps != 0;
        let mut receiver =
            FakeReceiver::connect_as(listen_port, CAP_DECODE_H264, feature_caps, 60, nonce);
        assert_ne!(
            receiver.host_caps & HOSTCAP_POINTER,
            0,
            "this host sends the pointer"
        );
        let mut reassembler = Reassembler::new();
        let mut datagram = [0u8; 2048];
        let (mut frames, mut highest, mut states) = (0u32, 0u32, Vec::new());
        let mut shape: Option<(u32, Vec<u8>, usize)> = None;
        let mut held_shape = 0;
        let mut hidden_at_start = 0u32;
        let mut window_start: Option<Instant> = None;
        let deadline = Instant::now() + DEADLINE;
        while window_start.is_none_or(|at| at.elapsed() < WINDOW) {
            assert!(Instant::now() < deadline, "no first frame (draws={draws})");
            if receiver.last_report.elapsed() >= Duration::from_millis(400) {
                receiver.last_report = Instant::now();
                receiver.send(&ControlMessage::ReceiverReport(ReceiverReport {
                    highest_seq: highest,
                    frames_complete: frames,
                    pointer_shape_id: held_shape,
                    ..Default::default()
                }));
            }
            let Ok((len, _)) = receiver.socket.recv_from(&mut datagram) else {
                continue;
            };
            let bytes = &datagram[..len];
            match classify(bytes) {
                Classified::Media { .. } => {
                    let (header, payload) = MediaHeader::decode(bytes).unwrap();
                    highest = highest.max(header.frame_seq);
                    let done = reassembler.add_fragment(
                        header.frame_seq,
                        header.frag_index,
                        header.frag_count,
                        header.stream_epoch,
                        payload,
                        Instant::now(),
                    );
                    if matches!(done, AddOutcome::Completed(_)) {
                        // The window starts after the session's first frame,
                        // or, for an iPad that draws the pointer, its first
                        // shown position: until its report names the image,
                        // the pointer stays in the video.
                        if window_start.is_some() {
                            frames += 1;
                        } else if !draws {
                            window_start = Some(Instant::now());
                        }
                    }
                }
                Classified::Control(_) => match parse_control(bytes).map(|(_, m)| m) {
                    Ok(
                        message @ (ControlMessage::PointerState(_)
                        | ControlMessage::PointerShape(_)),
                    ) if !draws => {
                        panic!("an older iPad got a pointer message: {message:?}")
                    }
                    Ok(ControlMessage::PointerState(state))
                        if state.flags & POINTER_VISIBLE != 0 =>
                    {
                        assert!(held_shape != 0, "shown before the iPad held the image");
                        if window_start.is_some() {
                            states.push((state.x, state.y));
                        }
                        window_start.get_or_insert_with(Instant::now);
                    }
                    // Hidden only while the session starts: until the iPad's
                    // report names the image, the pointer stays in the video.
                    // The synthetic pointer never hides.
                    Ok(ControlMessage::PointerState(state)) => {
                        assert!(
                            window_start.is_none(),
                            "a hidden state after the pointer went apart: {state:?}"
                        );
                        hidden_at_start += 1;
                    }
                    Ok(ControlMessage::PointerShape(chunk)) => {
                        let (id, bytes, got) = shape.get_or_insert_with(|| {
                            (chunk.shape_id, vec![0; chunk.total_len as usize], 0)
                        });
                        if *id == chunk.shape_id && held_shape != chunk.shape_id {
                            let at = chunk.offset as usize;
                            bytes[at..at + chunk.data.len()].copy_from_slice(&chunk.data);
                            *got += chunk.data.len();
                            if *got >= bytes.len() {
                                held_shape = chunk.shape_id;
                                assert_eq!((chunk.width, chunk.height), (12, 19), "the arrow");
                            }
                        }
                    }
                    _ => {}
                },
                other => panic!("unexpected datagram from host: {other:?}"),
            }
        }
        let distinct: std::collections::HashSet<_> = states.iter().collect();
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        eprintln!(
            "draws={draws}: {frames} frames, {} pointer states ({} distinct) in {WINDOW:?}, \
             {hidden_at_start} hidden before {load}",
            states.len(),
            distinct.len()
        );
        if draws {
            assert_ne!(held_shape, 0, "the pointer image arrived whole");
            // 60 fps for 3 s is 180 moves; leave room for a loaded runner.
            assert!(
                distinct.len() >= 60,
                "{} distinct positions",
                distinct.len()
            );
            assert!(
                states.iter().all(|p| path.contains(p)),
                "states off the path"
            );
            // The 750 ms keepalive, and nothing for the moves.
            assert!(
                frames <= 6,
                "{frames} video frames while only the pointer moved"
            );
        } else {
            assert!(
                states.is_empty() && shape.is_none(),
                "an older iPad gets no pointer messages"
            );
            assert!(
                frames >= 60,
                "only {frames} frames: each move must be a frame"
            );
        }
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
        receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
        let gone = Instant::now() + Duration::from_secs(5);
        while shared.client_connected() {
            assert!(Instant::now() < gone, "the session did not end after BYE");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    shared.stop();
    supervisor_tx.send(SupervisorCommand::Shutdown).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}

/// Review r2: a HELLO2 that only claims `FEATURE_DRAWS_POINTER` must not get
/// pointer messages (an image can be hundreds of kilobytes) before it has
/// answered, as audio waits for it; the pointer stays in its video until
/// then. Once it answers, pointer messages start.
#[test]
fn pointer_messages_start_once_the_ipad_has_answered() {
    use eternal_wire::v2::control::FEATURE_DRAWS_POINTER;
    let _env = test_env();
    init_test_tracing();
    let _ = ffmpeg_next::init();
    std::env::set_var("ETERNAL_SYNTH_SIZE", format!("{SYNTH_W}x{SYNTH_H}"));
    std::env::set_var("ETERNAL_CAPTURE", "synthetic");
    std::env::set_var("ETERNAL_SYNTH_POINTER", "1");
    for name in ["ETERNAL_DROP", "ETERNAL_REORDER", "ETERNAL_JITTER_MS"] {
        std::env::remove_var(name);
    }
    let (listen_port, shared) = on_a_free_port(pipeline::DEFAULT_BITRATE_BPS);
    shared.pairing.lock().required = false;
    *shared.encoder_override.lock() = Some("libx264".to_string());
    let (supervisor_tx, supervisor_rx) = mpsc::channel();
    let supervisor = {
        let shared = shared.clone();
        let tx = supervisor_tx.clone();
        std::thread::spawn(move || {
            eternal_host::supervisor::run(
                listen_port,
                shared,
                GpuInfo::software_fallback(),
                tx,
                supervisor_rx,
            );
        })
    };

    // The handshake alone, no ping: nothing confirms it got its HELLO_ACK.
    let mut receiver = FakeReceiver::handshake(
        listen_port,
        CAP_DECODE_H264,
        FEATURE_DRAWS_POINTER,
        60,
        0xE2E0_0185,
        0,
    );
    let mut datagram = [0u8; 2048];
    let count = |receiver: &mut FakeReceiver, datagram: &mut [u8; 2048], for_: Duration| {
        let (mut pointer, mut media) = (0, 0);
        let until = Instant::now() + for_;
        while Instant::now() < until {
            let Ok((len, _)) = receiver.socket.recv_from(datagram) else {
                continue;
            };
            match classify(&datagram[..len]) {
                Classified::Media { .. } => media += 1,
                Classified::Control(_) => {
                    if matches!(
                        parse_control(&datagram[..len]).map(|(_, m)| m),
                        Ok(ControlMessage::PointerShape(_) | ControlMessage::PointerState(_))
                    ) {
                        pointer += 1;
                    }
                }
                _ => {}
            }
        }
        (pointer, media)
    };
    // Silent after its HELLO2: the pointer moves every frame meanwhile.
    let (pointer, media) = count(&mut receiver, &mut datagram, Duration::from_millis(1500));
    assert_eq!(pointer, 0, "pointer messages before the iPad answered");
    assert!(media > 0, "its first picture still came");
    assert!(
        !shared.client_draws_pointer(),
        "capture keeps the pointer in its video"
    );

    // Answered, without the image yet: messages start, and the pointer
    // stays in the video until a report names the image.
    receiver.send(&ControlMessage::ReceiverReport(ReceiverReport::default()));
    let (pointer, _) = count(&mut receiver, &mut datagram, Duration::from_millis(1500));
    assert!(pointer > 0, "no pointer messages after it answered");
    assert!(
        !shared.client_draws_pointer(),
        "not before it holds the image"
    );
    let shape_id = shared.pointer.latest().0.unwrap().id;
    receiver.send(&ControlMessage::ReceiverReport(ReceiverReport {
        pointer_shape_id: shape_id,
        ..Default::default()
    }));
    let (pointer, _) = count(&mut receiver, &mut datagram, Duration::from_millis(1500));
    assert!(
        pointer > 10,
        "only {pointer} pointer messages once it held the image"
    );
    assert!(shared.client_draws_pointer());

    receiver.send(&ControlMessage::Bye(ByeReason::UserDisconnect));
    shared.stop();
    supervisor_tx.send(SupervisorCommand::Shutdown).unwrap();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = supervisor.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("supervisor must shut down within 5s");
}
