pub mod abr;
pub mod apple_usb;
mod audio;
#[cfg(feature = "browser-viewer")]
pub mod browser;
#[cfg(test)]
pub(crate) use audio::tests::session as test_session;
pub mod beat;
pub mod cable;
pub mod camera;
pub mod congestion;
pub mod fault;
mod large_hevc;
pub mod link;
mod on_the_way;
pub mod pacer;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod packet_info;
pub mod pointer;
pub mod retransmit;
pub mod session;
pub mod standby;
mod tablet;
pub mod usb;
pub mod usbmuxd;
pub mod v3;

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use eternal_wire::v2::control::{
    CallWish, ControlMessage, DeviceState, DEVICE_DRAWING_MODE, DEVICE_OFF,
};
use eternal_wire::v2::media::{
    media_payload_size, MediaHeader, MAX_FRAG_COUNT, MAX_MEDIA_PAYLOAD, MEDIA_HEADER_SIZE,
};
use eternal_wire::v2::{classify, Classified, PacketType, MAGIC, MAX_DGRAM_SIZE, VERSION};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::capture::second_screen;
use crate::control::{Presence, SharedControl, SupervisorCommand, VddStatus};
use crate::encoder::NALUnit;
use crate::screen_controls::Asker;
use crate::stats::PIPELINE_STATS;
use abr::AbrController;
use beat::Phase;
use fault::FaultInjector;
pub use large_hevc::RECORD as LARGE_HEVC_RECORD;
use link::{LinkId, PeerId};
use on_the_way::OnTheWay;
use pacer::{Deadline, FramePacer, PacingClock};
use retransmit::RetransmitRing;
use session::{Actions, ConfigSource, Goodbye, HEARTBEAT_INTERVAL};
use usb::{LinkEvent, TransportLinks};

/// Monotonic per-process counter stamped into each media header's `stream_epoch`. Every
/// `start_sender` (i.e. every pipeline run) gets a fresh value so the iPad can detect a stream
/// restart (seq reset to ~1) reliably instead of inferring it from a sequence-number gap.
static STREAM_EPOCH_COUNTER: AtomicU32 = AtomicU32::new(0);

/// The newest stream: its pipeline's generation, and its `stream_epoch`.
static NEWEST: parking_lot::Mutex<(u64, u32)> = parking_lot::Mutex::new((0, 0));

/// The generation of the stream that `stream_epoch` names, while there is no
/// newer one.
pub(crate) fn generation_of(stream_epoch: u32) -> Option<u64> {
    let (generation, newest) = *NEWEST.lock();
    (newest == stream_epoch).then_some(generation)
}

/// The clock the transport gives the session and the second screen: the
/// system's, except in a test runtime with its clock paused, where it is
/// that runtime's, so a simulation can run through seconds of silence.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// How many UDP datagrams the transport sent to each address, and how many
/// from each it handed to the session, for the paused-clock simulations:
/// the loopback delivers when the kernel gets to it, so they wait for what
/// is in flight before moving the clock on.
#[cfg(feature = "test-hooks")]
pub mod probe {
    use std::collections::{BTreeMap, VecDeque};
    use std::net::SocketAddr;
    use std::time::Instant;

    use parking_lot::Mutex;

    static SENT: Mutex<BTreeMap<SocketAddr, u64>> = Mutex::new(BTreeMap::new());
    static TAKEN: Mutex<BTreeMap<SocketAddr, u64>> = Mutex::new(BTreeMap::new());
    static TURNS: Mutex<BTreeMap<u16, u64>> = Mutex::new(BTreeMap::new());

    /// The loop of the transport on `port` goes around once more.
    pub(crate) fn turned(port: u16) {
        *TURNS.lock().entry(port).or_default() += 1;
    }

    /// How often the loop on `port` went around. One that finds something
    /// due and does nothing about it goes around thousands of times a second.
    pub fn turns(port: u16) -> u64 {
        TURNS.lock().get(&port).copied().unwrap_or(0)
    }

    pub(crate) fn sent(addr: SocketAddr) {
        *SENT.lock().entry(addr).or_default() += 1;
    }

    pub(crate) fn taken(addr: SocketAddr) {
        *TAKEN.lock().entry(addr).or_default() += 1;
    }

    pub fn sent_to(addr: SocketAddr) -> u64 {
        SENT.lock().get(&addr).copied().unwrap_or(0)
    }

    pub fn taken_from(addr: SocketAddr) -> u64 {
        TAKEN.lock().get(&addr).copied().unwrap_or(0)
    }

    /// The datagrams a refusal applies to.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Media,
        Control,
    }

    /// How a failed send fails.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Fail {
        /// As if the system had no buffer space (WSAENOBUFS, ENOBUFS).
        NoBufferSpace,
        /// Any other error: connection reset.
        Other,
    }

    struct Failing {
        kind: Kind,
        after: u64,
        fails: VecDeque<Fail>,
    }

    static FAIL: Mutex<BTreeMap<SocketAddr, Failing>> = Mutex::new(BTreeMap::new());

    /// Of the UDP sends of `kind` to `addr`, the next `after` go out and
    /// the ones after them fail as `fails` says, in order.
    pub fn fail_sends(addr: SocketAddr, kind: Kind, after: u64, fails: &[Fail]) {
        let fails = fails.iter().copied().collect();
        FAIL.lock().insert(addr, Failing { kind, after, fails });
    }

    /// As [`fail_sends`], with `count` sends refused for lack of buffer space.
    pub fn refuse_sends(addr: SocketAddr, kind: Kind, after: u64, count: usize) {
        fail_sends(addr, kind, after, &vec![Fail::NoBufferSpace; count]);
    }

    /// Failures [`fail_sends`] still has to give.
    pub fn refusals_left(addr: SocketAddr) -> usize {
        FAIL.lock()
            .get(&addr)
            .map_or(0, |failing| failing.fails.len())
    }

    /// How this send of `datagram` to `addr` fails, if it does.
    pub(crate) fn fail(addr: SocketAddr, datagram: &[u8]) -> Option<std::io::Error> {
        use eternal_wire::v2::{classify, Classified};
        let kind = match classify(datagram) {
            Classified::Media { .. } => Kind::Media,
            Classified::Control(_) => Kind::Control,
            _ => return None,
        };
        let fail = match FAIL.lock().get_mut(&addr).filter(|f| f.kind == kind) {
            Some(failing) if failing.after > 0 => {
                failing.after -= 1;
                None
            }
            Some(failing) => failing.fails.pop_front(),
            None => None,
        };
        attempted(addr, datagram, fail);
        fail.map(|fail| match fail {
            Fail::NoBufferSpace => super::congestion::no_buffer_space(),
            Fail::Other => std::io::Error::from(std::io::ErrorKind::ConnectionReset),
        })
    }

    /// One video datagram the transport tried to send, as the send saw it.
    #[derive(Clone, Copy, Debug)]
    pub struct Attempt {
        pub at: Instant,
        pub frame_seq: u32,
        pub frag_index: u16,
        pub retransmit: bool,
        pub failed: Option<Fail>,
    }

    static RECORDED: Mutex<Option<SocketAddr>> = Mutex::new(None);
    static ATTEMPTS: Mutex<Vec<Attempt>> = Mutex::new(Vec::new());
    /// When each pacing wait was asked for, and its deadline.
    static WAITS: Mutex<Vec<(Instant, Instant)>> = Mutex::new(Vec::new());

    /// Records every video send to `addr` from now on, and every pacing
    /// wait, clearing what was recorded.
    pub fn record(addr: SocketAddr) {
        *RECORDED.lock() = Some(addr);
        ATTEMPTS.lock().clear();
        WAITS.lock().clear();
    }

    /// The video sends recorded so far, in order.
    pub fn attempts() -> Vec<Attempt> {
        ATTEMPTS.lock().clone()
    }

    /// The pacing waits recorded so far: when each was asked for, and until when.
    pub fn waits() -> Vec<(Instant, Instant)> {
        WAITS.lock().clone()
    }

    fn attempted(addr: SocketAddr, datagram: &[u8], failed: Option<Fail>) {
        if *RECORDED.lock() != Some(addr) {
            return;
        }
        if let Ok((header, _)) = eternal_wire::v2::media::MediaHeader::decode(datagram) {
            ATTEMPTS.lock().push(Attempt {
                at: Instant::now(),
                frame_seq: header.frame_seq,
                frag_index: header.frag_index,
                retransmit: header.is_retransmit,
                failed,
            });
        }
    }

    pub(crate) fn waited(deadline: Instant) {
        if RECORDED.lock().is_some() {
            WAITS.lock().push((Instant::now(), deadline));
        }
    }
}

/// What an identity proof signs for a socket on `listen`: that address, or
/// for one on every address, `home()`. None, and no answer, without an
/// address to sign.
fn identity_endpoints(
    listen: SocketAddr,
    home: impl FnOnce() -> Vec<std::net::Ipv4Addr>,
) -> Option<(u16, Vec<[u8; 4]>)> {
    let std::net::IpAddr::V4(ip) = listen.ip() else {
        return None;
    };
    let addresses = if ip.is_unspecified() {
        home()
    } else {
        vec![ip]
    };
    (!addresses.is_empty()).then(|| {
        (
            listen.port(),
            addresses.iter().map(|ip| ip.octets()).collect(),
        )
    })
}

/// Stream parameters advertised in HELLO_ACK and heartbeats.
struct SharedConfigSource<'a> {
    shared: &'a SharedControl,
    stream_epoch: u32,
    pen_available: bool,
    /// Where the socket receives the stream.
    listen: SocketAddr,
}

#[cfg(test)]
pub(crate) fn test_stream_config(
    shared: &SharedControl,
) -> eternal_wire::v2::control::StreamConfig {
    SharedConfigSource {
        shared,
        stream_epoch: 1,
        pen_available: false,
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
    }
    .stream_config()
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn test_advertises_touch(shared: &SharedControl) -> bool {
    SharedConfigSource {
        shared,
        stream_epoch: 1,
        pen_available: false,
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
    }
    .more()
        & eternal_wire::v2::control::MORE_TOUCH
        != 0
}

/// Connects an iPad that decodes H.265 to `shared`'s session.
#[cfg(test)]
pub(crate) fn test_hevc_session(shared: &SharedControl) {
    use eternal_wire::v2::control::{CAP_DECODE_H264, CAP_DECODE_HEVC};
    test_client(shared, CAP_DECODE_H264 | CAP_DECODE_HEVC);
    assert!(shared.session.lock().client_supports_hevc());
}

/// Connects a client with `decoder_caps` to `shared`'s session.
#[cfg(test)]
pub(crate) fn test_client(shared: &SharedControl, decoder_caps: u16) {
    use eternal_wire::v2::control::Hello2;
    shared.pairing.lock().required = false;
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: 1,
        listen_port: 50_000,
        decoder_caps,
        feature_caps: 0,
        screen_px_w: 1920,
        screen_px_h: 1080,
        screen_pt_w: 960,
        screen_pt_h: 540,
        refresh_hz: 60,
        device_name: "codec test".into(),
        device_id: 0,
        preferred_fps: 0,
        auth_token: [0; 16],
        pairing_code: 0,
    });
    let config = SharedConfigSource {
        shared,
        stream_epoch: 1,
        pen_available: false,
        listen: SocketAddr::from(([127, 0, 0, 1], 0)),
    };
    let peer = PeerId::udp(SocketAddr::from(([127, 0, 0, 1], 50_000)));
    let mut session = shared.session.lock();
    let accepted = session.handle_control(peer, 0, hello, &config, Instant::now());
    assert!(accepted.new_target.is_some());
}

impl ConfigSource for SharedConfigSource<'_> {
    fn pairing(&self) -> Option<&parking_lot::Mutex<crate::pairing::Pairing>> {
        Some(&self.shared.pairing)
    }

    fn stream_epoch(&self) -> u32 {
        self.stream_epoch
    }

    fn locked(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.shared.linux_desktop() {
            return !crate::input::linux::unlocked_for_pairing();
        }
        crate::power::locked()
    }

    fn tablet_mode(&self) -> bool {
        self.shared.tablet_mode
    }

    fn stream_config(&self) -> eternal_wire::v2::control::StreamConfig {
        if self.tablet_mode() {
            let mapped = *self.shared.capture_geometry.lock();
            return eternal_wire::v2::control::StreamConfig {
                // The iPad names it in every event (see `InputEvent`).
                stream_epoch: self.shared.tablet_mapping.load(Ordering::SeqCst),
                width: mapped.map_or(0, |g| g.width.min(u16::MAX.into()) as u16),
                height: mapped.map_or(0, |g| g.height.min(u16::MAX.into()) as u16),
                ..Default::default()
            };
        }
        let (width, height, codec, software) = {
            let stats = PIPELINE_STATS.lock();
            let (w, h) = stats.capture_resolution;
            (
                w,
                h,
                self.shared.active_codec.load(Ordering::SeqCst),
                stats.using_software_fallback,
            )
        };
        eternal_wire::v2::control::StreamConfig {
            stream_epoch: self.stream_epoch,
            width: width.min(u32::from(u16::MAX)) as u16,
            height: height.min(u32::from(u16::MAX)) as u16,
            fps: self.shared.advertised_fps().min(u32::from(u16::MAX)) as u16,
            codec,
            flags: if software {
                eternal_wire::v2::control::STREAM_FLAG_SOFTWARE_ENCODER
            } else {
                0
            },
            bitrate_bps: self.shared.abr_current_bps.load(Ordering::SeqCst),
        }
    }

    fn identity_endpoints(&self) -> Option<(u16, Vec<[u8; 4]>)> {
        identity_endpoints(self.listen, crate::network::home_addresses)
    }

    fn notice(&self) -> u8 {
        use crate::control::VddStatus;
        if self.tablet_mode() {
            return eternal_wire::v2::control::NOTICE_NONE;
        }
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.shared.linux {
            return host.notice.load(Ordering::Relaxed);
        }
        let block = *self.shared.capture_block.lock();
        #[cfg(target_os = "macos")]
        if block.is_none()
            && *self.shared.input_blocked.lock() == Some(crate::input::InputBlocked::ScreenLocked)
        {
            return eternal_wire::v2::control::NOTICE_PC_LOCKED;
        }
        let second_screen_failed = self.shared.second_screen_chosen()
            && matches!(
                *self.shared.vdd_status.lock(),
                VddStatus::Failed | VddStatus::TaskFailed
            );
        crate::capture::recovery::heartbeat_notice(
            block,
            second_screen_failed,
            &mut self.shared.gpu_refused_since.lock(),
            std::time::Instant::now(),
        )
    }

    fn needs_windows_11(&self) -> bool {
        !self.tablet_mode() && second_screen::windows_notice(self.shared, Instant::now())
    }

    fn host_caps(&self) -> u16 {
        // `start_sender` numbers sent frames contiguously per epoch.
        let numbering = eternal_wire::v2::control::HOSTCAP_CONTIGUOUS_FRAME_SEQ;
        // Without it an iPad says that Apple Devices is missing.
        let reachable = PIPELINE_STATS.lock().usb_service_reachable;
        let usb = if reachable || cable::without_apple_devices() {
            eternal_wire::v2::control::HOSTCAP_USB
        } else {
            0
        };
        let input = if self.pen_available {
            eternal_wire::v2::control::HOSTCAP_PEN
        } else {
            0
        };
        let controls = if self.shared.screen_controls.available() {
            eternal_wire::v2::control::HOSTCAP_SCREEN_CONTROLS
                | eternal_wire::v2::control::HOSTCAP_DEVICE_SETTINGS
        } else {
            0
        };
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.shared.linux {
            let opts = host.permissions();
            use eternal_wire::v2::control::{HOSTCAP_AUDIO, HOSTCAP_KEYBOARD};
            let mut caps = usb | controls;
            if opts.pen {
                caps |= input;
            }
            if !self.tablet_mode() {
                caps |= numbering;
                if host.separate_pointer {
                    caps |= eternal_wire::v2::control::HOSTCAP_POINTER;
                }
                if opts.input {
                    caps |= HOSTCAP_KEYBOARD;
                }
                if opts.sound && crate::audio::codec_available() {
                    caps |= HOSTCAP_AUDIO;
                }
            }
            return caps;
        }
        if self.tablet_mode() {
            return input | usb | controls;
        }
        let caps = numbering
            | eternal_wire::v2::control::HOSTCAP_KEYBOARD
            | eternal_wire::v2::control::HOSTCAP_POINTER
            | input
            | usb
            | controls
            | if crate::audio::codec_available() {
                eternal_wire::v2::control::HOSTCAP_AUDIO
            } else {
                0
            };
        #[cfg(target_os = "macos")]
        if self.shared.this_mac {
            return this_mac_caps(
                caps,
                *self.shared.input_blocked.lock(),
                *self.shared.capture_block.lock(),
            );
        }
        caps
    }

    fn more(&self) -> u32 {
        use eternal_wire::v2::control::{MORE_PENCIL_HOLD, MORE_TOUCH};
        // A graphics tablet can drag with the Pencil, but has no touchscreen.
        let mut more = MORE_PENCIL_HOLD;
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.shared.linux {
            more |= eternal_wire::v2::control::MORE_LINUX;
            // A pen grant alone doesn't allow key or middle-button holds.
            if !host.permissions().input {
                more &= !MORE_PENCIL_HOLD;
            }
        }
        if !self.tablet_mode() && self.shared.input.touch() == crate::input::Touch::Ready {
            more |= MORE_TOUCH;
        }
        more
    }

    fn host_name(&self) -> String {
        crate::discovery::hostname().unwrap_or_else(|| "EternalMonitor".to_string())
    }
}

/// What the app on a Mac can do right now, of the `caps` a host has. Touch,
/// Pencil and keyboard need Accessibility and a picture of a display; sound
/// needs the same grant as the picture; and the pointer is in the video. A
/// locked Mac keeps its controls: it says it is locked
/// ([`ConfigSource::notice`]), and an older iPad would lose them for the
/// whole session.
#[cfg(target_os = "macos")]
fn this_mac_caps(
    caps: u16,
    blocked: Option<crate::input::InputBlocked>,
    capture: Option<crate::capture::recovery::CaptureBlock>,
) -> u16 {
    use eternal_wire::v2::control::{
        HOSTCAP_AUDIO, HOSTCAP_KEYBOARD, HOSTCAP_MAC, HOSTCAP_PEN, HOSTCAP_POINTER,
    };
    let mut missing = HOSTCAP_POINTER;
    let recording = capture != Some(crate::capture::recovery::CaptureBlock::ScreenRecordingDenied);
    if blocked == Some(crate::input::InputBlocked::NoPermission) || !recording {
        missing |= HOSTCAP_KEYBOARD | HOSTCAP_PEN;
    }
    if !recording {
        missing |= HOSTCAP_AUDIO;
    }
    caps & !missing | HOSTCAP_MAC
}

/// How often a stream looks at its chosen network while nobody is connected.
const NETWORK_CHECK: Duration = Duration::from_secs(10);

/// With Listen on set to one network: while nobody is connected, a stream bound
/// to an address that network no longer gives restarts to listen on the
/// one it gives now. The supervisor does that only while this stream still
/// runs, never once the user stopped it.
fn look_at_network(
    shared: &SharedControl,
    listen_on: &crate::network::ListenOn,
    bind_ip: std::net::Ipv4Addr,
    supervisor: &StreamSupervisor,
) {
    if *listen_on == crate::network::ListenOn::All
        || shared.presence() != Presence::Nobody
        || crate::network::listen_ip_now(listen_on) == bind_ip
    {
        return;
    }
    info!(
        listen_on = listen_on.label(),
        "The chosen network changed: restarting the stream to listen on it"
    );
    if let Err(error) = supervisor.restart() {
        warn!(error = %error, "Failed to request a pipeline restart for the chosen network");
    }
}

/// The supervisor a stream answers to, and the pipeline generation the
/// stream belongs to.
struct StreamSupervisor {
    tx: std_mpsc::Sender<SupervisorCommand>,
    generation: u64,
}

impl StreamSupervisor {
    /// Asks the supervisor to restart this stream. It does only while this
    /// stream's generation still runs: never one the user stopped, or one a
    /// newer stream replaced.
    fn restart(&self) -> Result<(), std_mpsc::SendError<SupervisorCommand>> {
        self.tx.send(SupervisorCommand::RestartStream {
            generation: self.generation,
        })
    }
}

/// Consumes NAL units from the encoder, fragments each access unit into v2 media
/// datagrams (raw Annex B — no FlatBuffer wrapper), and runs the protocol-v2
/// control plane (hello/ack, heartbeats, keyframe requests, liveness) on the
/// same socket.
pub async fn start_sender(
    mut nal_rx: mpsc::Receiver<NALUnit>,
    mut audio_rx: mpsc::Receiver<crate::audio::SessionPacket>,
    listen_port: u16,
    shared: SharedControl,
    supervisor_tx: std_mpsc::Sender<SupervisorCommand>,
    generation: u64,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let supervisor = StreamSupervisor {
        tx: supervisor_tx,
        generation,
    };
    let listen_on = shared.listen_on.lock().clone();
    let bind_ip = crate::network::listen_ip_now(&listen_on);
    if bind_ip.is_loopback() {
        warn!(
            listen_on = listen_on.label(),
            "The chosen network isn't connected: listening on this PC only until it is (USB still works)"
        );
    }
    let bind_addr = SocketAddr::from((bind_ip, listen_port));
    let socket = open_stream_socket(&shared, bind_addr)?;

    // Never 0 — the receiver treats epoch 0 as invalid. (Wrap after 2^32 runs is
    // harmless: a fresh session id accompanies any host relaunch.)
    let stream_epoch = STREAM_EPOCH_COUNTER
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1)
        .max(1);
    *NEWEST.lock() = (generation, stream_epoch);

    let local_addr = socket.local_addr()?;
    if bind_ip.is_unspecified() {
        // Lists the home network addresses before anyone asks for them.
        crate::network::home_addresses();
    }
    info!(%local_addr, stream_epoch, "UDP transport ready");
    // The Address row and QR code follow every bind, so a chosen network
    // that came back shows its address. Resolved before locking: the stats
    // lock is shared with every pipeline thread.
    let shown = crate::gui::shown_address(bind_ip, listen_port);
    let target_addr = shared.target_addr.lock().to_string();
    PIPELINE_STATS.lock().set_listen_addr(shown);
    PIPELINE_STATS.lock().set_target_addr(target_addr);

    let input = if shared.tablet_mode {
        shared.input.begin_tablet()
    } else {
        shared
            .input
            .begin(std::sync::Arc::clone(&shared.capture_geometry))
    };
    let config = SharedConfigSource {
        shared: &shared,
        stream_epoch,
        pen_available: input.pen_available(),
        listen: local_addr,
    };

    let abr_enabled = !std::env::var("ETERNAL_ABR").is_ok_and(|v| v.trim() == "0");
    let abr = AbrController::new(shared.bitrate_bps.load(Ordering::SeqCst), abr_enabled)
        .with_stream_epoch(stream_epoch);
    shared
        .abr_current_bps
        .store(abr.current_bps(), Ordering::SeqCst);
    shared.picture.lock().stream_started(abr.current_bps());

    let probability = |name: &str| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|r| (0.0..=1.0).contains(r))
            .unwrap_or(0.0)
    };
    let drop_rate = probability("ETERNAL_DROP");
    let reorder_rate = probability("ETERNAL_REORDER");
    let jitter_ms = std::env::var("ETERNAL_JITTER_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
        .min(1000);
    let fault = FaultInjector::new(drop_rate, reorder_rate, Duration::from_millis(jitter_ms));
    if fault.enabled() {
        warn!(
            drop_rate,
            reorder_rate, jitter_ms, "Media fault injection active"
        );
    }

    // Frames already sitting in the encoder channel when a session starts are
    // pre-IDR leftovers; a new session must begin with a keyframe.
    let mut last_session_id: Option<u32> = None;
    // The frame rate last notified to a session. The VideoToolbox encoder
    // plans its rate after the HELLO_ACK went out and may lower it later, so
    // the first frame of each session and every change send one STREAM_CONFIG
    // at once rather than waiting for the next heartbeat.
    #[cfg(target_os = "macos")]
    let mut notified_fps: Option<(u32, u32)> = None;
    // The wire numbers access units contiguously per epoch, as proto says.
    // Capture numbers skip the frames the encoder never took, and the iPad
    // held the frame after each skip waiting for one that never existed.
    let mut frame_seq: u32 = 0;
    // The encoder closes its channel when it exits, before it reports why.
    // The loop goes on until `running` goes false, so a goodbye the
    // supervisor leaves on hearing that report (the storm brake) still goes
    // out.
    let mut video_open = !shared.tablet_mode;
    let mut display_updates = tablet::observe(&shared)?;

    let mut state = LoopState {
        awaiting_keyframe: true,
        tablet_display: None,
        tablet_gate: Default::default(),
        retransmit_ring: RetransmitRing::default(),
        on_the_way: OnTheWay::default(),
        fault,
        input,
        abr,
        pointer: Default::default(),
    };
    // Wakes the loop when the credential store finished a job, or the camera
    // has something to say (v3 only).
    let mut v3_jobs = shared.v3.lock().as_ref().and_then(|v3| v3.notify());
    let mut audio_sender = audio::AudioSender::default();
    let pacing_clock = PacingClock::new()?;

    let mut links = TransportLinks::new(socket, &shared);
    #[cfg(feature = "browser-viewer")]
    links.serve_browsers(&shared.browsers);
    if resume_session(&shared, &mut state.abr) {
        debug!("Dropped a goodbye left while the stream was stopped");
    }
    let beat = std::sync::Arc::clone(&shared.transport_beat);
    let _beat_ends = BeatEnds(&beat);
    beat.listening(local_addr);
    // The standby responder takes this job when the stream stops.
    let power = std::sync::Arc::clone(&shared.power);
    let _sends_goodbyes = power.sender();
    let mut waiting = WaitingControl::default();
    let mut received = 0;
    let mut dgram_scratch = [0u8; MAX_DGRAM_SIZE];
    let mut heartbeat = tokio::time::interval(HEARTBEAT_INTERVAL);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut liveness_tick = tokio::time::interval(Duration::from_millis(250));
    liveness_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // A chosen network can connect, or get a new address, after the stream
    // bound. It is looked at now, before anything else, and again every
    // 10 s while nobody streams. The first look used to be the interval's
    // first tick, which could lose to the liveness tick: a stream stopped
    // meanwhile then ended without looking.
    look_at_network(&shared, &listen_on, bind_ip, &supervisor);
    let mut network_check =
        tokio::time::interval_at(tokio::time::Instant::now() + NETWORK_CHECK, NETWORK_CHECK);
    network_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut pointer_budget = Deadline::new("pointer-budget")?;
    let mut told_mapping = None;

    loop {
        if shared.tablet_mode {
            // The iPad can't draw on a new mapping before it knows of it.
            let mapped = shared.capture_geometry.lock().is_some();
            let mapping = (shared.tablet_mapping.load(Ordering::SeqCst), mapped);
            if told_mapping.replace(mapping) != Some(mapping) {
                heartbeat.reset_immediately();
            }
        }
        // Tokio's timer can wake 15 ms late on Windows, longer than a frame
        // budget: the budget's end waits on a high-resolution timer.
        let pointer_repeat = if shared.tablet_mode {
            None
        } else {
            let (shape, position) = pointer_latest(&shared);
            let budget = crate::capture::frame_budget_for(shared.effective_fps());
            pointer_budget.arm(state.pointer.budget_end(
                budget,
                position,
                shape.map(|shape| shape.id),
            ));
            state.pointer.repeat_due(budget)
        };
        let talking = shared.session.lock().deck_session();
        let deck_due = shared.deck.due(talking);
        #[cfg(feature = "test-hooks")]
        probe::turned(local_addr.port());
        beat.mark(Phase::Waiting);
        tokio::select! {
            // Service timers and queued control before another paced frame.
            // Random branch selection can delay a NACK by multiple frame
            // bursts on platforms with coarse sleep granularity. After
            // `RECEIVES_PER_TURN` packets without a frame, what comes after
            // them gets a turn first, so many packets never hold it up. Only
            // the connected device's that wait already still go before it.
            biased;
            _ = tokio::time::sleep_until(state.fault.next_deadline().unwrap_or_else(|| Instant::now() + Duration::from_secs(3600)).into()), if state.fault.enabled() => {
                beat.mark(Phase::Video);
                let destination = *shared.target_addr.lock();
                for datagram in state.fault.drain_due(Instant::now()) {
                    let _ = links.send_to(&datagram, destination).await;
                }
            }
            Some(reading) = display_updates.recv(), if shared.tablet_mode => {
                // Let go of a display that went away before mapping the next.
                state.update_tablet_mapping(&shared);
                state.tablet_display = Some(reading);
                state.update_tablet_mapping(&shared);
            }
            _ = heartbeat.tick() => {
                state.pointer.refresh(now());
                beat.mark(Phase::Tick);
                let actions = v3::tick(&shared, &config, true, now());
                act(actions, &mut state, &links, &shared, &config, &supervisor).await;
                send_screen_state(&links, &shared).await;
                send_computer(&links, &shared).await;
            }
            // The credential store finished a job, or the camera has something
            // to say (v3 only).
            _ = async { match &v3_jobs { Some(jobs) => jobs.notified().await, None => std::future::pending().await } } => {
                beat.mark(Phase::Tick);
                if let Some(actions) = v3::on_jobs_done(&shared, &config, now()) {
                    act(actions, &mut state, &links, &shared, &config, &supervisor).await;
                }
            }
            // The PC is going down and left a goodbye: send it now, not at
            // the next liveness tick, while Windows still waits.
            _ = shared.power.woken() => {
                beat.mark(Phase::Tick);
                let actions = v3::tick(&shared, &config, false, now());
                act(actions, &mut state, &links, &shared, &config, &supervisor).await;
            }
            // A press has to be quick, and its answer as well.
            _ = shared.deck.changed() => right_click(&shared, &state),
            _ = tokio::time::sleep_until(deck_due.unwrap_or_else(Instant::now).into()), if deck_due.is_some() => {
                beat.mark(Phase::Tick);
                send_talk(&links, &shared).await;
            }
            // The iPad's wish was carried out, or something changed on the PC.
            _ = shared.screen_controls.changed() => {
                beat.mark(Phase::Tick);
                send_screen_state(&links, &shared).await;
            }
            // Something was changed in the window for the iPad.
            _ = shared.device_settings.changed() => {
                beat.mark(Phase::Tick);
                ask_device(&links, &shared).await;
            }
            _ = network_check.tick() => {
                beat.mark(Phase::Tick);
                look_at_network(&shared, &listen_on, bind_ip, &supervisor);
            }
            _ = liveness_tick.tick() => {
                beat.mark(Phase::Tick);
                links.update_stats();
                links.congestion.lock().settle(now());
                call_ipads(&links, &shared).await;
                follow_camera(&shared);
                #[cfg(any(windows, target_os = "linux"))]
                crate::microphone::follow(&shared);
                // Another store may have taken its place ([`v3::start_over`]).
                v3_jobs = shared.v3.lock().as_ref().and_then(|v3| v3.notify());
                ask_device(&links, &shared).await;
                if shared.tablet_mode {
                    state.update_tablet_mapping(&shared);
                } else {
                    ease_congestion(&links, &mut state, &shared, &config).await;
                }
                if !shared.running.load(Ordering::SeqCst) {
                    info!("Transport loop stopping on running=false");
                    break;
                }
                let actions = v3::tick(&shared, &config, false, now());
                act(actions, &mut state, &links, &shared, &config, &supervisor).await;
            }

            result = receive_control(&mut links, &mut waiting, &shared), if received < RECEIVES_PER_TURN || !waiting.client.is_empty() => {
                beat.mark(Phase::Control);
                received += 1;
                match result {
                    Ok(LinkEvent::Closed(id)) => {
                        let actions = shared.session.lock().link_lost(id);
                        act(actions, &mut state, &links, &shared, &config, &supervisor).await;
                    }
                    Ok(LinkEvent::Datagram(src, datagram)) => {
                        #[cfg(feature = "test-hooks")]
                        if let Some(addr) = src.addr.filter(|_| src.link == LinkId::Udp) {
                            probe::taken(addr);
                        }
                        let datagram = datagram.as_slice();
                        let classified = classify(datagram);
                        let is_call = || matches!(eternal_wire::v2::control::parse_control(datagram), Ok((_, ControlMessage::Call(_))));
                        if src.link.is_usb() && !is_call() {
                            shared.cables.tried(src);
                        }
                        // A browser's link is encrypted by the browser viewer.
                        if !matches!(src.link, LinkId::Browser { .. }) && !matches!(classified, Classified::LegacyHello) {
                            if let Some(actions) = v3::on_datagram(&shared, src, datagram, &config, now()) {
                                act(actions, &mut state, &links, &shared, &config, &supervisor).await;
                                continue;
                            }
                        }
                        match classified {
                            Classified::Control(_) => {
                                match eternal_wire::v2::control::parse_control(datagram) {
                                    Ok((_, ControlMessage::Call(wish))) => heard_call(&links, &shared, src, wish).await,
                                    Ok((header, message)) => {
                                        let actions = v3::handle_v2(
                                            &shared,
                                            src,
                                            &header,
                                            message,
                                            datagram.len(),
                                            &config,
                                            now(),
                                        );
                                        act(actions, &mut state, &links, &shared, &config, &supervisor).await;
                                    }
                                    Err(error) => {
                                        debug!(peer = %src, %error, "Dropped malformed control datagram");
                                    }
                                }
                            }
                            Classified::LegacyHello => {
                                shared.session.lock().note_legacy_hello(src)
                            }
                            Classified::Media { .. } | Classified::Audio { .. } | Classified::Unknown => {
                                debug!(peer = %src, len = datagram.len(), "Ignored unexpected datagram");
                            }
                        }
                    }
                    Err(e) => warn!(error = %e, "recv_from error"),
                }
            }

            // Before video: a position is small and the iPad draws it at once.
            _ = shared.pointer.changed(), if !shared.tablet_mode => {
                beat.mark(Phase::Pointer);
                send_pointer(&mut state.pointer, &links, &shared).await;
            }
            _ = pointer_budget.wait(), if pointer_budget.armed() => {
                beat.mark(Phase::Pointer);
                send_pointer(&mut state.pointer, &links, &shared).await;
            }
            _ = tokio::time::sleep_until(pointer_repeat.unwrap_or_else(Instant::now).into()), if pointer_repeat.is_some() => {
                beat.mark(Phase::Pointer);
                send_pointer(&mut state.pointer, &links, &shared).await;
            }
            Some(packet) = audio_rx.recv(), if !shared.tablet_mode => {
                beat.mark(Phase::Audio);
                audio_sender.send(packet, &links, &shared, stream_epoch).await;
            }
            nal_opt = nal_rx.recv(), if video_open => {
                beat.mark(Phase::Video);
                received = 0;
                let Some(nal) = nal_opt else {
                    info!("The encoder closed its channel; the transport runs until the stream stops");
                    video_open = false;
                    continue;
                };
                if shared.session.lock().only_deck() {
                    continue;
                }
                let Some(session_id) = shared.session.lock().session_id() else { continue; };
                let target_addr = *shared.target_addr.lock();
                if target_addr.link == LinkId::Udp && target_addr.addr.is_none_or(|a| a.ip().is_unspecified() || a.port() == 0) {
                    continue;
                }
                if last_session_id != Some(session_id) {
                    last_session_id = Some(session_id);
                    state.awaiting_keyframe = true;
                }
                #[cfg(target_os = "macos")]
                {
                    let fps = shared.advertised_fps();
                    if notified_fps != Some((session_id, fps)) {
                        notified_fps = Some((session_id, fps));
                        let notify = shared.session.lock().stream_config_notify(&config);
                        for (destination, datagram) in notify {
                            let _ = links.send_to(&datagram, destination).await;
                        }
                    }
                }
                if state.awaiting_keyframe {
                    let started = shared.session.lock().client_info().map(|info| info.connected_at);
                    match first_frame_gate(nal.is_keyframe, nal.timestamp, started) {
                        FirstFrame::Send => {}
                        FirstFrame::Skip => continue, // the forced IDR is coming
                        FirstFrame::SkipAndRequestKeyframe => {
                            shared.force_next_idr.store(true, Ordering::SeqCst);
                            continue;
                        }
                    }
                }

                let payload = &nal.data;
                // The PC's packet size, or the smaller one this session's
                // client asked for when none of the larger reached it.
                let max_dgram = shared.session.lock().max_media_dgram(session_id).map_or(
                    shared.max_dgram.load(Ordering::SeqCst),
                    |asked| shared.max_dgram.load(Ordering::SeqCst).min(u32::from(asked)),
                );
                let extra = v3::media_extra(session_id);
                let payload_size =
                    media_payload_size(max_dgram as usize).unwrap_or(MAX_MEDIA_PAYLOAD) - extra;
                let frag_count_usize = payload.len().div_ceil(payload_size).max(1);
                // Held back until the client answers; the frames after it
                // wait for the keyframe its answer asks for.
                let wire_bytes = payload.len() + frag_count_usize * (MEDIA_HEADER_SIZE + extra);
                if !shared.session.lock().may_send_media(session_id, wire_bytes, now()) {
                    state.awaiting_keyframe = true;
                    continue;
                }
                if state.awaiting_keyframe {
                    state.awaiting_keyframe = false;
                    shared.session.lock().note_video_sent(session_id, now());
                }

                frame_seq = frame_seq.wrapping_add(1);
                let send_start = Instant::now();
                if frag_count_usize > usize::from(MAX_FRAG_COUNT) {
                    warn!(
                        seq = nal.sequence,
                        total_bytes = payload.len(),
                        "Dropping oversized frame that exceeds the 4 MiB transport cap"
                    );
                    continue;
                }
                let frag_count = frag_count_usize as u16;
                let capture_ts_us = crate::clock::instant_to_us(nal.timestamp);
                if nal.is_keyframe {
                    shared.session.lock().note_keyframe_sent(
                        session_id, (stream_epoch, frame_seq), nal.large_hevc, now(),
                    );
                }

                // A browser takes the picture whole: its own packets are
                // made, paced and repaired past the link.
                #[cfg(feature = "browser-viewer")]
                if matches!(target_addr.link, LinkId::Browser { .. }) {
                    // One jitter sample a picture, as browsers take them.
                    state.abr.note_udp_fragment_sent(
                        stream_epoch, frame_seq, capture_ts_us, crate::clock::host_now_us(),
                        1, Duration::ZERO,
                    );
                    let total_bytes = payload.len();
                    let picture = browser::AccessUnit {
                        session_id,
                        stream_epoch,
                        frame_seq,
                        is_keyframe: nal.is_keyframe,
                        captured: nal.timestamp,
                        data: nal.data,
                    };
                    if let Err(error) = links.send_picture(target_addr, picture) {
                        log_send_failed(target_addr.link, &error);
                    }
                    PIPELINE_STATS.lock().record_transport(
                        total_bytes as u64,
                        1,
                        nal.encode_duration_us as f64 / 1000.0,
                        target_addr.to_string(),
                    );
                    continue;
                }

                let mut send_failed = false;
                let keep_for_repair = shared.session.lock().client_supports_nack();
                let mut stored = Vec::with_capacity(frag_count_usize);
                for (index, chunk) in payload.chunks(payload_size).enumerate() {
                    let header = MediaHeader {
                        session_id,
                        stream_epoch,
                        frame_seq,
                        frag_index: index as u16,
                        frag_count,
                        is_keyframe: nal.is_keyframe,
                        is_retransmit: false,
                        capture_ts_us,
                        payload_len: chunk.len() as u16,
                    };
                    header.encode_into(&mut dgram_scratch);
                    dgram_scratch[MEDIA_HEADER_SIZE..MEDIA_HEADER_SIZE + chunk.len()]
                        .copy_from_slice(chunk);
                    let datagram = &dgram_scratch[..MEDIA_HEADER_SIZE + chunk.len()];
                    stored.push(datagram.to_vec());
                }
                // An early gap can be reported while the remaining originals
                // are still paced. Make this frame repairable before sending
                // its first batch, so a delayed pacing timer cannot hold NACKs.
                if keep_for_repair {
                    state.retransmit_ring.insert(stream_epoch, frame_seq, stored.clone());
                }

                let mut frame_pacer = FramePacer::new(frag_count_usize, Instant::now());
                let wifi = target_addr.link == LinkId::Udp;
                if wifi {
                    state.abr.datagrams_of(max_dgram);
                    state.on_the_way.sent(stream_epoch, frame_seq, send_start);
                }
                let inject_faults = wifi && state.fault.enabled();
                let mut backed_off = false;
                let mut waited = Duration::ZERO;
                state.retransmit_ring.sending(stream_epoch, frame_seq, 0);
                for (index, datagram) in stored.iter().enumerate() {
                    // A busy machine can exhaust the pacing budget mid-frame.
                    // Keep serving audio even when there are no more pauses;
                    // otherwise a large IDR can fill its 60 ms capture queue.
                    audio_sender.send_queued(&mut audio_rx, &links, &shared, stream_epoch).await;
                    let mut refused = false;
                    let mut note = |sent: std::io::Result<()>| match sent {
                        Err(e) if congestion::is_no_buffer_space(&e) => refused = true,
                        Err(e) if !send_failed => {
                            log_send_failed(target_addr.link, &e);
                            send_failed = true;
                        }
                        _ => {}
                    };
                    if inject_faults {
                        // The fault injector stands in for the network.
                        state.abr.note_udp_fragment_sent(
                            stream_epoch, frame_seq, capture_ts_us, crate::clock::host_now_us(),
                            frag_count, Duration::ZERO,
                        );
                        for due in state.fault.push(datagram, Instant::now()) {
                            note(links.send_to(&due, target_addr).await);
                        }
                    } else {
                        let sent = links.send_to_with_wait(datagram, target_addr, &mut waited).await;
                        if wifi && sent.is_ok() {
                            state.abr.note_udp_fragment_sent(
                                stream_epoch, frame_seq, capture_ts_us, crate::clock::host_now_us(),
                                frag_count, std::mem::take(&mut waited),
                            );
                        }
                        note(sent);
                    }
                    // The system had no buffer space for it. A frame backs
                    // off once and sends it again; a refusal after that gives
                    // up the rest of the frame, which repair recovers.
                    if refused && backed_off {
                        break;
                    }
                    if refused {
                        backed_off = true;
                        ease_congestion(&links, &mut state, &shared, &config).await;
                    }

                    if !refused {
                        state.retransmit_ring.sending(stream_epoch, frame_seq, index + 1);
                    }
                    let paced = frame_pacer.after_send(Instant::now());
                    let pause = if refused { congestion::BACKOFF } else { paced };
                    if wifi && pause > Duration::ZERO {
                        let repairs = repair_while_pacing(&links, &mut state, &shared, &config, &supervisor,
                            pacing_clock.until(Instant::now() + pause), &mut waiting);
                        tokio::pin!(repairs);
                        loop {
                            tokio::select! {
                                biased;
                                _ = &mut repairs => break,
                                Some(packet) = audio_rx.recv() => {
                                    audio_sender.send(packet, &links, &shared, stream_epoch).await;
                                }
                            }
                        }
                    }
                    if refused {
                        match links.send_to_with_wait(datagram, target_addr, &mut waited).await {
                            Ok(()) if wifi && !inject_faults => {
                                state.abr.note_udp_fragment_sent(
                                    stream_epoch, frame_seq, capture_ts_us, crate::clock::host_now_us(),
                                    frag_count, std::mem::take(&mut waited),
                                );
                            }
                            Err(e) if congestion::is_no_buffer_space(&e) => break,
                            Err(e) if !send_failed => {
                                log_send_failed(target_addr.link, &e);
                                send_failed = true;
                            }
                            _ => {}
                        }
                    }
                }

                state.retransmit_ring.sent();
                if wifi && !waited.is_zero() {
                    state.abr.note_socket_wait(waited);
                }

                let total_bytes = payload.len();
                let latency_ms = send_start.elapsed().as_secs_f64() * 1000.0
                    + nal.encode_duration_us as f64 / 1000.0;
                PIPELINE_STATS.lock().record_transport(
                    total_bytes as u64,
                    u64::from(frag_count),
                    latency_ms,
                    target_addr.to_string(),
                );

                debug!(
                    seq = frame_seq,
                    capture_seq = nal.sequence,
                    fragments = frag_count,
                    total_bytes,
                    keyframe = nal.is_keyframe,
                    target = %target_addr,
                    "Frame sent"
                );
            }
            // Nothing else was due. Only after a yield: a task that used up
            // its budget reading finds nothing ready, even when it is.
            _ = tokio::task::yield_now(), if received >= RECEIVES_PER_TURN => received = 0,
        }
    }

    // Every way out of the loop comes here, before the links close: an update
    // or a Stop that just stopped the stream must still tell the iPad.
    beat.mark(Phase::Actions);
    let talking = shared.session.lock().deck_session();
    shared.deck.due(talking);
    let goodbye = v3::take_goodbye(&shared, now());
    if let Some(goodbye) = goodbye {
        say_goodbye(&links, goodbye).await;
        shared.power.said();
    }
    park_stream_socket(&shared, links.into_udp_socket());
    info!("NAL channel closed, transport sender shutting down");
    Ok(())
}

/// The UDP socket iPads send HELLO2 to and the stream is sent from, bound
/// to `bind_addr`. The standby responder binds it the same way, and the
/// browser viewer its browsers' own.
pub fn bind_stream_socket(bind_addr: SocketAddr) -> std::io::Result<std::net::UdpSocket> {
    let raw = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None)?;
    // A 4 MiB send buffer lets the kernel absorb whatever the pacer's
    // hard budget doesn't smooth (best effort — some platforms clamp it).
    let _ = raw.set_send_buffer_size(4 * 1024 * 1024);
    let _ = raw.set_recv_buffer_size(4 * 1024 * 1024);
    let _ = raw.set_tos(0xB8);
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawSocket;
        use windows::Win32::Networking::WinSock::{
            WSAGetLastError, WSAIoctl, SIO_UDP_CONNRESET, SOCKET,
        };
        let disabled = 0u32;
        let mut returned = 0;
        let result = unsafe {
            WSAIoctl(
                SOCKET(raw.as_raw_socket() as usize),
                SIO_UDP_CONNRESET,
                Some((&disabled as *const u32).cast()),
                std::mem::size_of_val(&disabled) as u32,
                None,
                0,
                &mut returned,
                None,
                None,
            )
        };
        if result != 0 {
            warn!(error = ?unsafe { WSAGetLastError() }, "Could not disable UDP connection-reset notifications");
        }
    }
    raw.set_nonblocking(true)?;
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    packet_info::configure_before_bind(&raw, bind_addr);
    raw.bind(&bind_addr.into())?;
    Ok(raw.into())
}

/// Both the stream and standby follow the selected adapter. Announce a
/// change only after the new socket is ready to answer devices.
fn open_stream_socket(shared: &SharedControl, bind_addr: SocketAddr) -> std::io::Result<UdpSocket> {
    let socket = match take_stream_socket(shared, bind_addr) {
        Some(socket) => socket,
        None => bind_stream_socket(bind_addr)?,
    };
    let socket = UdpSocket::from_std(socket)?;
    #[cfg(target_os = "linux")]
    if let IpAddr::V4(ip) = bind_addr.ip() {
        shared.computer.listening(ip);
    }
    Ok(socket)
}

/// The stream socket the last owner of the port left, if it is bound to
/// `bind_addr`. One bound elsewhere (the chosen network changed) closes.
fn take_stream_socket(
    shared: &SharedControl,
    bind_addr: SocketAddr,
) -> Option<std::net::UdpSocket> {
    shared
        .stream_socket
        .lock()
        .take()
        .filter(|socket| socket.local_addr().is_ok_and(|addr| addr == bind_addr))
}

/// Leaves the stream socket, still bound, for the next owner of the port.
fn park_stream_socket(shared: &SharedControl, socket: UdpSocket) {
    match socket.into_std() {
        Ok(socket) => *shared.stream_socket.lock() = Some(socket),
        Err(error) => debug!(%error, "Closed the stream port between owners"),
    }
}

/// Marks the transport ended however `start_sender` stops, so the watch
/// never reads a finished loop's last mark as a stuck one.
struct BeatEnds<'a>(&'a beat::Beat);

impl Drop for BeatEnds<'_> {
    fn drop(&mut self) {
        self.0.stop();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FirstFrame {
    Send,
    Skip,
    SkipAndRequestKeyframe,
}

/// Says which link failed but not which frame or fragment, so a failing link
/// repeats one identical line that the log collapser can fold.
fn log_send_failed(link: LinkId, error: &std::io::Error) {
    let link = match link {
        LinkId::Udp => "wifi",
        LinkId::Usb { .. } => "usb",
        LinkId::Browser { .. } => "browser",
    };
    warn!(link = %link, error = %error, "UDP send failed");
}

/// A session's first frame must be a keyframe captured after it started. An
/// encoder can hold a frame for a long time when nothing is being encoded:
/// NVENC kept the host's startup frame while the PC sat idle, and the next
/// viewer received that old, blank keyframe as its first picture. A stale
/// keyframe is skipped and a fresh one requested.
pub(crate) fn first_frame_gate(
    is_keyframe: bool,
    captured: Instant,
    session_start: Option<Instant>,
) -> FirstFrame {
    if !is_keyframe {
        FirstFrame::Skip
    } else if session_start.is_some_and(|start| captured < start) {
        FirstFrame::SkipAndRequestKeyframe
    } else {
        FirstFrame::Send
    }
}

/// How long a goodbye over USB may hold up the exit while it is written.
const GOODBYE_FLUSH: Duration = Duration::from_millis(250);
/// Copies of a goodbye over UDP, where any one can be lost, and the pause
/// between them so a single burst of Wi-Fi loss can't take them all.
const GOODBYE_COPIES: usize = 3;
const GOODBYE_GAP: Duration = Duration::from_millis(5);

/// Tells the iPad that the host ended its stream (an update stopped it, or
/// it went silent), and returns once the message has left. Over UDP that is a short burst, all sent before this
/// returns and the socket closes; the iPad acts on the first. Over USB one
/// copy is queued for the link's writer, which dropping the link would abort,
/// so wait for it to be written.
async fn say_goodbye(links: &TransportLinks, Goodbye { peer, state, bye }: Goodbye) {
    let copies = if peer.link == LinkId::Udp {
        GOODBYE_COPIES
    } else {
        1
    };
    let mut sent = Ok(());
    // Every copy of the state goes before the iPad can hear the first bye.
    let messages = state.iter().chain([&bye]);
    for (at, message) in messages
        .flat_map(|message| std::iter::repeat_n(message, copies))
        .enumerate()
    {
        if at > 0 && peer.link == LinkId::Udp {
            tokio::time::sleep(GOODBYE_GAP).await;
        }
        sent = links.send_to(message, peer).await;
    }
    if sent.is_ok() && peer.link != LinkId::Udp {
        sent = links.flush(peer, GOODBYE_FLUSH).await;
    }
    match sent {
        Ok(()) => info!(%peer, "Told the iPad its stream ended"),
        Err(error) => warn!(%peer, %error, "Could not tell the iPad its stream ended"),
    }
}

/// Packets the loop reads and handles before a frame that is ready gets its
/// turn.
const RECEIVES_PER_TURN: usize = 16;
/// Packets read to find one from the connected device, before one of the
/// others is handled.
const READS_PER_RECEIVE: usize = 32;
/// Packets that can wait, of at most 2 KiB each.
const CLIENT_WAITING: usize = 64;
const HELLOS_WAITING: usize = 16;
const OTHERS_WAITING: usize = 16;

/// Packets read but not handled yet. The connected device's go first, then
/// those of devices that want to connect, then all others. A hello that waits
/// has its turn after [`RECEIVES_PER_TURN`] of the device's. Each kind has a
/// queue of its own; when that is full, new ones are dropped. Failed reads
/// wait with the others: Windows reports each packet larger than the buffer
/// as one.
#[derive(Default)]
struct WaitingControl {
    client: VecDeque<LinkEvent>,
    hellos: VecDeque<(Hello, LinkEvent)>,
    others: VecDeque<std::io::Result<LinkEvent>>,
    /// The connected device's packets that went before the hello next in line.
    passed: usize,
}

impl WaitingControl {
    /// One of the connected device's is handed over.
    fn pass(&mut self) {
        self.passed = if self.hellos.is_empty() {
            0
        } else {
            self.passed + 1
        };
    }

    fn keep_client(&mut self, event: LinkEvent) {
        if self.client.len() < CLIENT_WAITING {
            self.client.push_back(event);
        }
    }

    /// One too many costs the address with the most its oldest. When each
    /// has a single one, the new one is dropped.
    fn keep_hello(&mut self, hello: Hello, event: LinkEvent) {
        self.hellos.push_back((hello, event));
        if self.hellos.len() > HELLOS_WAITING {
            let alike = |at: &usize| {
                let of = &self.hellos[*at].0;
                self.hellos.iter().filter(|(from, _)| from == of).count()
            };
            let most = (0..HELLOS_WAITING).rev().max_by_key(alike);
            let dropped = most.filter(|at| alike(at) > 1).unwrap_or(HELLOS_WAITING);
            self.hellos.remove(dropped);
        }
    }

    fn keep_other(&mut self, event: std::io::Result<LinkEvent>) {
        if self.others.len() < OTHERS_WAITING {
            self.others.push_back(event);
        }
    }

    /// The next that isn't the connected device's.
    fn next(&mut self) -> Option<std::io::Result<LinkEvent>> {
        self.passed = 0;
        let hello = self.hellos.pop_front().map(|(_, event)| Ok(event));
        hello.or_else(|| self.others.pop_front())
    }
}

/// Whether a datagram is from a connected device, by its address and the
/// session it names: the one that shows the screen or has only the buttons,
/// or the one beside the screen.
fn is_from_client(shared: &SharedControl, source: PeerId, datagram: &[u8]) -> bool {
    shared.session.lock().is_from_client(source, datagram)
        || v3::is_from_companion(shared, source, datagram)
}

/// Who wants to connect or to pair, or asks who this PC is, whatever the type
/// of packet. Without the port, which a device picks anew each time.
#[derive(PartialEq, Eq)]
struct Hello {
    from: IpAddr,
}

impl Hello {
    /// Told by the header alone. Nothing else of the datagram is read. A
    /// sealed one that isn't a connected device's confirms its handshake or
    /// its pairing, or comes from a device at a new address.
    fn of(source: PeerId, datagram: &[u8]) -> Option<Self> {
        use eternal_wire::v3::{CODE_ASK_TYPE, SEALED_TYPE};
        const HELLO2: u8 = PacketType::Hello2 as u8;
        const IDENTIFY: u8 = PacketType::Identify as u8;
        let ours = datagram.starts_with(&MAGIC.to_le_bytes()) && datagram.get(2) == Some(&VERSION);
        let no_session = datagram.get(8..12)? == [0; 4];
        let is_hello = match datagram[3] {
            HELLO2 | IDENTIFY | CODE_ASK_TYPE => no_session,
            SEALED_TYPE => !no_session,
            _ => false,
        };
        let from = source.addr.filter(|_| ours && is_hello)?.ip();
        Some(Self { from })
    }
}

/// The next packet or link event to handle. The connected device's packets
/// are handed over as they are read, and pass any others but for a hello
/// whose turn it is.
async fn receive_control(
    links: &mut TransportLinks,
    waiting: &mut WaitingControl,
    shared: &SharedControl,
) -> std::io::Result<LinkEvent> {
    if waiting.passed >= RECEIVES_PER_TURN {
        if let Some(event) = waiting.next() {
            return event;
        }
    }
    if let Some(event) = waiting.client.pop_front() {
        waiting.pass();
        return Ok(event);
    }
    let mut reads = 0;
    loop {
        tokio::select! {
            biased;
            event = links.receive(), if reads < READS_PER_RECEIVE => {
                reads += 1;
                match event {
                    Ok(LinkEvent::Datagram(peer, bytes)) if peer.link == LinkId::Udp => {
                        let from_client = is_from_client(shared, peer, &bytes);
                        let hello = Hello::of(peer, &bytes);
                        let event = LinkEvent::Datagram(peer, bytes);
                        match hello {
                            _ if from_client => {
                                waiting.pass();
                                return Ok(event);
                            }
                            Some(hello) => waiting.keep_hello(hello, event),
                            None => waiting.keep_other(Ok(event)),
                        }
                    }
                    Ok(event) => return Ok(event),
                    failed => waiting.keep_other(failed),
                }
            }
            // Not `ready(waiting.next())`: that would take one before each
            // read, and lose it when the read wins.
            Some(event) = async { waiting.next() } => return event,
        }
    }
}

async fn send_repairs(
    links: &TransportLinks,
    ring: &mut RetransmitRing,
    shared: &SharedControl,
    nack: &eternal_wire::v2::control::Nack,
) {
    let target = *shared.target_addr.lock();
    if target.link != LinkId::Udp || target.addr.is_none() {
        return;
    }
    let mut sent = 0;
    for datagram in ring.resend(
        nack.stream_epoch,
        nack.frame_seq,
        nack.frag_count,
        &nack.missing,
        Instant::now(),
    ) {
        // Through the links, so a refused repair counts in the episode.
        if links.send_to(&datagram, target).await.is_ok() {
            sent += 1;
        }
    }
    if sent > 0 {
        let retransmits = {
            let mut stats = PIPELINE_STATS.lock();
            stats.transport_retransmits += sent;
            stats.transport_retransmits
        };
        debug!(seq = nack.frame_seq, retransmits, "NACK fragments resent");
    }
}

/// A coarse platform timer may stretch a pacing gap beyond the receiver's
/// repair budget. Continue serving NACKs, including the current frame, throughout
/// that wait. Other control messages retain their order until the current
/// frame finishes, as many as [`WaitingControl`] holds.
async fn repair_while_pacing(
    links: &TransportLinks,
    state: &mut LoopState,
    shared: &SharedControl,
    config: &impl ConfigSource,
    supervisor: &StreamSupervisor,
    timer: impl std::future::Future<Output = ()>,
    waiting: &mut WaitingControl,
) {
    use eternal_wire::v2::control::{parse_control, ControlMessage};
    tokio::pin!(timer);
    let mut bytes = [0; 2048];
    loop {
        tokio::select! {
            biased;
            _ = &mut timer => break,
            received = links.udp.receive_into(&mut bytes) => {
                let Ok((len, peer)) = received else { continue; };
                let from_client = is_from_client(shared, peer, &bytes[..len]);
                let hello = Hello::of(peer, &bytes[..len]);
                if !from_client && hello.is_none() && waiting.others.len() >= OTHERS_WAITING {
                    continue;
                }
                // Only the connected device's own are opened here. After it
                // moved to another address, its first waits for the loop.
                let nack = if from_client && v3::is_nack(shared, &bytes[..len]) {
                    v3::on_datagram(shared, peer, &bytes[..len], config, now())
                } else {
                    match parse_control(&bytes[..len]) {
                        Ok((header, message @ ControlMessage::Nack(_)))
                            if header.session_id & eternal_wire::v3::SESSION_ID_FLAG == 0 =>
                        {
                            Some(shared.session.lock().handle_datagram(
                                peer, &header, message, len, config, now(),
                            ))
                        }
                        _ => None,
                    }
                };
                if let Some(actions) = nack {
                    #[cfg(feature = "test-hooks")]
                    if let Some(addr) = peer.addr {
                        probe::taken(addr);
                    }
                    act(actions, state, links, shared, config, supervisor).await;
                    continue;
                }
                let event = LinkEvent::Datagram(peer, bytes[..len].to_vec());
                match hello {
                    _ if from_client => waiting.keep_client(event),
                    Some(hello) => waiting.keep_hello(hello, event),
                    None => waiting.keep_other(Ok(event)),
                }
            }
        }
    }
}

/// What the transport loop keeps that the session's decisions change.
struct LoopState {
    awaiting_keyframe: bool,
    tablet_display: Option<tablet::Reading>,
    tablet_gate: tablet::Gate,
    retransmit_ring: RetransmitRing,
    on_the_way: OnTheWay,
    fault: FaultInjector,
    /// Hands input to Windows on its own thread: Windows' input calls can
    /// wait seconds while it reconfigures displays.
    input: crate::input::Injector,
    abr: AbrController,
    pointer: pointer::PointerSender,
}

impl LoopState {
    fn update_tablet_mapping(
        &self,
        shared: &SharedControl,
    ) -> Option<crate::input::CaptureGeometry> {
        tablet::apply(
            self.tablet_display.as_ref(),
            &crate::input::monitors(),
            shared,
            &self.input,
        )
    }
}

/// A new pipeline generation is listening
/// ([`session::Session::transport_resumed`]). A session kept through the
/// restart has no `new_target` here, so the fresh `abr` takes its link and
/// the tunnel's drops from now, as `act` does for a session accepted later.
/// Returns whether a goodbye was retired.
fn resume_session(shared: &SharedControl, abr: &mut AbrController) -> bool {
    // One lock, with `running` read under it: a stop
    // (`diagnostics::stop_session`) queues its goodbye and clears `running`
    // under the same lock, so this either sees that stop and keeps its
    // goodbye, or comes first and the stop's goodbye is kept anyway.
    let (retired, kept) = {
        let mut session = shared.session.lock();
        let stopping = !shared.running.load(Ordering::SeqCst);
        (session.transport_resumed(now(), stopping), session.peer())
    };
    if let Some(peer) = kept {
        abr_session_started(abr, peer.link);
    }
    retired
}

/// A session on `on` started for ABR ([`AbrController::new_session`]).
fn abr_session_started(abr: &mut AbrController, on: LinkId) {
    abr.new_session(on.is_usb().then(link::tunnel_congestion_drops));
}

fn update_media_route(shared: &SharedControl, updated_route: Option<PeerId>) {
    if let Some(target) = updated_route {
        *shared.target_addr.lock() = target;
    }
}

/// Carries out everything the session decided. Every path that feeds the
/// session ends here, so none can drop a decision: a NACK served while a
/// frame was paced once sent only its repair, and lost the IDR of a session
/// heard again after a hold.
async fn act(
    mut actions: Actions,
    state: &mut LoopState,
    links: &TransportLinks,
    shared: &SharedControl,
    config: &impl ConfigSource,
    supervisor: &StreamSupervisor,
) {
    update_media_route(shared, actions.updated_route);
    state.awaiting_keyframe |= actions.await_keyframe;
    if actions.new_target.is_some() || actions.client_lost {
        state.retransmit_ring.clear();
        state.on_the_way = OnTheWay::default();
        state.fault.clear();
    }
    let started = actions.new_target.is_some();
    if let Some(target) = actions.new_target {
        abr_session_started(&mut state.abr, target.link);
    }
    if actions.new_target.is_some() || actions.client_lost || actions.release_input {
        state.input.reset();
    }
    if started || actions.client_lost {
        state.input.clean_taps(false);
    }
    if let Some((_, said)) = &actions.device_state {
        // An older app doesn't say whether somebody draws.
        let drawing = crate::device_settings::value_of(&said.settings, DEVICE_DRAWING_MODE);
        state
            .input
            .clean_taps(drawing.is_some_and(|value| *value == [DEVICE_OFF]));
    }
    if let Some(nack) = actions.retransmit.take() {
        send_repairs(links, &mut state.retransmit_ring, shared, &nack).await;
    }
    if let Some((session_id, event)) = actions.input.take() {
        shared.transport_beat.mark(Phase::Input);
        shared.sharp_text.touched(Instant::now());
        // A click on another monitor, or an unplugged monitor, can precede the next
        // liveness tick. Don't send the user's stroke to the wrong screen in
        // that window.
        if shared.tablet_mode {
            let geometry = state.update_tablet_mapping(shared);
            let mapping = shared.tablet_mapping.load(Ordering::SeqCst);
            let pass = state.tablet_gate.pass(session_id, mapping, &event);
            if matches!(pass, tablet::Pass::Release | tablet::Pass::AfterRelease) {
                state.input.reset();
            }
            if matches!(pass, tablet::Pass::Relay | tablet::Pass::AfterRelease) {
                if let (Some(geometry), Some(reading)) = (geometry, &state.tablet_display) {
                    state.input.relay_over(
                        std::sync::Arc::clone(&reading.monitors),
                        session_id,
                        event,
                        geometry,
                        actions.input_late,
                        shared.mark_pen.load(Ordering::Relaxed),
                    );
                }
            }
        } else if let Some(geometry) = *shared.capture_geometry.lock() {
            state
                .input
                .relay(session_id, event, geometry, actions.input_late);
        }
    }
    if let Some((session_id, fingers)) = actions.fingers.take() {
        shared.transport_beat.mark(Phase::Input);
        shared.sharp_text.touched(Instant::now());
        if let Some(geometry) = *shared.capture_geometry.lock() {
            state
                .input
                .fingers(session_id, fingers, geometry, actions.input_late);
        }
    }
    if let Some((asker, ask)) = actions.screen_ask.take() {
        shared.screen_controls.ask(asker, &ask);
        send_screen_state(links, shared).await;
    }
    hear_device(shared, actions.device_state.take());
    if let Some((session, talk)) = actions.talk.take() {
        let controls = shared.session.lock().deck_controls();
        shared.deck.hear(session, talk, now(), controls, |at_us| {
            shared.session.lock().lateness(at_us, now())
        });
    }
    if shared.tablet_mode {
        execute_actions(actions, links, shared, supervisor).await;
        if started {
            send_computer(links, shared).await;
        }
        return;
    }
    if actions.force_idr || actions.new_target.is_some() {
        state.pointer.keyframe(now());
    }
    if let Some(report) = actions.report.as_ref() {
        state.pointer.report(report.pointer_shape_id, now());
        shared.note_pointer_report(report.pointer_shape_id);
    }
    if let Some(report) = actions.report.take() {
        let rtt = Duration::from_micros(u64::from(report.rtt_ms_x10) * 100);
        let came = Instant::now();
        let waiting = state
            .on_the_way
            .reported(report.stream_epoch, report.highest_seq, rtt, came);
        let waiting = state.abr.pictures_wait(waiting, came);
        state.retransmit_ring.on_its_way(rtt, waiting);
        // A slow log sink must not hold the capture/encode stats lock.
        let retransmits = PIPELINE_STATS.lock().transport_retransmits;
        info!(
            epoch = report.stream_epoch,
            complete = report.frames_complete,
            dropped = report.frames_dropped,
            repaired = report.frags_repaired,
            nacks = report.nacks_sent,
            jitter_us = report.jitter_us,
            decode_fps_x10 = report.decode_fps_x10,
            decode_depth = report.decode_depth,
            retransmits,
            frags_received = report.frags_received,
            frags_lost = report.frags_lost,
            rtt_ms_x10 = report.rtt_ms_x10,
            latency_ms_x10 = report.e2e_latency_ms_x10,
            waiting_ms = waiting.as_millis() as u64,
            audio_lost = report.audio_packets_lost,
            "Receiver report"
        );
        let ceiling = {
            let mut picture = shared.picture.lock();
            picture.reported(Instant::now());
            picture.limit_bps(shared.bitrate_bps.load(Ordering::SeqCst))
        };
        // A lowered ceiling clamps the rung immediately; that decision must
        // be honored, or dragging the slider down changes the label and
        // nothing else for the life of the pipeline.
        let clamped = state.abr.set_ceiling(ceiling);
        let on_usb = shared.target_addr.lock().link.is_usb();
        let tunnel_drops = on_usb.then(link::tunnel_congestion_drops);
        state
            .abr
            .encoder_reopens(shared.encoder_reopens_for_bitrate.load(Ordering::Relaxed));
        let reported = state.abr.on_report(
            &report,
            tunnel_drops,
            actions.frames_sent_since_report,
            Instant::now(),
        );
        let decision = abr::AbrDecision {
            target_bps: reported.target_bps,
            changed: clamped.changed || reported.changed,
        };
        apply_bitrate(decision, links, shared, config).await;
    }
    execute_actions(actions, links, shared, supervisor).await;
    if started {
        send_computer(links, shared).await;
    }
    send_pointer(&mut state.pointer, links, shared).await;
}

/// The pointer to send: hidden until the iPad holds its image, while
/// capture still draws it into the video (`client_draws_pointer`). No image
/// and hidden while capture withholds it (`PointerFeed::set_withheld`).
fn pointer_latest(
    shared: &SharedControl,
) -> (
    Option<std::sync::Arc<crate::capture::pointer::Shape>>,
    Option<crate::capture::pointer::Position>,
) {
    let (shape, position) = shared.pointer.latest();
    let withheld = shared.pointer.withheld();
    let shown = shared.client_draws_pointer() && !withheld;
    let position = position.map(|position| crate::capture::pointer::Position {
        visible: position.visible && shown,
        ..position
    });
    (shape.filter(|_| !withheld), position)
}

/// Tells a client with the screen controls how the screen is now. The next
/// heartbeat repeats it, so a lost one costs a second at most.
async fn send_screen_state(links: &TransportLinks, shared: &SharedControl) {
    let Some(asker) = shared.session.lock().screen_asker() else {
        return;
    };
    let Some(state) = shared.screen_controls.for_device(asker) else {
        return;
    };
    let message = ControlMessage::ScreenState(state);
    let datagram = shared.session.lock().encode_for_client(&message);
    if let Some((peer, datagram)) = datagram {
        let _ = links.send_to(&datagram, peer).await;
    }
}

/// Takes in how the device's own settings are.
fn hear_device(shared: &SharedControl, said: Option<(Asker, DeviceState)>) {
    let Some((asker, state)) = said else { return };
    shared
        .client_preferred_fps
        .store(u32::from(state.preferred_fps), Ordering::SeqCst);
    shared.device_settings.hear(asker, state);
}

/// Asks the device for what the window wants changed, until it has read it.
async fn ask_device(links: &TransportLinks, shared: &SharedControl) {
    let asker = shared.session.lock().device_settings_asker();
    let Some(ask) = shared.device_settings.ask(asker) else {
        return;
    };
    let message = ControlMessage::DeviceAsk(ask);
    let datagram = shared.session.lock().encode_for_client(&message);
    if let Some((peer, datagram)) = datagram {
        let _ = links.send_to(&datagram, peer).await;
    }
}

/// Right-clicks where the Pencil was when its menu opened, if the picture or
/// the display it was on is still there and the device may still control it.
fn right_click(shared: &SharedControl, state: &LoopState) {
    for (pressed, click) in shared.deck.take_clicks() {
        let (deck, controls) = {
            let session = shared.session.lock();
            (session.deck_session(), session.deck_controls())
        };
        let geometry = if !controls || deck != Some(click.session) {
            None
        } else if shared.tablet_mode {
            state
                .update_tablet_mapping(shared)
                .filter(|_| click.tip.map == shared.tablet_mapping.load(Ordering::SeqCst) as u16)
        } else {
            *shared.capture_geometry.lock()
        };
        let Some(output) = geometry else {
            shared.deck.clicked(click, false);
            continue;
        };
        let at = crate::input::neutral::NormPoint {
            x: click.tip.x,
            y: click.tip.y,
        };
        let monitors = state.tablet_display.as_ref();
        let monitors = monitors.map(|reading| std::sync::Arc::clone(&reading.monitors));
        shared.sharp_text.touched(Instant::now());
        // Queued is not clicked. The input thread says what came of it, to
        // this click's session alone.
        let deck = std::sync::Arc::clone(&shared.deck);
        let answer = move |went_out| deck.clicked(click, went_out);
        state
            .input
            .right_click(click.session, at, output, monitors, pressed, answer);
    }
}

/// Sends the device what it should hear about its buttons.
async fn send_talk(links: &TransportLinks, shared: &SharedControl) {
    let session = shared.session.lock().deck_session();
    let Some(session) = session else { return };
    while let Some(talk) = shared.deck.next(session, now()) {
        let message = ControlMessage::Talk(talk);
        let datagram = shared.session.lock().encode_for_client(&message);
        if let Some((peer, datagram)) = datagram {
            let _ = links.send_to(&datagram, peer).await;
        }
    }
}

/// Tells the camera's service whose device is connected.
fn follow_camera(shared: &SharedControl) {
    let (sessions, only_deck): (Vec<_>, _) = {
        let session = shared.session.lock();
        let name = session.client_info().map(|info| info.device_name);
        let sessions = session.session_id().into_iter().zip(name).collect();
        (sessions, session.only_deck())
    };
    if let Some(camera) = shared.camera.get() {
        camera.is_with_only_deck(only_deck);
    }
    shared
        .camera_sessions
        .follow(&shared.camera, &sessions, |session| {
            camera::way(shared, session)
        });
}

/// Tells a client that shows it what this computer is called and what kind it
/// is. The next heartbeat repeats it, with a new name too.
async fn send_computer(links: &TransportLinks, shared: &SharedControl) {
    #[cfg(windows)]
    if let Some((peer, datagram)) = crate::power::wake::current(shared) {
        let _ = links.send_to(&datagram, peer).await;
    }
    if !shared.session.lock().shows_computer() {
        return;
    }
    let message = ControlMessage::Computer(shared.computer.told());
    let datagram = shared.session.lock().encode_for_client(&message);
    if let Some((peer, datagram)) = datagram {
        let _ = links.send_to(&datagram, peer).await;
    }
}

/// An iPad on a cable without a session says that it is disconnected.
async fn heard_call(links: &TransportLinks, shared: &SharedControl, peer: PeerId, wish: CallWish) {
    let connected = shared
        .session
        .lock()
        .peer()
        .is_some_and(|at| at.same_endpoint(peer));
    if wish == CallWish::Quiet && !connected && matches!(peer.link, LinkId::Usb { .. }) {
        call(links, peer, shared.cables.quiet(peer)).await;
    }
}

async fn call(links: &TransportLinks, peer: PeerId, wish: CallWish) {
    let message = ControlMessage::Call(wish);
    let datagram = eternal_wire::v2::control::encode_control(0, 0, &message);
    if let Err(error) = links.send_to(&datagram, peer).await {
        debug!(%peer, %error, ?wish, "Could not reach the iPad on the cable");
    }
}

/// Tells the iPads on a cable that the user asks for again.
async fn call_ipads(links: &TransportLinks, shared: &SharedControl) {
    for peer in shared.cables.to_call() {
        info!(%peer, "Asking the iPad on the cable to connect again");
        call(links, peer, CallWish::Connect).await;
    }
}

/// Sends what [`pointer::PointerSender`] says is due, to a client that
/// draws the pointer.
async fn send_pointer(
    sender: &mut pointer::PointerSender,
    links: &TransportLinks,
    shared: &SharedControl,
) {
    let session_id = shared.session.lock().pointer_session_id();
    if session_id.is_some() && sender.session_id() != session_id {
        info!(
            ?session_id,
            "The iPad draws the pointer: sending it apart from the video"
        );
    }
    sender.serve(session_id);
    if session_id.is_none() || (shared.pointer.withheld() && !sender.withhold()) {
        return;
    }
    let budget = crate::capture::frame_budget_for(shared.effective_fps());
    for send in sender.poll(now(), budget, pointer_latest(shared)) {
        match send {
            pointer::Send::Shape(shape, from) => {
                let image = &shape.image;
                let chunks = eternal_wire::v2::control::pointer_shape_chunks(
                    shape.id,
                    image.source_type,
                    image.flags,
                    (image.width, image.height),
                    image.hot,
                    &image.bytes,
                );
                let total = chunks.len();
                let mut next = from;
                let mut refused = false;
                for chunk in chunks.into_iter().skip(from) {
                    let message = ControlMessage::PointerShape(chunk);
                    let Some((peer, datagram)) = shared.session.lock().encode_for_client(&message)
                    else {
                        return;
                    };
                    // A full USB control queue refuses it: resume here later.
                    if links.send_to(&datagram, peer).await.is_err() {
                        refused = true;
                        break;
                    }
                    next += 1;
                }
                if next >= total {
                    PIPELINE_STATS.lock().pointer_shapes_sent += 1;
                }
                sender.shape_progress(shape.id, next, total, refused, now());
            }
            pointer::Send::State(state) => {
                PIPELINE_STATS.lock().pointer_states_sent += 1;
                let message = ControlMessage::PointerState(state);
                let Some((peer, datagram)) = shared.session.lock().encode_for_client(&message)
                else {
                    return;
                };
                // A lost position is replaced by the next, or the repeat.
                let _ = links.send_to(&datagram, peer).await;
            }
        }
    }
}

/// Steps the bitrate down once for each episode of sends the system had no
/// buffer space for, without waiting for the iPad to report the loss.
async fn ease_congestion(
    links: &TransportLinks,
    state: &mut LoopState,
    shared: &SharedControl,
    config: &impl ConfigSource,
) {
    if links.congestion.lock().take_step_down() {
        let decision = state.abr.on_send_refused(Instant::now());
        apply_bitrate(decision, links, shared, config).await;
    }
}

async fn apply_bitrate(
    decision: abr::AbrDecision,
    links: &TransportLinks,
    shared: &SharedControl,
    config: &impl ConfigSource,
) {
    if decision.changed {
        // First: the encoder may open again for either, and reads both.
        shared
            .picture
            .lock()
            .adapted(decision.target_bps, Instant::now());
        shared
            .abr_current_bps
            .store(decision.target_bps, Ordering::SeqCst);
        PIPELINE_STATS.lock().set_bitrate(decision.target_bps);
        // One immediate notify; the 1s heartbeat's embedded config
        // self-heals any loss.
        let notify = shared.session.lock().stream_config_notify(config);
        for (destination, datagram) in notify {
            let _ = links.send_to(&datagram, destination).await;
        }
    }
}

async fn execute_actions(
    mut actions: Actions,
    links: &TransportLinks,
    shared: &SharedControl,
    supervisor: &StreamSupervisor,
) {
    shared.transport_beat.mark(Phase::Actions);
    // An ended session's summary waits for this pass's second screen step,
    // which can give the second screen up for it, unless a new session
    // starts now: second screen news from here on is the new one's.
    let mut ended = actions.ended.take();
    if actions.new_target.is_some() {
        if let Some(end) = ended.take() {
            crate::diagnostics::log_session_end(&end, shared);
        }
        if let Some(session_id) = shared.session.lock().session_id() {
            crate::diagnostics::note_session_start(session_id, shared);
        }
    }
    for (destination, datagram) in &actions.replies {
        let mut sent = links.send_to(datagram, *destination).await;
        // The system had no buffer space for it: one short retry. The
        // episode's own lines report it if that fails too.
        if sent.as_ref().is_err_and(congestion::is_no_buffer_space) {
            tokio::time::sleep(congestion::REPLY_RETRY).await;
            sent = links.send_to(datagram, *destination).await;
        }
        match sent {
            Err(e) if !congestion::is_no_buffer_space(&e) => {
                warn!(peer = %destination, error = %e, "Failed to send control reply");
            }
            _ => {}
        }
    }

    if let Some(left) = actions.leave_tablet {
        shared.leave_tablet(left);
        if let Err(error) = supervisor.restart() {
            warn!(error = %error, "Failed to request a pipeline restart to leave the tablet mode");
        }
    }

    if let Some(target) = actions.new_target {
        let info = shared.session.lock().client_info();
        let preference = info
            .as_ref()
            .map_or(0, |info| u32::from(info.preferred_fps));
        shared
            .client_preferred_fps
            .store(preference, Ordering::SeqCst);
        shared.picture.lock().ipad_connected(Instant::now());
        shared.sharp_text.connected();
        *shared.target_addr.lock() = target;
        shared.desk.connected();
        if let Some(info) = info {
            shared.cables.connected(target, info.device_id);
        }
        {
            let mut stats = PIPELINE_STATS.lock();
            stats.set_target_addr(target.to_string());
            stats.reset_connection_stats();
        }
        if shared.second_screen_chosen() && !shared.tablet_mode {
            second_screen::note_connected(shared, now());
        }
    }

    if let Some(goodbye) = actions.goodbye {
        say_goodbye(links, goodbye).await;
        shared.power.said();
    }

    if actions.force_idr {
        shared.force_next_idr.store(true, Ordering::SeqCst);
    }

    if actions.client_lost {
        shared.client_preferred_fps.store(0, Ordering::SeqCst);
        let unspecified = PeerId {
            link: LinkId::Udp,
            addr: None,
            local_ip: None,
        };
        *shared.target_addr.lock() = unspecified;
        PIPELINE_STATS
            .lock()
            .set_target_addr("waiting for client".to_string());

        // The managed virtual display outlives its viewer by a grace period,
        // so a quick reconnect finds it, and a start in progress finishes.
        // `second_screen::next_step` turns it off once the grace period ends.
        if shared.second_screen_chosen() && !shared.linux_desktop() {
            match *shared.vdd_status.lock() {
                VddStatus::Active => info!(
                    grace_s = second_screen::RELEASE_GRACE.as_secs(),
                    "Client gone while streaming the virtual display — keeping it on in case \
                     the iPad reconnects"
                ),
                VddStatus::Attaching => {
                    info!("Client gone while the virtual display starts — letting the start finish")
                }
                _ => {}
            }
        }
    }

    shared.transport_beat.mark(Phase::SecondScreen);
    let restart = match second_screen::next_step(shared, now()) {
        second_screen::Step::Nothing => false,
        second_screen::Step::Attach => {
            info!(
                "Client connected with extended display selected — mirroring the primary \
                 display while the virtual display starts"
            );
            second_screen::send(shared, second_screen::Command::Attach);
            false
        }
        second_screen::Step::Switch => {
            info!("Virtual display ready — restarting pipeline to stream it");
            true
        }
        second_screen::Step::CheckKept => {
            info!("Client connected to the virtual display kept from before — checking its modes");
            second_screen::send(shared, second_screen::Command::CheckKept);
            false
        }
        second_screen::Step::Release => {
            info!("No iPad came back to the virtual display — restarting pipeline to turn it off");
            true
        }
        second_screen::Step::Fallback(reason) => {
            warn!(
                second_screen_fallback = reason,
                prove_timeout_ms = second_screen::PROVE_TIMEOUT.as_millis() as u64,
                "The virtual display showed no picture — restarting pipeline to mirror the \
                 primary display instead"
            );
            second_screen::send(shared, second_screen::Command::Fallback(reason));
            true
        }
    };
    if let Some(end) = ended {
        crate::diagnostics::log_session_end(&end, shared);
    }
    if restart {
        if let Err(error) = supervisor.restart() {
            warn!(error = %error, "Failed to request pipeline restart for the virtual display");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::control::CaptureTarget;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn standby_announces_only_a_successful_change_of_address() {
        let shared = SharedControl::new(0, 10_000_000);
        let first = open_stream_socket(&shared, ([127, 0, 0, 2], 0).into()).unwrap();
        let old = first.local_addr().unwrap();
        assert_eq!(shared.computer.bound(), old.ip());
        park_stream_socket(&shared, first);
        let standby = open_stream_socket(&shared, old).unwrap();
        assert_eq!(standby.local_addr().unwrap(), old);
        let busy = std::net::UdpSocket::bind("127.0.0.3:0").unwrap();
        let next = busy.local_addr().unwrap();
        assert!(open_stream_socket(&shared, next).is_err());
        assert_eq!(shared.computer.bound(), old.ip());
        drop(busy);
        let rebound = open_stream_socket(&shared, next).unwrap();
        assert_eq!(shared.computer.bound(), rebound.local_addr().unwrap().ip());
    }

    #[test]
    fn a_new_session_starts_with_a_keyframe_captured_after_it_began() {
        let start = Instant::now();
        let before = start - Duration::from_secs(17);
        let after = start + Duration::from_millis(10);
        assert_eq!(
            first_frame_gate(false, after, Some(start)),
            FirstFrame::Skip
        );
        // The encoder's leftover startup IDR must not open the session.
        assert_eq!(
            first_frame_gate(true, before, Some(start)),
            FirstFrame::SkipAndRequestKeyframe
        );
        assert_eq!(first_frame_gate(true, after, Some(start)), FirstFrame::Send);
        assert_eq!(first_frame_gate(true, start, Some(start)), FirstFrame::Send);
    }

    use super::*;
    use eternal_wire::v2::control::{
        encode_control, parse_control, ControlMessage, Hello2, Identify, Nack, Ping,
        ReceiverReport, CAP_DECODE_H264, FEATURE_SUPPORTS_NACK,
    };

    #[test]
    fn acks_and_heartbeats_carry_the_rate_the_encoder_planned() {
        let shared = SharedControl::new(9876, 15_000_000);
        shared.target_fps.store(120, Ordering::SeqCst);
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        assert_eq!(config.stream_config().fps, 120);
        // The VideoToolbox encoder thinned a 120 Hz request to 60.
        shared.active_fps.store(60, Ordering::SeqCst);
        assert_eq!(config.stream_config().fps, 60);
    }

    #[test]
    fn a_network_change_leaves_the_stream_running_until_the_supervisor_restarts_it() {
        let shared = SharedControl::new(0, 15_000_000);
        shared.running.store(true, Ordering::SeqCst);
        let (tx, rx) = std_mpsc::channel();
        let supervisor = StreamSupervisor { tx, generation: 42 };
        let look = || {
            look_at_network(
                &shared,
                &crate::network::ListenOn::Adapter("a network that is no longer connected".into()),
                std::net::Ipv4Addr::new(192, 0, 2, 10),
                &supervisor,
            )
        };
        // Whoever is connected stays so: buttons need the connection too.
        crate::capture::tests::connect_ipad(&shared, 1, (2420, 1668));
        look();
        crate::capture::tests::connect_buttons(&shared, 1);
        look();
        assert!(rx.try_recv().is_err());
        shared.session.lock().link_lost(LinkId::Udp);
        look();
        assert_eq!(
            rx.try_recv(),
            Ok(SupervisorCommand::RestartStream { generation: 42 })
        );
        assert!(shared.running.load(Ordering::SeqCst));
    }

    /// No iPad came back to the virtual display within the grace period:
    /// the stream asks to restart itself, by its own generation, whichever
    /// generation the supervisor counts now.
    #[test]
    fn the_second_screen_release_restarts_only_this_stream() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
            shared.running.store(true, Ordering::SeqCst);
            *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
            *shared.vdd_status.lock() = VddStatus::Active;
            // The viewer left a grace period ago.
            assert_eq!(
                second_screen::next_step(&shared, Instant::now() - second_screen::RELEASE_GRACE),
                second_screen::Step::Nothing
            );
            let links = TransportLinks::new(socket, &shared);
            let (supervisor_tx, supervisor_rx) = std_mpsc::channel();
            let generation = crate::supervisor::CURRENT_GENERATION.load(Ordering::SeqCst) + 1000;
            let supervisor = StreamSupervisor {
                tx: supervisor_tx,
                generation,
            };
            execute_actions(Actions::default(), &links, &shared, &supervisor).await;
            assert_eq!(
                supervisor_rx.try_recv(),
                Ok(SupervisorCommand::RestartStream { generation })
            );
            assert!(shared.running.load(Ordering::SeqCst));
            assert!(supervisor_rx.try_recv().is_err());
        });
    }

    /// The second screen gives up for a session in the same pass that ends
    /// it: the session's summary names that fallback.
    #[test]
    fn a_session_ended_with_a_fallback_in_one_pass_names_it() {
        use tracing_subscriber::prelude::*;
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        let summaries = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        crate::logging::prepare_log_capture();
        let _log = tracing::subscriber::set_default(
            tracing_subscriber::registry()
                .with(crate::diagnostics::FallbackWatch)
                .with(crate::diagnostics::tests::SummaryCapture(summaries.clone())),
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
            shared.pairing.lock().required = false;
            *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
            // Streaming the virtual display already, so the session's pass has
            // nothing to start.
            *shared.vdd_status.lock() = VddStatus::Active;
            // The cable service on this computer knows none of the cables
            // below and would take them out: it gets a host of its own.
            let links = TransportLinks::new(socket, &SharedControl::new(0, 15_000_000));
            let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
            let supervisor = StreamSupervisor {
                tx: supervisor_tx,
                generation: 1,
            };
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: false,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            let peer = PeerId::udp("127.0.0.1:19893".parse().unwrap());
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 0xFA11,
                listen_port: 19893,
                decoder_caps: CAP_DECODE_H264,
                feature_caps: 0,
                screen_px_w: 1920,
                screen_px_h: 1080,
                screen_pt_w: 960,
                screen_pt_h: 540,
                refresh_hz: 60,
                device_name: "fallback test".into(),
                device_id: 0,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            });
            let now = Instant::now();
            // It used a cable before and was disconnected here. So was
            // another iPad, on another cable.
            for (cable, ipad) in [(7, 0), (8, 5)] {
                shared.cables.plug_in_for_test(cable);
                shared.cables.leave_alone(PeerId::usb(cable), ipad, false);
            }
            // A move of the screen failed for the iPad before.
            let above = crate::arrangement::Side::Above;
            let failed = Err(crate::arrangement::NotMoved::PutBack);
            shared.desk.ask(above);
            shared.desk.done(Some(5), above, &failed);
            assert!(shared.desk.failed().is_some());
            // Windows took no scale for the iPad's pixels.
            let own = (1920, 1080);
            shared.sharp_text.turn_on();
            shared.sharp_text.refused(own, false);
            assert!(!crate::sharp_text::fits(&shared, own));
            let accepted = shared
                .session
                .lock()
                .handle_control(peer, 0, hello, &config, now);
            execute_actions(accepted, &links, &shared, &supervisor).await;
            assert!(
                !shared.cables.left_alone(Some(0)),
                "its user came back over Wi-Fi"
            );
            assert!(
                shared.cables.left_alone(Some(5)),
                "nobody asked for the other"
            );
            assert!(shared.desk.failed().is_none(), "said to the iPad before");
            assert!(crate::sharp_text::fits(&shared, own), "tried again");
            // The virtual display attached and has shown no picture for too long.
            second_screen::note_attached(&shared, "virtual".into());
            second_screen::start_proving(&shared, 1, now - second_screen::PROVE_TIMEOUT);
            let session_id = shared.session.lock().session_id().unwrap();
            let bye = shared.session.lock().handle_control(
                peer,
                session_id,
                ControlMessage::Bye(eternal_wire::v2::control::ByeReason::UserDisconnect),
                &config,
                Instant::now(),
            );
            assert!(bye.ended.is_some());
            execute_actions(bye, &links, &shared, &supervisor).await;
        });
        let summaries = summaries.lock();
        assert_eq!(summaries.len(), 1, "{summaries:?}");
        assert!(
            summaries[0].contains(" nonce=000000000000fa11 ")
                && summaries[0].contains(" mode=second_screen ")
                && summaries[0].contains(" fallback=no_frames "),
            "{}",
            summaries[0]
        );
        crate::diagnostics::tests::assert_contract(&summaries[0]);
    }

    /// A socket on one address signs that address; one on every address
    /// signs the home network addresses. With none to sign, or IPv6, the PC
    /// answers nothing rather than an empty list.
    #[test]
    fn identity_endpoints_need_an_address_to_sign() {
        let all = SocketAddr::from(([0, 0, 0, 0], 9876));
        let home = || vec![std::net::Ipv4Addr::new(192, 0, 2, 4)];
        assert_eq!(
            identity_endpoints(all, home),
            Some((9876, vec![[192, 0, 2, 4]]))
        );
        assert_eq!(identity_endpoints(all, Vec::new), None);
        let one = SocketAddr::from(([198, 51, 100, 3], 9876));
        assert_eq!(
            identity_endpoints(one, || panic!("lists nothing")),
            Some((9876, vec![[198, 51, 100, 3]]))
        );
        let v6 = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, 9876));
        assert_eq!(identity_endpoints(v6, home), None);
    }

    #[tokio::test]
    async fn repairs_current_and_previous_frames_before_the_pacing_wait_ends() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host = socket.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let peer = client.local_addr().unwrap();
        let shared = SharedControl::new(host.port(), 15_000_000);
        shared.pairing.lock().required = false;
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: peer.port(),
            decoder_caps: CAP_DECODE_H264,
            feature_caps: FEATURE_SUPPORTS_NACK,
            screen_px_w: 1920,
            screen_px_h: 1080,
            screen_pt_w: 960,
            screen_pt_h: 540,
            refresh_hz: 60,
            device_name: "repair timing test".into(),
            device_id: 0,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let actions = shared.session.lock().handle_control(
            PeerId::udp(peer),
            0,
            hello,
            &config,
            Instant::now(),
        );
        *shared.target_addr.lock() = actions.new_target.unwrap();
        let session_id = shared.session.lock().session_id().unwrap();
        let mut state = loop_state();
        for frame_seq in [7, 8] {
            let mut original = vec![0xAB; MEDIA_HEADER_SIZE + 1];
            MediaHeader {
                session_id,
                stream_epoch: 1,
                frame_seq,
                frag_index: 0,
                frag_count: 1,
                is_keyframe: false,
                is_retransmit: false,
                capture_ts_us: 1234,
                payload_len: 1,
            }
            .encode_into(&mut original);
            state.retransmit_ring.insert(1, frame_seq, vec![original]);
        }
        let target_addr = std::sync::Arc::clone(&shared.target_addr);
        let pacing = tokio::spawn(async move {
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: false,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            let links = TransportLinks::new(socket, &shared);
            let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
            let supervisor = StreamSupervisor {
                tx: supervisor_tx,
                generation: 1,
            };
            let mut waiting = WaitingControl::default();
            repair_while_pacing(
                &links,
                &mut state,
                &shared,
                &config,
                &supervisor,
                tokio::time::sleep(Duration::from_secs(1)),
                &mut waiting,
            )
            .await;
            waiting
        });
        let nack = |seq| {
            ControlMessage::Nack(Nack {
                stream_epoch: 1,
                frame_seq: seq,
                frag_count: 1,
                missing: vec![0],
            })
        };
        for seq in [7, 8] {
            client
                .send_to(&encode_control(session_id, 1, &nack(seq)), host)
                .await
                .unwrap();
            let mut buffer = [0; 2048];
            let (len, source) =
                tokio::time::timeout(Duration::from_millis(500), client.recv_from(&mut buffer))
                    .await
                    .expect("repair must bypass the pacing wait")
                    .unwrap();
            assert_eq!(source, host);
            let (header, payload) = MediaHeader::decode(&buffer[..len]).unwrap();
            assert_eq!(header.frame_seq, seq);
            assert!(header.is_retransmit);
            assert_eq!(payload, &[0xAB]);
            assert!(
                !pacing.is_finished(),
                "repair was delayed until after pacing"
            );
        }

        let pending = [ControlMessage::Ping(Ping { t1_us: 42 })];
        for (index, message) in pending.iter().enumerate() {
            client
                .send_to(&encode_control(session_id, index as u32 + 2, message), host)
                .await
                .unwrap();
        }
        let waiting = pacing.await.unwrap();
        assert!(waiting.others.is_empty());
        let deferred = waiting.client;
        let target = *target_addr.lock();
        assert_eq!(target.addr, Some(peer));
        assert_eq!(target.local_ip, Some(std::net::Ipv4Addr::LOCALHOST));
        assert_eq!(deferred.len(), pending.len());
        for (event, expected) in deferred.into_iter().zip(pending) {
            let LinkEvent::Datagram(source, bytes) = event else {
                panic!("unexpected disconnect");
            };
            assert_eq!(source.addr, Some(peer));
            assert_eq!(source.local_ip, Some(std::net::Ipv4Addr::LOCALHOST));
            assert_eq!(parse_control(&bytes).unwrap().1, expected);
        }
    }

    /// While a frame is paced, other packets wait in a short queue of their
    /// own: everything the connected device sends after them still waits for
    /// its turn, in order.
    #[tokio::test]
    async fn packets_from_others_leave_the_devices_their_place_while_a_frame_is_paced() {
        // The entire burst is queued before the first read. Linux's default
        // receive buffer drops the trailing NACK. Use the stream's buffer.
        let socket =
            UdpSocket::from_std(bind_stream_socket(([127, 0, 0, 1], 0).into()).unwrap()).unwrap();
        let host = socket.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(host.port(), 15_000_000);
        shared.pairing.lock().required = false;
        let session_id = repairable_session(
            &shared,
            client.local_addr().unwrap(),
            Instant::now() - Duration::from_secs(1),
        );
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: host,
        };
        let mut links = TransportLinks::new(socket, &shared);
        let _cables = links.without_cables();
        let (tx, _supervisor_rx) = std_mpsc::channel();
        let supervisor = StreamSupervisor { tx, generation: 1 };
        let mut state = loop_state();
        let mut waiting = WaitingControl::default();
        // More of each kind than may wait.
        let pings: Vec<_> = (0..CLIENT_WAITING as u64 + 10)
            .map(|n| ControlMessage::Ping(Ping { t1_us: n }))
            .collect();
        // Larger than the buffer: a failed read on Windows, which doesn't
        // end the pause.
        other.send_to(&[0xFF; 3_000], host).await.unwrap();
        // The device's address without its session is another's too.
        for _ in 0..100 {
            other.send_to(&[0xFF], host).await.unwrap();
            client.send_to(&[0xFF], host).await.unwrap();
        }
        let hello = encode_control(0, 1, &hello2(7));
        other.send_to(&hello, host).await.unwrap();
        for (n, ping) in (10..).zip(&pings) {
            client
                .send_to(&encode_control(session_id, n, ping), host)
                .await
                .unwrap();
        }
        // The last to arrive: pacing goes on until its repair is there.
        let mut original = vec![0xAB; MEDIA_HEADER_SIZE + 1];
        MediaHeader {
            session_id,
            stream_epoch: 1,
            frame_seq: 9,
            frag_index: 0,
            frag_count: 1,
            is_keyframe: false,
            is_retransmit: false,
            capture_ts_us: 1234,
            payload_len: 1,
        }
        .encode_into(&mut original);
        state.retransmit_ring.insert(1, 9, vec![original]);
        let nack = ControlMessage::Nack(Nack {
            stream_epoch: 1,
            frame_seq: 9,
            frag_count: 1,
            missing: vec![0],
        });
        client
            .send_to(&encode_control(session_id, 900, &nack), host)
            .await
            .unwrap();
        let mut repaired = false;
        let repair = async {
            let mut buffer = [0; 2048];
            let received = client.recv_from(&mut buffer);
            tokio::time::timeout(Duration::from_secs(10), received)
                .await
                .expect("the repair arrives")
                .unwrap();
            repaired = true;
        };
        repair_while_pacing(
            &links,
            &mut state,
            &shared,
            &config,
            &supervisor,
            repair,
            &mut waiting,
        )
        .await;
        assert!(repaired, "the pause lasted until its end");
        assert_eq!(waiting.others.len(), OTHERS_WAITING);
        for (n, expected) in pings[..CLIENT_WAITING].iter().enumerate() {
            if n == RECEIVES_PER_TURN {
                let (source, bytes) = next_datagram(&mut links, &mut waiting, &shared).await;
                assert_eq!((source.addr, &bytes), (other.local_addr().ok(), &hello));
            }
            let (source, bytes) = next_datagram(&mut links, &mut waiting, &shared).await;
            assert_eq!(source.addr, client.local_addr().ok());
            assert_eq!(parse_control(&bytes).unwrap().1, *expected);
        }
    }

    /// However many of the connected device's packets keep coming, each hello
    /// that waits has its turn. None of them takes a hello's place.
    #[tokio::test]
    async fn a_hello_has_its_turn_while_the_devices_packets_keep_coming() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(0, 15_000_000);
        let mut links = TransportLinks::new(socket, &shared);
        let _cables = links.without_cables();
        let from = |host| PeerId::udp(SocketAddr::from(([198, 51, 100, host], 1)));
        let device = from(1);
        let mut waiting = WaitingControl::default();
        for host in 2..=3 {
            let bytes = encode_control(0, 1, &hello2(1));
            let hello = Hello::of(from(host), &bytes).expect("a hello");
            waiting.keep_hello(hello, LinkEvent::Datagram(from(host), bytes));
        }
        let mut order = Vec::new();
        for _ in 0..4 * RECEIVES_PER_TURN {
            while waiting.client.len() < CLIENT_WAITING {
                waiting.keep_client(LinkEvent::Datagram(device, vec![0xFF]));
            }
            order.push(next_datagram(&mut links, &mut waiting, &shared).await.0);
        }
        let mut expected = vec![device; 4 * RECEIVES_PER_TURN];
        expected[RECEIVES_PER_TURN] = from(2);
        expected[2 * RECEIVES_PER_TURN + 1] = from(3);
        assert_eq!(order, expected);
    }

    /// Waits until that many packets wait in the socket: a Mac hands over a
    /// loopback packet a moment after its send returned, and the loop only
    /// puts those in order that it finds.
    pub(super) async fn arrived(links: &TransportLinks, packets: usize) {
        #[cfg(target_os = "macos")]
        {
            let limit = Instant::now() + Duration::from_secs(10);
            while packets_in(&links.udp.socket) < packets {
                assert!(Instant::now() < limit, "the packets never arrived");
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (links, packets);
    }

    #[cfg(target_os = "macos")]
    fn packets_in(socket: &UdpSocket) -> usize {
        use std::os::fd::AsRawFd;
        /// From `sys/socket.h`: the number of datagrams that wait.
        const SO_NUMRCVPKT: libc::c_int = 0x1112;
        let mut count: libc::c_int = 0;
        let mut size = std::mem::size_of_val(&count) as libc::socklen_t;
        // SAFETY: the pointers are to locals of the sizes given.
        let read = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                SO_NUMRCVPKT,
                (&raw mut count).cast(),
                &raw mut size,
            )
        };
        assert_eq!(read, 0, "{}", std::io::Error::last_os_error());
        count as usize
    }

    pub(super) async fn next_datagram(
        links: &mut TransportLinks,
        waiting: &mut WaitingControl,
        shared: &SharedControl,
    ) -> (PeerId, Vec<u8>) {
        let event = tokio::time::timeout(
            Duration::from_secs(10),
            receive_control(links, waiting, shared),
        );
        match event.await.expect("a packet waits") {
            Ok(LinkEvent::Datagram(source, bytes)) => (source, bytes),
            Ok(LinkEvent::Closed(link)) => panic!("{link:?} closed"),
            Err(error) => panic!("a datagram waits: {error}"),
        }
    }

    fn hello2(client_nonce: u32) -> ControlMessage {
        ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce,
            listen_port: 0,
            decoder_caps: CAP_DECODE_H264,
            feature_caps: 0,
            screen_px_w: 1920,
            screen_px_h: 1080,
            screen_pt_w: 960,
            screen_pt_h: 540,
            refresh_hz: 60,
            device_name: "waiting test".into(),
            device_id: 0,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        })
    }

    /// The device's packets go first, then a device that wants to connect,
    /// though it came after more packets of others than may wait.
    #[tokio::test]
    async fn a_hello_is_heard_among_many_packets_from_others() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host = socket.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(host.port(), 15_000_000);
        shared.pairing.lock().required = false;
        let session_id = repairable_session(
            &shared,
            client.local_addr().unwrap(),
            Instant::now() - Duration::from_secs(1),
        );
        let mut links = TransportLinks::new(socket, &shared);
        let _cables = links.without_cables();
        let mut waiting = WaitingControl::default();
        for _ in 0..OTHERS_WAITING + 4 {
            other.send_to(&[0xFF], host).await.unwrap();
        }
        let hello = encode_control(0, 1, &hello2(7));
        other.send_to(&hello, host).await.unwrap();
        let ping = encode_control(session_id, 10, &ControlMessage::Ping(Ping { t1_us: 1 }));
        client.send_to(&ping, host).await.unwrap();
        arrived(&links, OTHERS_WAITING + 6).await;
        for expected in [ping, hello] {
            let (_, bytes) = next_datagram(&mut links, &mut waiting, &shared).await;
            assert_eq!(bytes, expected);
        }
        assert_eq!(waiting.others.len(), OTHERS_WAITING);
        for _ in 0..OTHERS_WAITING {
            let (_, bytes) = next_datagram(&mut links, &mut waiting, &shared).await;
            assert_eq!(bytes, [0xFF]);
        }
        assert!(waiting.next().is_none());
    }

    /// A device that says hello several times is heard each time, but with
    /// too many waiting, each address keeps a place.
    #[test]
    fn each_address_has_a_place_among_the_hellos() {
        let from = |host, port| PeerId::udp(SocketAddr::from(([198, 51, 100, host], port)));
        let keep = |waiting: &mut WaitingControl, source, message: &ControlMessage| {
            let bytes = encode_control(0, 1, message);
            let hello = Hello::of(source, &bytes).expect("a hello");
            waiting.keep_hello(hello, LinkEvent::Datagram(source, bytes));
        };
        let sources = |waiting: &mut WaitingControl| -> Vec<_> {
            std::iter::from_fn(|| waiting.next())
                .map(|event| match event {
                    Ok(LinkEvent::Datagram(source, _)) => source,
                    _ => panic!("a hello waits"),
                })
                .collect()
        };
        let mut waiting = WaitingControl::default();
        let places = HELLOS_WAITING as u16;
        // One address alone may use all places. Its last ones count.
        for port in 1..=100 {
            keep(&mut waiting, from(1, port), &hello2(1));
        }
        let last: Vec<_> = (101 - places..=100).map(|port| from(1, port)).collect();
        assert_eq!(sources(&mut waiting), last);

        // Then others come: each gets a place, until all are taken.
        for port in 1..=100 {
            keep(&mut waiting, from(1, port), &hello2(1));
        }
        let identify = ControlMessage::Identify(Identify {
            version: 1,
            nonce: [1; 16],
            dev_id: None,
        });
        keep(&mut waiting, from(1, 200), &identify);
        for host in 2..=100 {
            keep(&mut waiting, from(host, 1), &hello2(1));
        }
        keep(&mut waiting, from(1, 101), &hello2(1));
        let mut expected: Vec<_> = (2..=places as u8).map(|host| from(host, 1)).collect();
        expected.push(from(1, 101));
        assert_eq!(sources(&mut waiting), expected);

        // An address with every kind of hello has no more places for it.
        use eternal_wire::v3::{CODE_ASK_TYPE, SEALED_TYPE};
        let kinds = [
            (PacketType::Hello2 as u8, 0),
            (PacketType::Identify as u8, 0),
            (CODE_ASK_TYPE, 0),
            (SEALED_TYPE, 9),
        ];
        for host in 1..=places as u8 {
            for (packet_type, session_id) in kinds {
                let mut bytes = encode_control(session_id, 1, &hello2(1));
                bytes[3] = packet_type;
                let hello = Hello::of(from(host, 1), &bytes).expect("a hello");
                waiting.keep_hello(hello, LinkEvent::Datagram(from(host, 1), bytes));
            }
        }
        let expected: Vec<_> = (1..=places as u8).map(|host| from(host, 1)).collect();
        assert_eq!(sources(&mut waiting), expected);

        // With a session it is no hello, whatever it says.
        let bytes = encode_control(9, 1, &hello2(1));
        assert!(Hello::of(from(1, 1), &bytes).is_none());
        let ping = encode_control(0, 1, &ControlMessage::Ping(Ping { t1_us: 1 }));
        assert!(Hello::of(from(1, 1), &ping).is_none());
    }

    pub(super) fn loop_state() -> LoopState {
        LoopState {
            awaiting_keyframe: true,
            tablet_display: None,
            tablet_gate: Default::default(),
            on_the_way: OnTheWay::default(),
            retransmit_ring: RetransmitRing::default(),
            fault: FaultInjector::new(0.0, 0.0, Duration::ZERO),
            input: crate::input::InputThread::default().begin(Default::default()),
            abr: AbrController::new(15_000_000, true),
            pointer: Default::default(),
        }
    }

    fn usb_hello(feature_caps: u16) -> ControlMessage {
        ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: 0,
            decoder_caps: CAP_DECODE_H264,
            feature_caps,
            screen_px_w: 1920,
            screen_px_h: 1080,
            screen_pt_w: 960,
            screen_pt_h: 540,
            refresh_hz: 60,
            device_name: "cable test".into(),
            device_id: 0,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        })
    }

    /// Accepts a USB session from a HELLO2 and carries it out through
    /// `act`, as the transport loop does.
    // The slot only keeps other tests out; nothing on this test's runtime
    // takes it.
    #[allow(clippy::await_holding_lock)]
    async fn accept_usb_session(state: &mut LoopState) {
        // The session starts through `act`, which uses the fallback slot.
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(socket.local_addr().unwrap().port(), 20_000_000);
        shared.pairing.lock().required = false;
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let links = TransportLinks::new(socket, &shared);
        let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
        let supervisor = StreamSupervisor {
            tx: supervisor_tx,
            generation: 1,
        };
        let hello = usb_hello(0);
        let accepted =
            shared
                .session
                .lock()
                .handle_control(PeerId::usb(5), 0, hello, &config, now());
        assert!(accepted.new_target.is_some());
        act(accepted, state, &links, &shared, &config, &supervisor).await;
    }

    /// Where the tip was on the picture, or on the display a graphics tablet
    /// still draws on, and only for the device that is there and controls the
    /// computer. Not on Windows, where this would really click.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_right_click_lands_where_the_tip_was_or_nowhere() {
        use crate::deck::pencil::Tip;
        use crate::input::{recorder, CaptureGeometry, Injection, InputThread};
        use eternal_wire::v2::control::{FEATURE_DECK, FEATURE_TABLET, FEATURE_WANTS_INPUT};
        const PLACE: Option<CaptureGeometry> = Some(CaptureGeometry {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        });
        let controls = FEATURE_DECK | FEATURE_WANTS_INPUT;
        for (tablet, caps, place, map_ahead, other_session, clicks) in [
            (false, controls, PLACE, 0, 0, true),
            (false, FEATURE_DECK, PLACE, 0, 0, false),
            (false, controls, None, 0, 0, false),
            (false, controls, PLACE, 0, 1, false),
            (true, controls, PLACE, 0, 0, true),
            (true, controls, PLACE, 1, 0, false),
            (true, controls, None, 0, 0, false),
        ] {
            let case = format!("{tablet} {caps:#x} {place:?} {map_ahead} {other_session}");
            let mut shared = SharedControl::new(0, 20_000_000);
            shared.tablet_mode = tablet;
            let thread = InputThread::default();
            let mut state = loop_state();
            state.input = thread.begin(Default::default());
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: true,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            let features = if tablet { caps | FEATURE_TABLET } else { caps };
            let hello = usb_hello(features);
            let peer = PeerId::usb(5);
            let accepted = shared
                .session
                .lock()
                .handle_control(peer, 0, hello, &config, now());
            assert!(accepted.new_target.is_some(), "{case}");
            let session = shared.session.lock().deck_session().unwrap();
            if tablet {
                state.tablet_display = place.map(|place| tablet::Reading::here(&shared, place));
                state.update_tablet_mapping(&shared);
            } else {
                *shared.capture_geometry.lock() = place;
            }
            let map = shared.tablet_mapping.load(Ordering::SeqCst) as u16 + map_ahead;
            let tip = Tip { x: 0, y: 0, map };
            recorder::take();
            shared
                .deck
                .pretend_click(session + other_session, tip, Instant::now());
            right_click(&shared, &state);
            assert!(thread.wait_idle(Duration::from_secs(5)));
            // Its device hears what came of it.
            let told = shared.deck.next(session + other_session, now());
            let told = told.and_then(|talk| talk.piece).expect("an answer").data;
            let told = String::from_utf8(told).unwrap();
            assert!(told.contains(&format!("\"ok\":{clicks}")), "{case}: {told}");
            let injected = recorder::take();
            let clicked = matches!(
                injected[..],
                [
                    Injection::MoveAbs { .. },
                    Injection::RightDown { .. },
                    Injection::RightUp { .. }
                ]
            );
            assert_eq!(clicked, clicks, "{case}: {injected:?}");
            assert!(clicked || injected.is_empty(), "{case}: {injected:?}");
            right_click(&shared, &state);
            assert!(thread.wait_idle(Duration::from_secs(5)));
            assert!(recorder::take().is_empty(), "once only");
            if clicks {
                let stale = Instant::now() - session::INPUT_LATE - Duration::from_millis(1);
                shared.deck.pretend_click(session, tip, stale);
                right_click(&shared, &state);
                assert!(thread.wait_idle(Duration::from_secs(5)));
                assert!(
                    recorder::take().is_empty(),
                    "a transport restart cannot revive a late click"
                );
            }
        }
    }

    /// The transport doesn't wait for the click, and nobody hears that it went
    /// out while it only waits. One the computer refused says so.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn a_right_click_is_answered_once_the_computer_took_or_refused_it() {
        use crate::deck::pencil::Tip;
        use crate::input::neutral::NormPoint;
        use crate::input::{CaptureGeometry, InputThread, Sink};
        use eternal_wire::v2::control::{InputEvent, FEATURE_DECK, FEATURE_WANTS_INPUT};
        use std::sync::mpsc;
        struct Slow(mpsc::Receiver<bool>);
        impl Sink for Slow {
            fn relay(&mut self, _: u32, _: &InputEvent, _: CaptureGeometry, _: bool) {}
            fn right_click(&mut self, _: u32, _: NormPoint, _: CaptureGeometry) -> bool {
                self.0.recv().unwrap()
            }
            fn reset(&mut self) {}
            fn keep_alive(&mut self, _: Option<CaptureGeometry>) {}
            fn pen_available(&self) -> bool {
                true
            }
            fn spaced_until(&self) -> Option<Instant> {
                None
            }
            fn tick_needed(&self) -> bool {
                false
            }
        }
        for takes in [true, false] {
            let shared = SharedControl::new(0, 20_000_000);
            let (go, wait) = mpsc::channel();
            let thread = InputThread::with_fake(move || Slow(wait));
            let mut state = loop_state();
            state.input = thread.begin(Default::default());
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: true,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            let hello = usb_hello(FEATURE_DECK | FEATURE_WANTS_INPUT);
            let peer = PeerId::usb(5);
            let accepted = shared
                .session
                .lock()
                .handle_control(peer, 0, hello, &config, now());
            assert!(accepted.new_target.is_some());
            let session = shared.session.lock().deck_session().unwrap();
            *shared.capture_geometry.lock() = Some(CaptureGeometry {
                left: 0,
                top: 0,
                width: 1920,
                height: 1080,
            });
            let tip = Tip { x: 0, y: 0, map: 0 };
            shared.deck.pretend_click(session, tip, Instant::now());
            right_click(&shared, &state);
            assert!(shared.deck.next(session, now()).is_none(), "only queued");
            go.send(takes).unwrap();
            assert!(thread.wait_idle(Duration::from_secs(5)));
            let told = shared.deck.next(session, now()).and_then(|talk| talk.piece);
            let told = String::from_utf8(told.expect("an answer").data).unwrap();
            assert!(told.contains(&format!("\"ok\":{takes}")), "{told}");
        }
    }

    /// Taps are only made clean where the iPad says that nobody draws. An
    /// older app doesn't say it, and the next session starts without.
    #[tokio::test]
    async fn taps_are_clean_only_while_the_ipad_says_nobody_draws() {
        use crate::input::{CaptureGeometry, KIND_PENCIL, PHASE_BEGAN};
        use eternal_wire::v2::control::{DeviceSetting, InputEvent, DEVICE_ON};
        let (thread, clean) = crate::input::Taps::thread();
        let mut state = loop_state();
        state.input = thread.begin(Default::default());
        let output = CaptureGeometry {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        };
        let tap = |state: &LoopState| {
            let down = InputEvent {
                input_ver: 2,
                kind: KIND_PENCIL,
                phase: PHASE_BEGAN,
                buttons: 1,
                event_id: 1,
                x_norm: 0,
                y_norm: 0,
                pressure_x1000: 100,
                scroll_dx: 0,
                scroll_dy: 0,
                keycode: 0,
                modifiers: 0,
                client_time_us: 1,
                tilt_x: 0,
                tilt_y: 0,
            };
            state.input.relay(1, down, output, false);
            clean.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(0, 20_000_000);
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: true,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let links = TransportLinks::new(socket, &shared);
        let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
        let supervisor = StreamSupervisor {
            tx: supervisor_tx,
            generation: 1,
        };
        assert!(!tap(&state), "nothing said yet");
        for (drawing, expected) in [
            (None, false),
            (Some(DEVICE_OFF), true),
            (Some(DEVICE_ON), false),
            (Some(DEVICE_OFF), true),
        ] {
            let settings = drawing.map(|value| DeviceSetting {
                kind: DEVICE_DRAWING_MODE,
                can: true,
                value: vec![value],
            });
            let said = DeviceState {
                settings: settings.into_iter().collect(),
                ..Default::default()
            };
            let asker = Asker {
                session: 1,
                device: 1,
                after: None,
            };
            let actions = Actions {
                device_state: Some((asker, said)),
                ..Default::default()
            };
            act(actions, &mut state, &links, &shared, &config, &supervisor).await;
            assert_eq!(tap(&state), expected, "{drawing:?}");
        }
        let actions = Actions {
            client_lost: true,
            ..Default::default()
        };
        act(actions, &mut state, &links, &shared, &config, &supervisor).await;
        assert!(!tap(&state), "the next iPad says it itself");
    }

    #[tokio::test]
    async fn the_next_ipad_does_not_wait_for_the_last_ones_pictures() {
        let mut state = loop_state();
        let sent = Instant::now();
        for seq in 0..10 {
            state.on_the_way.sent(1, seq, sent);
        }
        accept_usb_session(&mut state).await;
        let later = sent + Duration::from_secs(1);
        let waits = state.on_the_way.reported(1, 0, Duration::ZERO, later);
        assert_eq!(waits, Duration::ZERO);
    }

    /// Review: a session kept through a pipeline restart has no
    /// `new_target`, so the new generation's ABR never took its link. A
    /// WiFi probe undone there doubled the wait, and the cable taking over
    /// kept it: the step up came 60 s after the last change, not 30.
    #[tokio::test]
    async fn a_session_kept_through_a_restart_is_on_the_new_abrs_link() {
        let shared = SharedControl::new(0, 20_000_000);
        shared.pairing.lock().required = false;
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: 19894,
            decoder_caps: CAP_DECODE_H264,
            feature_caps: 0,
            screen_px_w: 1920,
            screen_px_h: 1080,
            screen_pt_w: 960,
            screen_pt_h: 540,
            refresh_hz: 60,
            device_name: "wifi test".into(),
            device_id: 0,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let wifi = PeerId::udp("127.0.0.1:19894".parse().unwrap());
        let accepted = shared
            .session
            .lock()
            .handle_control(wifi, 0, hello, &config, now());
        assert!(accepted.new_target.is_some());
        // The pipeline restarts: the next generation's controller.
        let mut state = loop_state();
        state.abr = AbrController::new(50_000_000, true);
        state.abr.encoder_reopens(true);
        resume_session(&shared, &mut state.abr);
        assert_eq!(shared.session.lock().peer(), Some(wifi));
        // Over WiFi: down at 0 s, a probe up at 30 s, undone at 32 s.
        let t0 = Instant::now();
        let mut report = ReceiverReport::default();
        let mut changes = Vec::new();
        let mut feed = |state: &mut LoopState, second: u64, lost: u32, usb: bool| {
            report.frags_received += 1_000;
            report.frags_lost += lost;
            let at = t0 + Duration::from_secs(second);
            if state
                .abr
                .on_report(&report, usb.then_some(0), 30, at)
                .changed
            {
                changes.push((second, state.abr.current_bps()));
            }
        };
        feed(&mut state, 0, 100, false);
        for second in 1..31 {
            feed(&mut state, second, 0, false);
        }
        feed(&mut state, 32, 100, false);
        // The cable takes over: its probe waits 30 s, not WiFi's 60.
        accept_usb_session(&mut state).await;
        for second in 33..92 {
            feed(&mut state, second, 0, true);
        }
        assert_eq!(
            changes,
            [
                (0, 12_000_000),
                (30, 15_000_000),
                (32, 12_000_000),
                (62, 15_000_000)
            ]
        );
    }

    /// A new session's reports count from its own start: `act` starts
    /// ABR's clean streak again, or a quick reconnect inherits the old
    /// session's streak and steps up on its first clean report.
    #[tokio::test]
    async fn a_new_session_starts_the_abr_clean_streak_again() {
        let mut state = loop_state();
        state.abr = AbrController::new(20_000_000, true);
        // 14.5 s clean: one more clean report would step up.
        let t0 = Instant::now();
        let mut report = ReceiverReport::default();
        for tick in 0..30 {
            report.frags_received += 500;
            let at = t0 + Duration::from_millis(500 * tick);
            assert!(!state.abr.on_report(&report, None, 30, at).changed);
        }
        accept_usb_session(&mut state).await;
        report.frags_received += 500;
        let at = t0 + Duration::from_secs(15);
        assert!(!state.abr.on_report(&report, Some(0), 30, at).changed);
        assert_eq!(state.abr.current_bps(), 15_000_000);
    }

    /// `act` takes the USB tunnel's drops as the session starts: drops
    /// before its first report and again before the second step down. From
    /// the first report on, only the second counted. (The count is
    /// process-wide and other tests add to it; these are far above it.)
    #[tokio::test]
    async fn a_new_usb_session_counts_tunnel_drops_from_its_start() {
        let mut state = loop_state();
        state.abr = AbrController::new(20_000_000, true);
        accept_usb_session(&mut state).await;
        let t0 = Instant::now();
        let mut report = ReceiverReport::default();
        let mut changes = Vec::new();
        for (tick, drops) in [u64::MAX - 1, u64::MAX].into_iter().enumerate() {
            report.frags_received += 500;
            let at = t0 + Duration::from_millis(500 * tick as u64);
            if state.abr.on_report(&report, Some(drops), 30, at).changed {
                changes.push(state.abr.current_bps());
            }
        }
        assert_eq!(changes, [12_000_000]);
    }

    /// A 0.4 iPad hears the PC's name as soon as it connects, and a new name
    /// while it is. An older one hears only what it knows.
    #[tokio::test]
    // The slot only keeps other tests out; nothing on this test's runtime
    // takes it.
    #[allow(clippy::await_holding_lock)]
    async fn a_connected_ipad_hears_what_the_pc_is_called() {
        use eternal_wire::v2::control::{
            parse_control, FEATURE_COMPUTER, FEATURE_DECK, FEATURE_ONLY_DECK,
        };
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        let buttons = FEATURE_COMPUTER | FEATURE_DECK | FEATURE_ONLY_DECK;
        for features in [FEATURE_COMPUTER, buttons, 0] {
            let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
            // Buttons are only for a paired device.
            let token = shared.pairing.lock().token();
            shared.computer.choose("Main PC");
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: false,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            let links = TransportLinks::new(socket, &shared);
            let (tx, _supervisor_rx) = std_mpsc::channel();
            let supervisor = StreamSupervisor { tx, generation: 1 };
            let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let ipad = PeerId::udp(client.local_addr().unwrap());
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: 1,
                listen_port: 9,
                decoder_caps: CAP_DECODE_H264,
                feature_caps: features,
                screen_px_w: 2420,
                screen_px_h: 1668,
                screen_pt_w: 1210,
                screen_pt_h: 834,
                refresh_hz: 120,
                device_name: "name test".into(),
                device_id: 0,
                preferred_fps: 0,
                auth_token: token,
                pairing_code: 0,
            });
            let actions = shared
                .session
                .lock()
                .handle_control(ipad, 0, hello, &config, now());
            let mut state = loop_state();
            act(actions, &mut state, &links, &shared, &config, &supervisor).await;
            shared.computer.choose("Brother's PC");
            send_computer(&links, &shared).await;
            // The last thing sent, to know that nothing else comes.
            links.send_to(b"end", ipad).await.unwrap();
            let mut heard = Vec::new();
            let mut buffer = [0u8; 2048];
            loop {
                let received = client.recv_from(&mut buffer);
                let (len, _) = tokio::time::timeout(Duration::from_secs(5), received)
                    .await
                    .expect("the host answers")
                    .unwrap();
                if &buffer[..len] == b"end" {
                    break;
                }
                match parse_control(&buffer[..len]) {
                    Ok((_, ControlMessage::HelloAck(_))) => heard.push("answer".to_string()),
                    Ok((_, ControlMessage::Computer(computer))) => heard.push(computer.name),
                    _ => {}
                }
            }
            if features == 0 {
                assert_eq!(heard, ["answer"]);
            } else {
                assert_eq!(heard, ["answer", "Main PC", "Brother's PC"]);
            }
        }
    }

    async fn pointer_link() -> (SharedControl, TransportLinks, tokio::io::DuplexStream) {
        use eternal_wire::v2::control::FEATURE_DRAWS_POINTER;
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
        shared.pairing.lock().required = false;
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let mut links = TransportLinks::new(socket, &shared);
        let cable = PeerId::usb(5);
        let (host_end, mut ipad_end) = tokio::io::duplex(4096);
        let link = link::FramedLink::connect(
            host_end,
            cable,
            std::sync::Arc::clone(&shared.force_next_idr),
        )
        .await
        .unwrap();
        links.adopt_for_test(std::sync::Arc::new(link));
        link::read_preamble(&mut ipad_end).await.unwrap();
        let hello = usb_hello(FEATURE_DRAWS_POINTER);
        shared
            .session
            .lock()
            .handle_control(cable, 0, hello, &config, now());
        assert!(
            shared.session.lock().pointer_session_id().is_some(),
            "a cable counts as answered"
        );
        (shared, links, ipad_end)
    }

    /// A Mirror stream can lose its cursor before the iPad confirms the
    /// first image. The pointer branches run ahead of video in the loop.
    #[cfg(any(windows, target_os = "linux"))]
    #[tokio::test]
    async fn a_cursor_leaving_before_its_first_report_lets_video_through() {
        use crate::capture::pointer::{PointerImage, Position};
        use eternal_wire::v2::control::parse_control;

        let (shared, links, mut ipad) = pointer_link().await;
        let live = crate::supervisor::Publisher::live(&shared);
        shared.pointer.set_shape(
            live,
            PointerImage {
                source_type: 2,
                flags: 0,
                width: 1,
                height: 1,
                hot: (0, 0),
                bytes: vec![255; 4],
            },
        );
        shared.pointer.set_position(
            live,
            Position {
                visible: true,
                x: 12,
                y: 34,
                host_time_us: 0,
            },
        );
        let mut sender = pointer::PointerSender::default();
        let budget = crate::capture::frame_budget_for(shared.effective_fps());
        send_pointer(&mut sender, &links, &shared).await;
        let received = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let bytes = link::read_datagram(&mut ipad).await.unwrap();
                if let Ok((_, ControlMessage::PointerState(state))) = parse_control(&bytes) {
                    break state;
                }
            }
        })
        .await
        .expect("the first position arrived");
        assert_eq!(received.flags, 0);
        assert_ne!(received.shape_id, 0);
        assert!(sender.repeat_due(budget).is_some());
        assert!(!shared.client_draws_pointer());
        shared.pointer.set_withheld(live, true);
        shared.note_pointer_report(received.shape_id);
        sender.refresh(now());
        send_pointer(&mut sender, &links, &shared).await;
        let (shape, position) = pointer_latest(&shared);
        assert!(shape.is_none());
        assert!(!position.unwrap().visible);
        assert_eq!(sender.next_poll(budget, position, None), None);

        shared.pointer.set_withheld(live, false);
        send_pointer(&mut sender, &links, &shared).await;
        let (_, position) = pointer_latest(&shared);
        assert!(position.unwrap().visible);
        assert!(sender
            .next_poll(budget, position, Some(received.shape_id))
            .is_some());
    }

    /// Review r2: the USB tunnel's control queue takes 64 datagrams and
    /// refuses more while its writer is blocked. A 256x256 image is 194
    /// chunks: they went out until the queue filled, the rest were dropped,
    /// and the image counted as sent, so the iPad never had it whole. The
    /// chunks now resume where the link refused them.
    #[tokio::test]
    async fn an_image_larger_than_the_usb_queue_arrives_whole_after_backpressure() {
        use crate::capture::pointer::{PointerImage, Position};
        use eternal_wire::v2::control::parse_control;
        let (shared, links, mut ipad_end) = pointer_link().await;
        let (side, total_bytes) = (256u16, 256usize * 256 * 4);
        let live = crate::supervisor::Publisher::live(&shared);
        let image = PointerImage {
            source_type: 2,
            flags: 0,
            width: side,
            height: side,
            hot: (0, 0),
            bytes: (0..total_bytes).map(|i| i as u8).collect(),
        };
        shared.pointer.set_shape(live, image);
        let position = Position {
            visible: true,
            x: 10,
            y: 10,
            host_time_us: 0,
        };
        shared.pointer.set_position(live, position);
        let chunk_count = total_bytes.div_ceil(eternal_wire::v2::control::POINTER_CHUNK_MAX);
        assert!(chunk_count > 64, "{chunk_count} chunks");

        // Nobody reads the tunnel: the queue fills and refuses the rest.
        let mut sender = pointer::PointerSender::default();
        send_pointer(&mut sender, &links, &shared).await;
        let mut got = vec![false; chunk_count];
        let mut first = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut rounds = 0;
        while got.iter().any(|g| !g) {
            assert!(
                Instant::now() < deadline,
                "only {} of {chunk_count} chunks arrived",
                got.iter().filter(|g| **g).count()
            );
            // Drain what the tunnel holds, then let the sender go on.
            while let Ok(Ok(datagram)) = tokio::time::timeout(
                Duration::from_millis(20),
                link::read_datagram(&mut ipad_end),
            )
            .await
            {
                if let Ok((_, ControlMessage::PointerShape(chunk))) = parse_control(&datagram) {
                    got[chunk.offset as usize / eternal_wire::v2::control::POINTER_CHUNK_MAX] =
                        true;
                }
            }
            if rounds == 0 {
                first = got.iter().filter(|g| **g).count();
            }
            rounds += 1;
            tokio::time::sleep(pointer::SHAPE_RETRY).await;
            send_pointer(&mut sender, &links, &shared).await;
        }
        assert!(
            first < chunk_count,
            "the queue refused some at first ({first} of {chunk_count})"
        );
        assert!(rounds > 1);
    }

    /// Settings > Picture and the stream, over Wi-Fi: the bitrate reaches
    /// Picture, what Picture says reaches the frame rate and the limit, and a
    /// new iPad starts over.
    #[tokio::test]
    // The slot only keeps other tests out; nothing on this test's runtime
    // takes it.
    #[allow(clippy::await_holding_lock)]
    async fn picture_follows_the_connection_and_starts_over_with_the_next_ipad() {
        use crate::picture::{Instead, Picture};
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        let ago = |seconds| Instant::now() - Duration::from_secs(seconds);
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
        shared.pairing.lock().required = false;
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let links = TransportLinks::new(socket, &shared);
        let (tx, _supervisor_rx) = std_mpsc::channel();
        let supervisor = StreamSupervisor { tx, generation: 1 };
        let ipad = PeerId::udp(SocketAddr::from(([127, 0, 0, 1], 9)));
        let hello = |client_nonce| {
            ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce,
                listen_port: 9,
                decoder_caps: CAP_DECODE_H264,
                feature_caps: 0,
                screen_px_w: 2420,
                screen_px_h: 1668,
                screen_pt_w: 1210,
                screen_pt_h: 834,
                refresh_hz: 120,
                device_name: "picture test".into(),
                device_id: 0,
                preferred_fps: 120,
                auth_token: [0; 16],
                pairing_code: 0,
            })
        };
        let report = |frags_received, frags_lost| {
            ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: 1,
                highest_seq: frags_received,
                frames_complete: frags_received,
                frags_received,
                frags_lost,
                ..ReceiverReport::default()
            })
        };
        // A bitrate that climbed to 20 Mbps, as the controller does it.
        let climbed = || {
            let mut abr = AbrController::new(30_000_000, true);
            for half_second in 0..40 {
                let clean = ReceiverReport {
                    stream_epoch: 1,
                    highest_seq: half_second,
                    frags_received: half_second * 100,
                    ..ReceiverReport::default()
                };
                let at = ago(20) + Duration::from_millis(500) * half_second;
                abr.on_report(&clean, None, 30, at);
            }
            assert_eq!(abr.current_bps(), 20_000_000);
            abr
        };
        let mut state = loop_state();
        let hears = async |state: &mut LoopState, message| {
            let id = shared.session.lock().session_id().unwrap_or(0);
            let id = if matches!(message, ControlMessage::Hello2(_)) {
                0
            } else {
                id
            };
            let actions = shared
                .session
                .lock()
                .handle_control(ipad, id, message, &config, now());
            act(actions, state, &links, &shared, &config, &supervisor).await;
        };

        shared.target_fps.store(120, Ordering::SeqCst);
        shared.picture.lock().choose(Some(Picture::Smoother));
        shared.picture.lock().stream_started(15_000_000);
        hears(&mut state, hello(1)).await;
        assert_eq!(config.stream_config().fps, 120);
        // It dipped a moment ago, and loses pictures again.
        shared.picture.lock().adapted(12_000_000, ago(20));
        shared.picture.lock().adapted(15_000_000, ago(5));
        hears(&mut state, report(100, 50)).await;
        assert_eq!(state.abr.current_bps(), 10_000_000);
        assert_eq!(shared.picture.lock().instead(), Some(Instead::Connection));
        assert_eq!(shared.effective_fps(), 60);
        assert_eq!(config.stream_config().fps, 60);

        // The connection has been good again for more than a minute.
        {
            let mut picture = shared.picture.lock();
            picture.ipad_connected(ago(120));
            for (bitrate, seconds) in [(12, 100), (15, 95), (12, 90), (15, 85)] {
                picture.adapted(bitrate * 1_000_000, ago(seconds));
            }
        }
        assert_eq!(shared.effective_fps(), 60);
        hears(&mut state, report(200, 50)).await;
        assert_eq!(shared.effective_fps(), 120);

        // Sharper: the step to 20 Mbps fails.
        shared.target_fps.store(60, Ordering::SeqCst);
        shared.bitrate_bps.store(30_000_000, Ordering::SeqCst);
        shared.picture.lock().choose(Some(Picture::Sharper));
        shared.picture.lock().stream_started(15_000_000);
        hears(&mut state, hello(2)).await;
        shared.picture.lock().adapted(20_000_000, ago(5));
        state.abr = climbed();
        hears(&mut state, report(4000, 1000)).await;
        // It isn't tried again while this iPad is connected.
        state.abr = climbed();
        hears(&mut state, report(4100, 0)).await;
        assert_eq!(shared.abr_current_bps.load(Ordering::SeqCst), 15_000_000);
        hears(&mut state, hello(3)).await;
        state.abr = climbed();
        hears(&mut state, report(4100, 0)).await;
        assert_eq!(state.abr.current_bps(), 20_000_000);
    }

    /// A cable pulled while a key and a mouse button are down ends the USB
    /// session, and both go up, as at every other end of a session.
    #[cfg(not(windows))]
    #[tokio::test]
    // The slot only keeps other tests out; nothing on this test's runtime
    // takes it.
    #[allow(clippy::await_holding_lock)]
    async fn a_usb_session_ended_by_its_cable_releases_held_input() {
        use crate::input::{
            recorder, CaptureGeometry, Injection, TouchPhase, KIND_KEY, KIND_MOUSE_ABS, PHASE_BEGAN,
        };
        use eternal_wire::v2::control::{InputEvent, FEATURE_WANTS_INPUT};
        // The session starts and ends through `act`, which uses the fallback slot.
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
        shared.pairing.lock().required = false;
        *shared.capture_geometry.lock() = Some(CaptureGeometry {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
        });
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let links = TransportLinks::new(socket, &shared);
        let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
        let supervisor = StreamSupervisor {
            tx: supervisor_tx,
            generation: 1,
        };
        let mut state = loop_state();
        state.input = shared
            .input
            .begin(std::sync::Arc::clone(&shared.capture_geometry));
        let cable = PeerId::usb(5);
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: 0,
            decoder_caps: CAP_DECODE_H264,
            feature_caps: FEATURE_WANTS_INPUT,
            screen_px_w: 1920,
            screen_px_h: 1080,
            screen_pt_w: 960,
            screen_pt_h: 540,
            refresh_hz: 60,
            device_name: "cable test".into(),
            device_id: 0,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let accepted = shared
            .session
            .lock()
            .handle_control(cable, 0, hello, &config, now());
        act(accepted, &mut state, &links, &shared, &config, &supervisor).await;
        let session_id = shared.session.lock().session_id().unwrap();
        let press = |event_id, kind, keycode| {
            ControlMessage::InputEvent(InputEvent {
                input_ver: 1,
                kind,
                phase: PHASE_BEGAN,
                buttons: 0,
                event_id,
                x_norm: 32768,
                y_norm: 32768,
                pressure_x1000: 0,
                scroll_dx: 0,
                scroll_dy: 0,
                keycode,
                modifiers: 0,
                client_time_us: 0,
                tilt_x: 0,
                tilt_y: 0,
            })
        };
        assert!(!shared.sharp_text.was_touched());
        // A finger that came late puts nothing down, but someone is there.
        let finger = |number, contact| {
            ControlMessage::Fingers(eternal_wire::v2::control::Fingers {
                number,
                client_time_us: 0,
                fingers: vec![eternal_wire::v2::control::Finger {
                    contact,
                    phase: eternal_wire::v2::control::FingerPhase::Down,
                    x_norm: 32768,
                    y_norm: 32768,
                    radius: 0,
                }],
            })
        };
        let mut late =
            shared
                .session
                .lock()
                .handle_control(cable, session_id, finger(1, 0), &config, now());
        late.input_late = true;
        act(late, &mut state, &links, &shared, &config, &supervisor).await;
        assert!(shared.sharp_text.was_touched(), "no moment to change it");
        for event in [press(1, KIND_KEY, 0x04), press(2, KIND_MOUSE_ABS, 0)] {
            let pressed =
                shared
                    .session
                    .lock()
                    .handle_control(cable, session_id, event, &config, now());
            act(pressed, &mut state, &links, &shared, &config, &supervisor).await;
        }
        assert!(shared.sharp_text.was_touched(), "no moment to change it");
        // Windows takes input on the input thread.
        let injected = |count: usize| {
            let started = Instant::now();
            while recorder::peek().len() < count && started.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(1));
            }
            recorder::take()
        };
        assert!(matches!(
            injected(3).as_slice(),
            [
                Injection::KeyDown { .. },
                Injection::MoveAbs { .. },
                Injection::LeftDown { .. }
            ]
        ));

        let touched =
            shared
                .session
                .lock()
                .handle_control(cable, session_id, finger(2, 1), &config, now());
        act(touched, &mut state, &links, &shared, &config, &supervisor).await;
        let phase = |injection: &Injection| match injection {
            Injection::Touch(touch) => Some(touch.phase),
            _ => None,
        };
        assert_eq!(phase(&injected(1)[0]), Some(TouchPhase::Down));

        let unplugged = shared.session.lock().link_lost(cable.link);
        assert!(unplugged.client_lost);
        act(unplugged, &mut state, &links, &shared, &config, &supervisor).await;
        assert!(shared.session.lock().session_id().is_none());
        // A finger may have been named again before its end.
        let started = Instant::now();
        let mut ended = Vec::new();
        while !ended.contains(&Injection::TouchGone) {
            assert!(started.elapsed() < Duration::from_secs(5), "{ended:?}");
            ended.extend(injected(1));
        }
        ended.retain(|i| phase(i) != Some(TouchPhase::Move));
        assert!(matches!(
            ended.as_slice(),
            [
                Injection::KeyUp { .. },
                Injection::LeftUp { .. },
                Injection::TouchGone
            ]
        ));
    }

    /// A UDP session that asked for repairs, started at `start` and with a
    /// picture a second later.
    fn repairable_session(shared: &SharedControl, peer: SocketAddr, start: Instant) -> u32 {
        let config = SharedConfigSource {
            shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: peer.port(),
            decoder_caps: CAP_DECODE_H264,
            feature_caps: FEATURE_SUPPORTS_NACK,
            screen_px_w: 1920,
            screen_px_h: 1080,
            screen_pt_w: 960,
            screen_pt_h: 540,
            refresh_hz: 60,
            device_name: "repair hold test".into(),
            device_id: 0,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let mut session = shared.session.lock();
        let actions = session.handle_control(PeerId::udp(peer), 0, hello, &config, start);
        *shared.target_addr.lock() = actions.new_target.unwrap();
        let session_id = session.session_id().unwrap();
        let report = ControlMessage::ReceiverReport(ReceiverReport {
            frames_complete: 60,
            ..ReceiverReport::default()
        });
        session.handle_control(
            PeerId::udp(peer),
            session_id,
            report,
            &config,
            start + Duration::from_secs(1),
        );
        session_id
    }

    /// Serves one NACK from `client` while a frame of three fragments is
    /// paced, and returns the shared state once pacing ends, with what
    /// reached the client.
    async fn nack_while_pacing(
        socket: UdpSocket,
        client: &UdpSocket,
        shared: &SharedControl,
        session_id: u32,
    ) -> Vec<Vec<u8>> {
        let host = socket.local_addr().unwrap();
        let mut state = loop_state();
        let fragments = (0..3)
            .map(|frag_index| {
                let mut original = vec![0xAB; MEDIA_HEADER_SIZE + 1];
                MediaHeader {
                    session_id,
                    stream_epoch: 1,
                    frame_seq: 9,
                    frag_index,
                    frag_count: 3,
                    is_keyframe: false,
                    is_retransmit: false,
                    capture_ts_us: 1234,
                    payload_len: 1,
                }
                .encode_into(&mut original);
                original
            })
            .collect();
        state.retransmit_ring.insert(1, 9, fragments);
        let (end_pacing, paced) = tokio::sync::oneshot::channel::<()>();
        let pacing = tokio::spawn({
            let shared = shared.clone();
            async move {
                let config = SharedConfigSource {
                    shared: &shared,
                    stream_epoch: 1,
                    pen_available: false,
                    listen: SocketAddr::from(([127, 0, 0, 1], 0)),
                };
                let links = TransportLinks::new(socket, &shared);
                let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
                let supervisor = StreamSupervisor {
                    tx: supervisor_tx,
                    generation: 1,
                };
                let mut waiting = WaitingControl::default();
                repair_while_pacing(
                    &links,
                    &mut state,
                    &shared,
                    &config,
                    &supervisor,
                    async {
                        let _ = paced.await;
                    },
                    &mut waiting,
                )
                .await;
                waiting
            }
        });
        let nack = ControlMessage::Nack(Nack {
            stream_epoch: 1,
            frame_seq: 9,
            frag_count: 3,
            missing: vec![1],
        });
        client
            .send_to(&encode_control(session_id, 7, &nack), host)
            .await
            .unwrap();
        let mut received = Vec::new();
        let mut buffer = [0; 2048];
        while let Ok(Ok((len, _))) =
            tokio::time::timeout(Duration::from_millis(300), client.recv_from(&mut buffer)).await
        {
            received.push(buffer[..len].to_vec());
        }
        assert!(!pacing.is_finished(), "pacing ended early");
        end_pacing.send(()).unwrap();
        let waiting = pacing.await.unwrap();
        assert!(
            waiting.client.is_empty() && waiting.others.is_empty(),
            "the NACK was deferred"
        );
        received
    }

    /// A held session's first packet back can be a NACK for a frame that
    /// is still being paced out. Being heard carries the session on with an
    /// IDR, for the picture the stall damaged: the encoder must be asked for
    /// it, not only the fragment resent.
    #[tokio::test]
    async fn a_nack_while_pacing_that_ends_a_hold_asks_the_encoder_for_an_idr() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
        shared.pairing.lock().required = false;
        let now = Instant::now();
        let session_id = repairable_session(
            &shared,
            client.local_addr().unwrap(),
            now - Duration::from_secs(5),
        );
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let held = shared
            .session
            .lock()
            .tick(&config, false, now - Duration::from_millis(500));
        assert!(held.release_input && shared.session.lock().on_hold());
        shared.force_next_idr.store(false, Ordering::SeqCst);

        let received = nack_while_pacing(socket, &client, &shared, session_id).await;
        assert_eq!(received.len(), 1, "one repair");
        let (header, _) = MediaHeader::decode(&received[0]).unwrap();
        assert!(header.is_retransmit && (header.frame_seq, header.frag_index) == (9, 1));
        assert!(!shared.session.lock().on_hold());
        assert!(
            shared.force_next_idr.load(Ordering::SeqCst),
            "the resume IDR never reached the encoder"
        );
    }

    /// An iPad knows this computer by the name it announces and by the one it
    /// says when a device connects. A name too long to announce is cut in
    /// both, between characters; a PC's is never longer than 15.
    #[test]
    fn a_long_computer_name_is_announced_and_said_alike() {
        use crate::discovery::{announced_names, full_hostname, TEST_HOSTNAME};
        let long = "Studio-MacBook-Pro-in-the-back-office-upstairs";
        // 3 bytes each: a cut by bytes alone falls inside one.
        let wide = format!("a{}", "机".repeat(20));
        for (name, says) in [
            ("DESKTOP-1A2B3C4", "DESKTOP-1A2B3C4"),
            (long, &long[..42]),
            (&wide, &wide[..40]),
        ] {
            TEST_HOSTNAME.set(Some(name.into()));
            let shared = SharedControl::new(9876, 15_000_000);
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: false,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            assert_eq!(config.host_name(), says);
            let (_, instance) = announced_names();
            assert_eq!(instance, format!("EternalMonitor ({says})"));
            // What a name in DNS holds, with a second computer's " (2)".
            assert!(instance.len() + " (2)".len() <= 63);
            assert_eq!(
                full_hostname().as_deref(),
                Some(name),
                "for the log clean-up"
            );
            TEST_HOSTNAME.set(None);
        }
    }

    /// A Mac names only what works at that moment, and says it is locked
    /// rather than dropping its controls.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_names_only_what_works_now() {
        use crate::capture::recovery::CaptureBlock;
        use crate::input::InputBlocked;
        use eternal_wire::v2::control::{
            HOSTCAP_AUDIO, HOSTCAP_KEYBOARD, HOSTCAP_MAC, HOSTCAP_PEN, HOSTCAP_POINTER,
            HOSTCAP_USB, NOTICE_NONE, NOTICE_NO_DISPLAY, NOTICE_PC_LOCKED,
            NOTICE_SCREEN_RECORDING_OFF,
        };
        let all = HOSTCAP_AUDIO | HOSTCAP_KEYBOARD | HOSTCAP_PEN | HOSTCAP_POINTER | HOSTCAP_USB;
        let control = HOSTCAP_KEYBOARD | HOSTCAP_PEN;
        let picture = HOSTCAP_USB | HOSTCAP_MAC;
        let base = picture | HOSTCAP_AUDIO;
        for (blocked, capture, caps, notice) in [
            (None, None, base | control, NOTICE_NONE),
            (Some(InputBlocked::NoPermission), None, base, NOTICE_NONE),
            (
                Some(InputBlocked::ScreenLocked),
                None,
                base | control,
                NOTICE_PC_LOCKED,
            ),
            (
                None,
                Some(CaptureBlock::ScreenRecordingDenied),
                picture,
                NOTICE_SCREEN_RECORDING_OFF,
            ),
            (
                None,
                Some(CaptureBlock::NoDisplay),
                base | control,
                NOTICE_NO_DISPLAY,
            ),
        ] {
            assert_eq!(this_mac_caps(all, blocked, capture), caps);
            let mut shared = SharedControl::new(9876, 15_000_000);
            shared.this_mac = true;
            *shared.input_blocked.lock() = blocked;
            *shared.capture_block.lock() = capture;
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: true,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            assert_eq!(config.notice(), notice);
            let live = config.host_caps();
            assert_eq!(live & HOSTCAP_MAC, HOSTCAP_MAC);
            assert_eq!(live & control, caps & control);
            assert_eq!(live & HOSTCAP_POINTER, 0);
        }
        // Automation, which controls nothing, answers as it always did.
        let shared = SharedControl::new(9876, 15_000_000);
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: true,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        assert_eq!(config.host_caps() & HOSTCAP_MAC, 0);
        assert_eq!(config.host_caps() & HOSTCAP_POINTER, HOSTCAP_POINTER);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_pen_grant_alone_never_advertises_a_pencil_hold() {
        use crate::capture::linux::{self, Access};
        use eternal_wire::v2::control::{MORE_LINUX, MORE_PENCIL_HOLD};
        let mut shared = SharedControl::new(9876, 15_000_000);
        linux::install(&mut shared, None, &Default::default()).unwrap();
        let host = shared.linux.as_ref().unwrap();
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: true,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        for input in [false, true, false] {
            *host.access.lock() = Some(Access {
                input,
                pen: true,
                deck: true,
                ..Default::default()
            });
            assert_eq!(
                config.more(),
                MORE_LINUX | if input { MORE_PENCIL_HOLD } else { 0 }
            );
        }
    }

    /// Fingers reach the PC only where its screen is shown.
    #[cfg(not(windows))]
    #[test]
    fn a_graphics_tablet_has_no_touchscreen() {
        let mut shared = SharedControl::new(9876, 15_000_000);
        let _input = shared.input.begin(Default::default());
        for (tablet_mode, more) in [(false, eternal_wire::v2::control::MORE_TOUCH), (true, 0)] {
            shared.tablet_mode = tablet_mode;
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: true,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            assert_eq!(
                config.more(),
                more | eternal_wire::v2::control::MORE_PENCIL_HOLD,
                "tablet {tablet_mode}"
            );
        }
    }

    /// While the lock screen or a permission prompt keeps Windows from
    /// letting capture work, every heartbeat tells the iPad the PC is locked.
    /// Once capture works again, heartbeats say nothing more.
    #[test]
    fn heartbeats_say_the_pc_is_locked_while_a_secure_screen_blocks_capture() {
        use crate::capture::recovery::{
            note_capture_resumed, run_until_unblocked, CaptureBlock, CaptureUnavailable,
        };
        use eternal_wire::v2::control::{NOTICE_NONE, NOTICE_PC_LOCKED};
        let shared = SharedControl::new(9876, 15_000_000);
        shared.pairing.lock().required = false;
        let now = Instant::now();
        repairable_session(&shared, "127.0.0.1:50000".parse().unwrap(), now);
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let notices = || {
            let actions = shared.session.lock().tick(&config, true, now);
            actions
                .replies
                .iter()
                .filter_map(|(_, bytes)| match parse_control(bytes) {
                    Ok((_, ControlMessage::Heartbeat(heartbeat))) => Some(heartbeat.notice),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(notices(), [NOTICE_NONE]);
        // Windows answers duplication with E_ACCESSDENIED until the user is
        // back on the desktop.
        let mut attempts = 0;
        let mut while_blocked = Vec::new();
        let publisher = crate::supervisor::Publisher::live(&shared);
        let result = run_until_unblocked(
            publisher,
            |_| {
                attempts += 1;
                if attempts < 3 {
                    Err(CaptureUnavailable {
                        block: CaptureBlock::from_hresult(0x8007_0005_u32 as i32).unwrap(),
                        detail: "Access is denied".into(),
                    }
                    .into())
                } else {
                    Ok(())
                }
            },
            |_| {
                while_blocked.extend(notices());
                true
            },
        );
        assert!(result.is_ok());
        assert_eq!(while_blocked, [NOTICE_PC_LOCKED, NOTICE_PC_LOCKED]);
        note_capture_resumed(publisher);
        assert_eq!(notices(), [NOTICE_NONE]);
    }

    /// On Windows 10 without the display driver a Second screen session
    /// mirrors, and its heartbeats tell the iPad why. Windows 11, and
    /// Windows 10 with the driver, start the second screen with no such
    /// notice.
    #[test]
    fn heartbeats_say_second_screen_needs_windows_11_on_windows_10() {
        use eternal_wire::v2::control::{NOTICE_NONE, NOTICE_SECOND_SCREEN_NEEDS_WINDOWS_11};
        for (build, installed, step, notice) in [
            (
                19045,
                false,
                second_screen::Step::Nothing,
                NOTICE_SECOND_SCREEN_NEEDS_WINDOWS_11,
            ),
            (19045, true, second_screen::Step::Attach, NOTICE_NONE),
            (26200, true, second_screen::Step::Attach, NOTICE_NONE),
        ] {
            let shared = SharedControl::new(9876, 15_000_000);
            shared.pairing.lock().required = false;
            *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
            *shared.vdd_status.lock() = VddStatus::WaitingForClient;
            second_screen::note_windows(&shared, Some(build), false, installed);
            let now = Instant::now();
            repairable_session(&shared, "127.0.0.1:50000".parse().unwrap(), now);
            let config = SharedConfigSource {
                shared: &shared,
                stream_epoch: 1,
                pen_available: false,
                listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            };
            let notices = || {
                let actions = shared.session.lock().tick(&config, true, now);
                actions
                    .replies
                    .iter()
                    .filter_map(|(_, bytes)| match parse_control(bytes) {
                        Ok((_, ControlMessage::Heartbeat(heartbeat))) => Some(heartbeat.notice),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(notices(), [NOTICE_NONE], "{build} {installed}");
            assert_eq!(
                second_screen::next_step(&shared, now),
                step,
                "{build} {installed}"
            );
            assert_eq!(notices(), [notice], "{build} {installed}");
        }
    }

    /// A screen Windows won't share from this graphics card: the heartbeats
    /// say so once it has lasted 2 s, and in Second screen mode, once the
    /// second screen failed, that the main screen it fell back to can't be
    /// shared either. While the second screen still starts, the mirror's
    /// notice stays.
    #[test]
    fn heartbeats_say_which_screen_this_graphics_card_cannot_share() {
        use crate::capture::recovery::CaptureBlock;
        use crate::control::{CaptureTarget, VddStatus};
        use eternal_wire::v2::control::{
            NOTICE_NONE, NOTICE_SECOND_SCREEN_UNSUPPORTED_GPU, NOTICE_UNSUPPORTED_GPU,
        };
        let shared = SharedControl::new(9876, 15_000_000);
        shared.pairing.lock().required = false;
        let now = Instant::now();
        repairable_session(&shared, "127.0.0.1:50000".parse().unwrap(), now);
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let notices = || {
            let actions = shared.session.lock().tick(&config, true, now);
            actions
                .replies
                .iter()
                .filter_map(|(_, bytes)| match parse_control(bytes) {
                    Ok((_, ControlMessage::Heartbeat(heartbeat))) => Some(heartbeat.notice),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        *shared.capture_block.lock() = Some(CaptureBlock::UnsupportedOnThisGpu);
        assert_eq!(notices(), [NOTICE_NONE], "a refusal that just began");
        *shared.gpu_refused_since.lock() = Some(Instant::now() - Duration::from_secs(3));
        assert_eq!(notices(), [NOTICE_UNSUPPORTED_GPU]);
        *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
        *shared.vdd_status.lock() = VddStatus::Attaching;
        assert_eq!(notices(), [NOTICE_UNSUPPORTED_GPU], "still starting");
        for failed in [VddStatus::Failed, VddStatus::TaskFailed] {
            *shared.vdd_status.lock() = failed;
            assert_eq!(
                notices(),
                [NOTICE_SECOND_SCREEN_UNSUPPORTED_GPU],
                "{failed:?}"
            );
        }
        *shared.capture_block.lock() = None;
        assert_eq!(notices(), [NOTICE_NONE]);
        assert_eq!(*shared.gpu_refused_since.lock(), None);
    }

    /// A NACK of a session that ended for liveness, while another frame is
    /// paced, is answered with the goodbye, as any of its late packets is.
    #[tokio::test]
    async fn a_nack_while_pacing_from_a_session_ended_for_liveness_gets_the_goodbye() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let shared = SharedControl::new(socket.local_addr().unwrap().port(), 15_000_000);
        shared.pairing.lock().required = false;
        let now = Instant::now();
        let session_id = repairable_session(
            &shared,
            client.local_addr().unwrap(),
            now - Duration::from_secs(15),
        );
        let config = SharedConfigSource {
            shared: &shared,
            stream_epoch: 1,
            pen_available: false,
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
        };
        let expired = shared
            .session
            .lock()
            .tick(&config, false, now - Duration::from_secs(2));
        assert!(expired.client_lost && expired.goodbye.is_some());

        let received = nack_while_pacing(socket, &client, &shared, session_id).await;
        let replies: Vec<_> = received
            .iter()
            .map(|bytes| parse_control(bytes).unwrap())
            .map(|(header, message)| (header.session_id, message))
            .collect();
        assert_eq!(
            replies,
            [(
                session_id,
                ControlMessage::Bye(eternal_wire::v2::control::ByeReason::Error)
            )]
        );
    }

    /// Windows holds the input thread inside a still Pencil's refresh. The
    /// loop takes the capture rect for every input datagram, so a refresh
    /// that kept it while Windows held the call stopped the loop at the
    /// iPad's next touch: no heartbeats, no HELLO answers, no goodbye.
    #[test]
    fn a_pen_refresh_windows_holds_never_stops_the_loop() {
        use crate::input::{CaptureGeometry, InputThread, Sink, KIND_KEY, PHASE_BEGAN};
        use eternal_wire::v2::control::{HelloStatus, InputEvent, FEATURE_WANTS_INPUT};
        // The loop's session starts through `act`, which uses the fallback slot.
        let _slot = crate::diagnostics::tests::FALLBACK_SLOT.lock();

        /// Holds the first refresh until told to go on.
        struct StuckRefresh {
            entered: Option<std_mpsc::Sender<()>>,
            hold: Option<std_mpsc::Receiver<()>>,
        }
        impl Sink for StuckRefresh {
            fn relay(&mut self, _: u32, _: &InputEvent, _: CaptureGeometry, _: bool) {}
            fn reset(&mut self) {}
            fn keep_alive(&mut self, _: Option<CaptureGeometry>) {
                if let Some(entered) = self.entered.take() {
                    let _ = entered.send(());
                }
                if let Some(hold) = self.hold.take() {
                    let _ = hold.recv();
                }
            }
            fn pen_available(&self) -> bool {
                true
            }
            fn spaced_until(&self) -> Option<Instant> {
                None
            }
            fn tick_needed(&self) -> bool {
                true
            }
        }

        let ipad = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        ipad.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|s| s.local_addr())
            .unwrap()
            .port();
        let host = SocketAddr::from(([127, 0, 0, 1], port));
        let (entered_tx, entered) = std_mpsc::channel();
        let (go, hold) = std_mpsc::channel();
        let mut shared = SharedControl::new(port, 15_000_000);
        shared.input = std::sync::Arc::new(InputThread::with_fake(move || StuckRefresh {
            entered: Some(entered_tx),
            hold: Some(hold),
        }));
        shared.pairing.lock().required = false;
        shared.running.store(true, Ordering::SeqCst);
        *shared.capture_geometry.lock() = Some(CaptureGeometry {
            left: 0,
            top: 0,
            width: 1280,
            height: 720,
        });
        let (nal_tx, nal_rx) = mpsc::channel(4);
        let control = shared.clone();
        let transport = std::thread::spawn(move || {
            let (_audio_tx, audio_rx) = mpsc::channel(4);
            let (supervisor_tx, _supervisor_rx) = std_mpsc::channel();
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(start_sender(
                    nal_rx,
                    audio_rx,
                    port,
                    control,
                    supervisor_tx,
                    1,
                ))
                .unwrap();
        });
        // The refresh ticks from the stream's start; Windows holds it.
        entered
            .recv_timeout(Duration::from_secs(30))
            .expect("the input thread refreshes the pen");

        let mut msg_seq = 0;
        let mut send = |session_id, message: &ControlMessage| {
            msg_seq += 1;
            ipad.send_to(&encode_control(session_id, msg_seq, message), host)
                .unwrap();
        };
        let heard = |until: Instant| {
            let mut messages = Vec::new();
            let mut bytes = [0u8; 2048];
            while Instant::now() < until {
                if let Ok((len, _)) = ipad.recv_from(&mut bytes) {
                    if let Ok((_, message)) = parse_control(&bytes[..len]) {
                        messages.push(message);
                    }
                }
            }
            messages
        };
        let hello = ControlMessage::Hello2(Hello2 {
            proto_min: 2,
            proto_max: 2,
            client_nonce: 1,
            listen_port: 0,
            decoder_caps: CAP_DECODE_H264,
            feature_caps: FEATURE_WANTS_INPUT,
            screen_px_w: 1280,
            screen_px_h: 720,
            screen_pt_w: 1280,
            screen_pt_h: 720,
            refresh_hz: 60,
            device_name: "Pen refresh test".into(),
            device_id: 1,
            preferred_fps: 0,
            auth_token: [0; 16],
            pairing_code: 0,
        });
        let started = Instant::now();
        let session_id = loop {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "no HELLO answer"
            );
            send(0, &hello);
            let accepted = heard(Instant::now() + Duration::from_millis(200))
                .into_iter()
                .find_map(|message| match message {
                    ControlMessage::HelloAck(ack) if ack.status == HelloStatus::Ok => {
                        Some(ack.session_id)
                    }
                    _ => None,
                });
            if let Some(id) = accepted {
                break id;
            }
        };

        // The iPad keeps typing while Windows holds the refresh; the loop
        // keeps its heartbeats going. A stopped loop sends none however long
        // this waits; a slow computer only takes longer.
        let mut watch = beat::Watch::default();
        let mut verdicts = Vec::new();
        let mut heartbeats = 0;
        let until = Instant::now() + Duration::from_secs(30);
        let mut event_id = 0;
        while heartbeats < 3 && Instant::now() < until {
            event_id += 1;
            send(
                session_id,
                &ControlMessage::InputEvent(InputEvent {
                    input_ver: 1,
                    kind: KIND_KEY,
                    phase: PHASE_BEGAN,
                    buttons: 0,
                    event_id,
                    x_norm: 0,
                    y_norm: 0,
                    pressure_x1000: 0,
                    scroll_dx: 0,
                    scroll_dy: 0,
                    keycode: 0x01,
                    modifiers: 0,
                    client_time_us: 0,
                    tilt_x: 0,
                    tilt_y: 0,
                }),
            );
            heartbeats += heard(Instant::now() + Duration::from_millis(100))
                .iter()
                .filter(|message| matches!(message, ControlMessage::Heartbeat(_)))
                .count();
            verdicts.extend(watch.check(
                shared.transport_beat.read(),
                crate::clock::host_now_us() / 1000,
            ));
        }
        if heartbeats < 3 {
            // Let a stuck loop go, so the test ends.
            let _ = go.send(());
        }
        assert!(
            heartbeats >= 3,
            "heartbeats while Windows held the refresh: {heartbeats}, the loop: {verdicts:?}"
        );
        shared.stop();
        drop(nal_tx);
        transport.join().unwrap();
        let _ = go.send(());
    }

    #[test]
    fn a_failed_send_names_the_link_and_repeats_identically() {
        let out = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<u8>::new()));
        struct Sink(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let writer = std::sync::Arc::clone(&out);
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_target(false)
            .with_writer(move || Sink(std::sync::Arc::clone(&writer)))
            .finish();
        let error = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        crate::logging::prepare_log_capture();
        tracing::subscriber::with_default(subscriber, || {
            log_send_failed(LinkId::Usb { device_id: 3 }, &error);
            log_send_failed(LinkId::Usb { device_id: 3 }, &error);
            log_send_failed(LinkId::Udp, &error);
        });
        let text = String::from_utf8(out.lock().clone()).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert_eq!(lines[0], lines[1], "the collapser needs identical lines");
        assert_eq!(
            lines[0].trim(),
            "WARN UDP send failed link=usb error=connection reset"
        );
        assert_eq!(
            lines[2].trim(),
            "WARN UDP send failed link=wifi error=connection reset"
        );
    }
}
