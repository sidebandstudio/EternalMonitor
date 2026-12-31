use crate::transport::link::PeerId;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc};

use parking_lot::Mutex;
use tracing::warn;

pub const DEFAULT_TARGET_FPS: u32 = 60;

/// The PC was a graphics tablet, and an iPad came whose app can't be one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabletLeft {
    /// Whom the home page tells. None for a browser.
    pub ipad: Option<u64>,
}

/// Keep an external speaker choice through a capture restart. A click in
/// the app supersedes it, even when two clicks fall between audio polls.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(crate) struct LinuxPlayback {
    pub speaker_session: Option<u32>,
    pub revision: u64,
}

#[derive(Clone)]
pub struct SharedControl {
    pub running: Arc<AtomicBool>,
    /// The user's MAXIMUM bitrate (the GUI slider) — the ABR ceiling.
    pub bitrate_bps: Arc<AtomicU32>,
    /// What the encoder should currently produce: the ABR controller's pick,
    /// always <= `bitrate_bps`. The encoder reopens its session when this
    /// changes for hardware encoders. libx264 reconfigures the open context.
    pub abr_current_bps: Arc<AtomicU32>,
    /// The open encoder session takes a new bitrate only by reopening (AMF,
    /// libx265, or a session that refused a change in place), which costs a
    /// stutter and an IDR, so ABR steps up less often for it.
    pub encoder_reopens_for_bitrate: Arc<AtomicBool>,
    pub target_fps: Arc<AtomicU32>,
    /// The picture chosen in Settings, which `target_fps` and `bitrate_bps`
    /// give way to on a slow connection (see `picture`).
    pub picture: Arc<Mutex<crate::picture::LivePicture>>,
    pub client_preferred_fps: Arc<AtomicU32>,
    pub encoder_input: Arc<Mutex<crate::encoder::input::EncoderInput>>,
    pub max_dgram: Arc<AtomicU32>,
    pub target_addr: Arc<Mutex<PeerId>>,
    /// Set when the client needs a keyframe: a new session, a keyframe request
    /// or frames dropped on a USB link. The encoder clears it on the next
    /// frame and forces an IDR, reopening AMF sessions because AMF ignores
    /// per-frame keyframe requests (see `encoder::ignores_forced_keyframes`).
    pub force_next_idr: Arc<AtomicBool>,
    /// Capture generation, virtual screen, SDR reference white in nits (0 for BGRA).
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) display_monitor: Arc<Mutex<Option<(u64, bool, u32)>>>,
    /// Capture timestamp of the last NVENC key picture, for DXGI stills.
    #[cfg(windows)]
    pub(crate) desktop_key_picture: Arc<Mutex<Option<std::time::Instant>>>,
    /// When the encoder made its last needed key picture (`clock`, ms). It
    /// starts coarse, so capture sends a still desktop a few times after it.
    #[cfg(target_os = "macos")]
    pub key_picture_ms: Arc<AtomicU64>,
    /// Encoder name override from the Settings tab, applied on next pipeline restart.
    /// `None` means use auto-detected encoder from GpuInfo.
    pub encoder_override: Arc<Mutex<Option<String>>>,
    /// The DXGI adapter of the encoder that streams, for waking it when an
    /// iPad looks for PCs (see `gpu_wake`): set at each encoder open and
    /// when a late detection is adopted, None for a CPU encoder or one on
    /// a card detection didn't choose.
    pub wake_adapter: Arc<Mutex<Option<u32>>>,
    /// Another device on the network has looked for this PC, as the iPad app
    /// does while it isn't connected. Never on a Mac.
    pub ipad_looks: Arc<AtomicBool>,
    /// Which display output the capture loop should duplicate, applied on next pipeline
    /// restart. `PrimaryAuto` mirrors the primary monitor (today's behavior).
    pub capture_target: Arc<Mutex<CaptureTarget>>,
    /// The UI can request a switch, but only a new generation can change
    /// the kind of session this transport accepts.
    pub tablet_requested: Arc<AtomicBool>,
    /// The display a graphics tablet maps to. Apart from `capture_target`:
    /// choosing where to draw must not change which screen is shared.
    pub tablet_target: Arc<Mutex<CaptureTarget>>,
    /// Numbers each mapping the tablet gets, across stream restarts.
    pub(crate) tablet_mapping: Arc<AtomicU32>,
    pub(crate) tablet_mode: bool,
    /// A graphics tablet's Pencil has a ring around it on the monitor.
    pub mark_pen: Arc<AtomicBool>,
    /// The transport ended the tablet mode, until the window has saved that.
    pub(crate) tablet_left: Arc<Mutex<Option<TabletLeft>>>,
    /// Live status of the managed virtual extended display, surfaced in the GUI so a tester
    /// can see when an Extended-display request silently fell back to the primary monitor.
    pub vdd_status: Arc<Mutex<VddStatus>>,
    /// Why the second screen did not appear, when Windows said, so the GUI
    /// can say what to do. Cleared at each attempt.
    pub vdd_problem: Arc<Mutex<Option<crate::vdd_device::VddProblem>>>,
    /// An iPad's camera for the programs on this PC, once it is started
    /// (never without the private connection).
    pub camera: Arc<std::sync::OnceLock<crate::camera::Camera>>,
    #[cfg(any(windows, target_os = "linux"))]
    pub(crate) microphone: Arc<crate::microphone::Receiver>,
    pub(crate) camera_sessions: Arc<crate::transport::camera::CameraSessions>,
    /// Set while Windows blocks screen capture (lock screen, UAC, a display
    /// it will not duplicate); the GUI explains it instead of a frozen picture.
    pub capture_block: Arc<Mutex<Option<crate::capture::recovery::CaptureBlock>>>,
    /// macOS: what the second screen is doing, for the GUI and the logs.
    #[cfg(target_os = "macos")]
    pub mac_second_screen: Arc<Mutex<crate::virtual_display::SecondScreenStatus>>,
    /// macOS: the user stopped sharing the screen in macOS' own menu, so
    /// streaming is off until they start it again.
    #[cfg(target_os = "macos")]
    pub sharing_stopped: Arc<std::sync::atomic::AtomicBool>,
    /// macOS: the stream keeps failing, and the next try is up to a minute
    /// away (`supervisor::Machine`).
    #[cfg(target_os = "macos")]
    pub waits_a_minute: Arc<std::sync::atomic::AtomicBool>,
    /// macOS: since when `capture_block` is what it is.
    #[cfg(target_os = "macos")]
    pub capture_blocked_since: Arc<Mutex<Option<std::time::Instant>>>,
    /// macOS: the user doesn't let the app onto the local network
    /// (`crate::local_network`).
    #[cfg(target_os = "macos")]
    pub local_network_refused: Arc<std::sync::atomic::AtomicBool>,
    /// The desktop integration outlives individual streams. Each screen
    /// grant and its input target belong to one authenticated viewer.
    #[cfg(target_os = "linux")]
    pub(crate) linux: Option<Arc<crate::capture::linux::Host>>,
    /// macOS: stream and control this Mac, as the app does. Without it, as
    /// in every test, there is only the test pattern and the input recorder.
    #[cfg(target_os = "macos")]
    pub(crate) this_mac: bool,
    /// macOS: the display whose picture the client sees, for its input.
    #[cfg(target_os = "macos")]
    pub(crate) input_display: crate::input::mac::sink::InputDisplay,
    /// macOS: why this Mac can't be controlled right now, if it can't.
    #[cfg(target_os = "macos")]
    pub input_blocked: Arc<Mutex<Option<crate::input::InputBlocked>>>,
    /// Since when the heartbeats have seen Windows refuse the screen from
    /// this graphics card, for their notice (`recovery::heartbeat_notice`).
    pub gpu_refused_since: Arc<Mutex<Option<std::time::Instant>>>,
    /// The stream port between two owners (a generation's transport and the
    /// standby responder), bound and with its queue, so a HELLO2 sent while
    /// it changes hands waits for the next one. The supervisor closes it
    /// when it shuts down.
    pub stream_socket: Arc<Mutex<Option<std::net::UdpSocket>>>,
    /// With `UnsupportedOnThisGpu`: the card the captured screen is wired to
    /// and the switch that would move EternalMonitor onto it.
    pub gpu_diagnosis: Arc<Mutex<Option<crate::gpu_preference::Diagnosis>>>,
    /// Which card the mirrored screen is on, as captures find it, to tell
    /// when Windows moves it to another card while the app runs.
    pub screen_watch: Arc<Mutex<crate::gpu_preference::ScreenWatch>>,
    /// A switch made from that notice, as saved in settings. Capture
    /// records its outcome here; the GUI saves it.
    pub gpu_switch: Arc<Mutex<Option<crate::gpu_preference::SwitchRecord>>>,
    /// This process saved a graphics card change. Windows applies it only
    /// when EternalMonitor starts, so this process's own captures say
    /// nothing about whether it helped (a restart that didn't happen, or
    /// the moments before this process leaves). Set and read under
    /// `gpu_switch`'s lock (`capture::recovery::save_gpu_switch`).
    pub gpu_changed_here: Arc<std::sync::atomic::AtomicBool>,
    /// The graphics cards and screens, for Settings > Advanced. The
    /// GUI reads them on Windows when the section opens.
    pub gpu_facts: Arc<Mutex<Option<crate::gpu_preference::GpuFacts>>>,
    /// An update or a restart handing over to another copy (one at a time).
    pub handoff: crate::handoff::Gate,
    /// The one thread that turns the virtual display on and off, and its
    /// queue.
    pub(crate) vdd_worker: Arc<crate::capture::second_screen::Worker>,
    /// Output owned by the enabled driver, retained across pipeline restarts.
    pub(crate) vdd_output: Arc<Mutex<Option<String>>>,
    /// The second screen's size chosen for each iPad, as saved in the app
    /// data folder (`vdd_settings::RESOLUTION_RECORD`).
    pub vdd_resolutions: Arc<Mutex<crate::vdd_settings::ResolutionMemory>>,
    /// Which way up the second screen stands (Settings > Display), for the
    /// modes written for the driver.
    pub vdd_orientation: Arc<Mutex<crate::vdd_settings::Orientation>>,
    /// What the driver's last start does with the pointer, as kept in the app
    /// data folder (`vdd_settings::CURSOR_RECORD`).
    pub vdd_cursor: Arc<Mutex<crate::vdd_settings::CursorMemory>>,
    /// The modes last written for the driver, and for which iPad; none when
    /// the driver's own modes apply.
    pub vdd_prepared: Arc<Mutex<Option<crate::capture::PreparedModes>>>,
    /// The second screen's size as last seen: the size the app shows.
    pub vdd_live: Arc<Mutex<crate::capture::VddLive>>,
    /// Whether this PC draws the second screen's text sizes at the iPad's own
    /// pixels.
    pub sharp_text: Arc<crate::sharp_text::SharpText>,
    /// The PC's screens and the side the iPad stands on, for the home page.
    pub desk: Arc<crate::arrangement::Desk>,
    /// The refresh rates the PC's monitors keep with the second screen on.
    pub refresh_rates: Arc<crate::refresh_rates::Rates>,
    /// Second screen timing across pipeline restarts: the pending switch onto
    /// it, the grace period after its viewer left, the last driver change.
    pub(crate) second_screen: Arc<Mutex<crate::capture::second_screen::State>>,
    /// Watchdog heartbeats (ms on the process clock, relaxed): the capture
    /// loop's aliveness, the last produced frame, and the last encoded frame.
    /// The supervisor detects wedged/starved stages from these.
    pub hb_capture_loop_ms: Arc<AtomicU64>,
    pub hb_capture_frame_ms: Arc<AtomicU64>,
    pub hb_encode_frame_ms: Arc<AtomicU64>,
    /// The transport loop's heartbeat and the step it was taking, which the
    /// supervisor watches (`transport::beat`).
    pub transport_beat: Arc<crate::transport::beat::Beat>,
    /// Wakes the transport to send a goodbye the PC going down left, and
    /// counts the goodbyes it sent (`crate::power`).
    pub power: Arc<crate::power::Signal>,
    /// What the iPad asks of the screen, and what it hears back.
    pub screen_controls: Arc<crate::screen_controls::ScreenControls>,
    /// The connected device's own settings, and what the window asks of them.
    pub device_settings: Arc<crate::device_settings::DeviceSettings>,
    /// The buttons a device can show (`crate::deck`).
    pub deck: Arc<crate::deck::Deck>,
    /// The user's AI agents, and what they ask.
    pub agents: Arc<crate::agents::Agents>,
    /// The USB cables that are in, and whether the PC dials the iPads there.
    pub cables: Arc<crate::transport::usb::Cables>,
    /// What iPads call this computer.
    pub computer: Arc<crate::computer_name::ComputerName>,
    /// The links of browsers viewing this PC (`transport::browser`).
    #[cfg(feature = "browser-viewer")]
    pub browsers: Arc<crate::transport::browser::BrowserLinks>,
    /// Desktop-space rectangle of the output currently being captured, set by
    /// the capture stage at (re)init. The input relay maps the client's
    /// normalized touch coordinates onto this rect. `None` until the first
    /// capture stage comes up.
    pub capture_geometry: Arc<Mutex<Option<crate::input::CaptureGeometry>>>,
    /// The one thread that hands iPad input to Windows, for every stream
    /// generation of this app.
    pub input: Arc<crate::input::InputThread>,
    /// The user's "prefer HEVC" setting. The encoder switches to an H.265
    /// session only when this is on AND the connected client advertised HEVC
    /// decode in its HELLO2.
    pub hevc_enabled: Arc<AtomicBool>,
    /// Host permission to capture and stream PC audio. The client must also
    /// negotiate FEATURE_WANTS_AUDIO before the audio stage opens an endpoint.
    pub audio_enabled: Arc<AtomicBool>,
    /// This computer goes on playing while the device has its sound.
    pub computer_plays_too: Arc<AtomicBool>,
    #[cfg(target_os = "linux")]
    pub(crate) linux_playback: Arc<Mutex<LinuxPlayback>>,
    /// The session whose device said last whether it plays the sound itself,
    /// and what it said. Older apps never do.
    pub device_plays: Arc<Mutex<Option<(u32, bool)>>>,
    /// The user wants sound that failed for this connection tried again. The
    /// audio stage takes it back.
    pub audio_again: Arc<AtomicBool>,
    /// What the encoder is actually emitting right now (wire `CODEC_*` value),
    /// written on every encoder open and reported in HELLO_ACK/heartbeats.
    pub active_codec: Arc<AtomicU8>,
    /// The rate the encoder actually runs at, when it runs below
    /// `effective_fps` (the direct VideoToolbox encoder thins frames when a
    /// level or tier cannot carry the target). Written on every encoder open
    /// and live rate change; 0 for an encoder that runs at `effective_fps`.
    /// HELLO_ACK/heartbeats advertise it through [`Self::advertised_fps`].
    pub active_fps: Arc<AtomicU32>,
    /// The client session. Lives here (not in the transport task) so a
    /// pipeline restart — crash recovery, virtual-display toggle, settings
    /// change — does NOT force the iPad through a fresh handshake: the new
    /// transport resumes streaming to the same session and the epoch bump
    /// resets the client's reassembly.
    pub session: Arc<Mutex<crate::transport::session::Session>>,
    /// v3, when the `transport_v3` setting turned it on: the session table
    /// and its credential store. `None` is v2, as shipped. Locked before
    /// `session` when both are needed.
    pub v3: Arc<Mutex<Option<crate::transport::v3::V3Runtime>>>,
    pub pairing: Arc<Mutex<crate::pairing::Pairing>>,
    /// Which network the next stream listens on.
    pub listen_on: Arc<Mutex<crate::network::ListenOn>>,
    /// The pointer for an iPad that draws it (see `capture::pointer`).
    pub pointer: Arc<crate::capture::pointer::PointerFeed>,
    /// The session whose iPad reported it holds the pointer image whole
    /// (see [`SharedControl::client_draws_pointer`]).
    pub(crate) pointer_confirmed: Arc<AtomicU32>,
}

/// Who is connected. What is there for a picture (capture, the encoder, the
/// second screen) asks for `Watching`; what is there for any device asks for
/// anything but `Nobody`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Nobody,
    /// A device that shows its buttons and no picture.
    Buttons,
    /// A device with the picture, or one that is a graphics tablet.
    Watching {
        /// Not while its session is on hold after a silence.
        heard: bool,
    },
}

/// Runtime state of the managed virtual extended display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VddStatus {
    /// Not using the managed virtual display (mirroring or a real output).
    Inactive,
    /// Virtual display requested but not yet active because no iPad has connected. The driver
    /// is deliberately left off until a receiver registers, so an idle PC shows no phantom monitor.
    WaitingForClient,
    /// The display is being turned on while the iPad gets the mirror.
    /// Reconnects and disconnects leave the start alone.
    Attaching,
    /// Virtual display enabled and being captured.
    Active,
    /// Virtual display was requested but did not attach — capture fell back to the primary
    /// display. Later connections mirror too, until the user tries again or changes the mode.
    Failed,
    /// The installer-owned task itself failed to execute. Remembered like `Failed`.
    TaskFailed,
}

/// Selects which display output the capture loop duplicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureTarget {
    /// Capture the primary desktop output (the one at (0,0)). Default.
    PrimaryAuto,
    /// Capture the output whose DXGI `DeviceName` matches this string (e.g. `\\.\DISPLAY3`).
    Output(String),
    /// Capture the managed virtual extended display. The capture loop enables the bundled
    /// virtual display driver on demand (so no phantom monitor exists when unused), waits
    /// for its output to appear, and disables it again when the target changes.
    VirtualExtended,
}

/// The `capture_display` settings value that means [`CaptureTarget::VirtualExtended`].
pub const CAPTURE_VIRTUAL_SENTINEL: &str = "virtual";

impl CaptureTarget {
    /// Map the persisted `capture_display` setting to a target (shared by the
    /// GUI and the startup preload so generation 0 already captures the right
    /// display).
    pub fn from_setting(setting: Option<&str>) -> Self {
        match setting {
            Some(s) if s == CAPTURE_VIRTUAL_SENTINEL => CaptureTarget::VirtualExtended,
            Some(name) if !name.is_empty() => CaptureTarget::Output(name.to_string()),
            _ => CaptureTarget::PrimaryAuto,
        }
    }
}

impl SharedControl {
    pub fn new(listen_port: u16, initial_bitrate_bps: u32) -> Self {
        Self {
            pairing: Arc::new(Mutex::new(
                crate::pairing::Pairing::new(
                    true,
                    crate::pairing::new_token().expect("OS entropy for pairing token"),
                )
                .expect("OS entropy for pairing code"),
            )),
            listen_on: Arc::new(Mutex::new(Default::default())),
            pointer: Arc::new(Default::default()),
            pointer_confirmed: Arc::new(AtomicU32::new(0)),
            running: Arc::new(AtomicBool::new(false)),
            bitrate_bps: Arc::new(AtomicU32::new(initial_bitrate_bps)),
            abr_current_bps: Arc::new(AtomicU32::new(initial_bitrate_bps)),
            encoder_reopens_for_bitrate: Arc::new(AtomicBool::new(false)),
            target_fps: Arc::new(AtomicU32::new(DEFAULT_TARGET_FPS)),
            picture: Arc::default(),
            client_preferred_fps: Arc::new(AtomicU32::new(0)),
            encoder_input: Arc::new(Mutex::new(Default::default())),
            max_dgram: Arc::new(AtomicU32::new(eternal_wire::v2::MAX_DGRAM_SIZE as u32)),
            target_addr: Arc::new(Mutex::new(PeerId::udp(SocketAddr::from((
                [0, 0, 0, 0],
                listen_port,
            ))))),
            force_next_idr: Arc::new(AtomicBool::new(false)),
            #[cfg(any(windows, target_os = "linux"))]
            display_monitor: Arc::default(),
            #[cfg(windows)]
            desktop_key_picture: Default::default(),
            #[cfg(target_os = "macos")]
            key_picture_ms: Default::default(),
            encoder_override: Arc::new(Mutex::new(None)),
            wake_adapter: Arc::new(Mutex::new(None)),
            ipad_looks: Arc::new(AtomicBool::new(false)),
            capture_target: Arc::new(Mutex::new(CaptureTarget::PrimaryAuto)),
            tablet_requested: Arc::new(AtomicBool::new(false)),
            tablet_target: Arc::new(Mutex::new(CaptureTarget::PrimaryAuto)),
            tablet_mapping: Arc::new(AtomicU32::new(0)),
            tablet_mode: false,
            mark_pen: Arc::new(AtomicBool::new(true)),
            tablet_left: Arc::new(Mutex::new(None)),
            vdd_status: Arc::new(Mutex::new(VddStatus::Inactive)),
            vdd_problem: Arc::new(Mutex::new(None)),
            camera: Arc::default(),
            #[cfg(any(windows, target_os = "linux"))]
            microphone: Arc::default(),
            camera_sessions: Arc::default(),
            capture_block: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "macos")]
            mac_second_screen: Arc::new(Mutex::new(Default::default())),
            #[cfg(target_os = "macos")]
            sharing_stopped: Default::default(),
            #[cfg(target_os = "macos")]
            waits_a_minute: Default::default(),
            #[cfg(target_os = "macos")]
            capture_blocked_since: Default::default(),
            #[cfg(target_os = "macos")]
            local_network_refused: Default::default(),
            #[cfg(target_os = "macos")]
            this_mac: false,
            #[cfg(target_os = "linux")]
            linux: None,
            #[cfg(target_os = "macos")]
            input_display: Default::default(),
            #[cfg(target_os = "macos")]
            input_blocked: Arc::new(Mutex::new(None)),
            gpu_refused_since: Arc::new(Mutex::new(None)),
            stream_socket: Arc::new(Mutex::new(None)),
            gpu_diagnosis: Arc::new(Mutex::new(None)),
            screen_watch: Arc::new(Mutex::new(crate::gpu_preference::ScreenWatch::new())),
            gpu_switch: Arc::new(Mutex::new(None)),
            gpu_changed_here: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            gpu_facts: Arc::new(Mutex::new(None)),
            handoff: Default::default(),
            vdd_worker: Arc::new(Default::default()),
            vdd_output: Arc::new(Mutex::new(None)),
            vdd_resolutions: Arc::new(Mutex::new(Default::default())),
            vdd_orientation: Arc::new(Mutex::new(Default::default())),
            vdd_cursor: Arc::default(),
            vdd_prepared: Arc::new(Mutex::new(None)),
            vdd_live: Arc::default(),
            sharp_text: Arc::default(),
            desk: Arc::default(),
            refresh_rates: Arc::default(),
            second_screen: Arc::new(Mutex::new(Default::default())),
            hb_capture_loop_ms: Arc::new(AtomicU64::new(0)),
            hb_capture_frame_ms: Arc::new(AtomicU64::new(0)),
            hb_encode_frame_ms: Arc::new(AtomicU64::new(0)),
            transport_beat: Default::default(),
            power: Default::default(),
            screen_controls: Default::default(),
            device_settings: Default::default(),
            deck: Default::default(),
            agents: Default::default(),
            cables: Default::default(),
            computer: Default::default(),
            #[cfg(feature = "browser-viewer")]
            browsers: Default::default(),
            capture_geometry: Arc::new(Mutex::new(None)),
            input: Arc::default(),
            hevc_enabled: Arc::new(AtomicBool::new(crate::settings::default_hevc_enabled())),
            audio_enabled: Arc::new(AtomicBool::new(true)),
            // Until the settings are read: nothing is silenced by default.
            computer_plays_too: Arc::new(AtomicBool::new(true)),
            #[cfg(target_os = "linux")]
            linux_playback: Default::default(),
            device_plays: Default::default(),
            audio_again: Default::default(),
            active_codec: Arc::new(AtomicU8::new(eternal_wire::v2::control::CODEC_H264)),
            active_fps: Arc::new(AtomicU32::new(0)),
            session: Arc::new(Mutex::new(crate::transport::session::Session::new({
                use std::hash::{BuildHasher, Hasher};
                std::collections::hash_map::RandomState::new()
                    .build_hasher()
                    .finish() as u32
            }))),
            v3: Arc::new(Mutex::new(None)),
        }
    }

    /// The app on a Mac: its screens instead of the test pattern, its
    /// pointer and keyboard instead of the recorder, and buttons for its
    /// sound and programs. Asks for nothing: both
    /// wait for the permissions the window asks for. Called once at start,
    /// before anything streams.
    #[cfg(target_os = "macos")]
    pub fn use_this_mac(&mut self) {
        self.this_mac = true;
        self.input = Arc::new(crate::input::InputThread::controlling_this_mac(
            self.input_display.clone(),
        ));
        self.deck = Arc::new(crate::deck::Deck::of_this_mac());
        crate::input::mac::watch::start(self, crate::input::mac::cg::blocked);
        crate::power::watch_this_mac(self.clone());
    }

    pub(crate) fn linux_desktop(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.linux.is_some();
        #[cfg(not(target_os = "linux"))]
        false
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }

    /// Whether the user has a choice of where the sound plays: the device
    /// says that it plays it. A Mac is silent for an older app too, which
    /// says nothing, and a PC then plays as it always did.
    pub fn sound_can_move(&self, mac: bool) -> bool {
        let said = *self.device_plays.lock();
        let session = self.session.lock().audio_session_id();
        match (said, session) {
            (Some((by, plays)), Some(session)) if by == session => plays,
            _ => mac,
        }
    }

    /// A choice made explicitly in the window or on the device.
    pub(crate) fn set_computer_plays_too(&self, too: bool) {
        #[cfg(target_os = "linux")]
        let mut playback = self.linux_playback.lock();
        self.computer_plays_too.store(too, Ordering::SeqCst);
        #[cfg(target_os = "linux")]
        {
            playback.speaker_session = None;
            playback.revision = playback.revision.wrapping_add(1);
        }
    }

    /// This computer is to be silent while its sound goes to the device.
    pub fn sound_moves(&self) -> bool {
        !self.computer_plays_too.load(Ordering::SeqCst)
            && self.sound_can_move(cfg!(target_os = "macos"))
    }

    pub fn effective_fps(&self) -> u32 {
        merge_fps(
            self.host_fps(),
            self.client_preferred_fps.load(Ordering::SeqCst),
        )
    }

    /// [`Self::effective_fps`] as set, without the moments Smoother rests.
    pub(crate) fn planned_fps(&self) -> u32 {
        merge_fps(
            self.target_fps.load(Ordering::SeqCst),
            self.client_preferred_fps.load(Ordering::SeqCst),
        )
    }

    /// The frame rate this PC offers, before the iPad asks for less.
    pub fn host_fps(&self) -> u32 {
        let fps = self.target_fps.load(Ordering::SeqCst);
        self.picture.lock().fps(fps)
    }

    /// [`Self::effective_fps`] once a slow connection no longer holds it
    /// back.
    pub(crate) fn most_fps(&self) -> u32 {
        let fps = self.target_fps.load(Ordering::SeqCst);
        merge_fps(
            self.picture.lock().most_fps(fps),
            self.client_preferred_fps.load(Ordering::SeqCst),
        )
    }

    /// The host's frame rate as HELLO_ACK and heartbeats carry it (before the
    /// client's own preference caps it): the encoder's planned rate when it
    /// runs slower than the host's target, or that of the pictures that come
    /// while far fewer do. The iPad uses it for gap detection and repair
    /// deadlines.
    pub fn advertised_fps(&self) -> u32 {
        let host = self.host_fps();
        let target = self.picture.lock().planned_fps(host);
        match self.active_fps.load(Ordering::SeqCst) {
            0 => target,
            active => active.min(target),
        }
    }

    /// Back to the screen the PC shared before it was a tablet, from the next
    /// stream on.
    pub fn leave_tablet(&self, left: TabletLeft) {
        let mut noted = self.tablet_left.lock();
        *noted = Some(left);
        self.tablet_requested.store(false, Ordering::SeqCst);
    }

    /// The mode saved in settings. A window opens after the stream has
    /// started: an iPad can have ended the tablet mode by then.
    pub fn restore_tablet_mode(&self, saved: bool) {
        // Desktop permissions and access to uinput can change between logins.
        #[cfg(target_os = "linux")]
        let saved = saved
            && self
                .linux
                .as_ref()
                .is_none_or(|host| host.input.tablet_allowed());
        let noted = self.tablet_left.lock();
        if noted.is_none() {
            self.tablet_requested.store(saved, Ordering::SeqCst);
        }
    }

    /// Second screen is the chosen mode. `capture_target` alone doesn't say
    /// so: it keeps the last streaming choice while the iPad is a tablet.
    pub(crate) fn second_screen_chosen(&self) -> bool {
        *self.capture_target.lock() == CaptureTarget::VirtualExtended
            && !self.tablet_requested.load(Ordering::SeqCst)
    }

    /// Who is connected. Protocol v2 makes the session the only truth: media
    /// needs a session id, so a target address on its own (a persisted
    /// `target_ip`, a stale value from a previous client) must never read as
    /// "someone is connected" — that would keep the capture loop at full rate
    /// with nobody watching and bring the virtual display up with no viewer.
    pub fn presence(&self) -> Presence {
        self.session.lock().presence()
    }

    /// Is a client actually watching? One that shows nothing but its buttons
    /// is not ([`Self::presence`]).
    pub fn client_connected(&self) -> bool {
        matches!(self.presence(), Presence::Watching { .. })
    }

    /// The connected iPad draws the pointer, so capture leaves it out of
    /// the video. From when its reports say it holds the current pointer
    /// image whole: until then it has nothing to draw, so the pointer stays
    /// in the video and the positions sent say hidden.
    pub fn client_draws_pointer(&self) -> bool {
        let session = self.session.lock().pointer_session_id();
        session.is_some_and(|id| self.pointer_confirmed.load(Ordering::Relaxed) == id)
    }

    /// A receiver report named the pointer image its iPad holds.
    pub(crate) fn note_pointer_report(&self, shape_id: u32) {
        let Some(session) = self.session.lock().pointer_session_id() else {
            return;
        };
        let current = self.pointer.latest().0.map(|shape| shape.id);
        if shape_id != 0 && current == Some(shape_id) {
            self.pointer_confirmed.store(session, Ordering::Relaxed);
        }
    }

    /// A client is watching and heard from: one whose session is on hold
    /// after a silence counts as gone for the second screen, so its display
    /// still goes the same time after the iPad's last packet.
    pub(crate) fn client_heard(&self) -> bool {
        self.presence() == Presence::Watching { heard: true }
    }

    /// Disconnect on the home page: the iPad's session ends and it is told
    /// why. Over its cable the PC doesn't call it back, or, with an iPad that
    /// answers for itself, only keeps the line open. The stream stays ready
    /// for the next one.
    pub fn disconnect_ipad(&self) {
        let connected = {
            let session = self.session.lock();
            session.peer().zip(session.client_info())
        };
        if let Some((peer, info)) = connected {
            let answers = info.feature_caps & eternal_wire::v2::control::FEATURE_SCREEN_CONTROLS;
            self.cables.leave_alone(peer, info.device_id, answers != 0);
        }
        if self.session.lock().disconnect(std::time::Instant::now()) {
            tracing::info!("Disconnected from the PC");
            self.power.wake();
        }
    }

    /// The user asked to try again: a second screen that failed to start is
    /// tried once more at the next connection.
    pub(crate) fn retry_second_screen(&self) {
        crate::capture::second_screen::retry(self);
    }
}

pub fn merge_fps(host: u32, client: u32) -> u32 {
    if client == 0 {
        host.max(1)
    } else {
        host.max(1).min(client)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisorCommand {
    /// Tear the current pipeline down and start a fresh generation.
    Restart,
    /// [`Self::Restart`] for a changed setting, only while streaming is on
    /// (running, backing off or waiting for the port): a stream the user
    /// stopped, or one that failed, stays off and uses it when it starts.
    RestartIfOn,
    /// The stream of `generation` asks to start again: its chosen network
    /// changed, or its virtual display has to go. Only while that stream
    /// still runs: one the user stopped, or one a newer stream replaced,
    /// stays as it is.
    RestartStream {
        generation: u64,
    },
    /// Stop streaming (pipeline down, GUI stays). `Start` resumes.
    Stop,
    /// Start a fresh pipeline from Stopped/Failed.
    Start,
    /// Start only if no start attempt or Stop has superseded the click.
    /// A superseded Restart still resets the failure budget.
    StartFromHeader {
        restart: bool,
        attempt: u64,
    },
    Shutdown,
}

#[derive(Clone)]
pub struct GuiControl {
    pub shared: SharedControl,
    pub supervisor_tx: mpsc::Sender<SupervisorCommand>,
}

impl GuiControl {
    pub fn request_restart(&self) {
        self.request_pipeline_start(SupervisorCommand::Restart);
    }

    /// Restarts the stream for a changed setting if it is on; see
    /// [`SupervisorCommand::RestartIfOn`].
    pub fn request_restart_if_on(&self) {
        if let Err(error) = self.supervisor_tx.send(SupervisorCommand::RestartIfOn) {
            warn!(error = %error, "Failed to send restart command");
        }
    }

    pub fn request_stop(&self) {
        if let Err(error) = self.supervisor_tx.send(SupervisorCommand::Stop) {
            warn!(error = %error, "Failed to send stop command");
        }
    }

    pub fn request_start(&self) {
        self.request_pipeline_start(SupervisorCommand::Start);
    }

    pub(crate) fn request_pipeline_start(&self, command: SupervisorCommand) {
        crate::vdd::recheck_tasks();
        self.shared.retry_second_screen();
        self.send_pipeline_start(command);
    }

    /// Leaves a second screen that failed alone: the picture starts afresh,
    /// and nobody asked to try that again.
    pub(crate) fn send_pipeline_start(&self, command: SupervisorCommand) {
        if let Err(error) = self.supervisor_tx.send(command) {
            warn!(error = %error, "Failed to send pipeline start command");
        }
    }

    pub fn request_shutdown(&self) {
        if let Err(error) = self.supervisor_tx.send(SupervisorCommand::Shutdown) {
            warn!(error = %error, "Failed to send shutdown command");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_fps_caps_the_host_without_overwriting_its_preference() {
        let shared = SharedControl::new(9876, 15_000_000);
        for (host, client, expected) in [
            (120, 30, 30),
            (30, 120, 30),
            (90, 60, 60),
            (120, 0, 120),
            (0, 0, 1),
        ] {
            shared.target_fps.store(host, Ordering::SeqCst);
            shared.client_preferred_fps.store(client, Ordering::SeqCst);
            assert_eq!(shared.effective_fps(), expected);
            assert_eq!(shared.target_fps.load(Ordering::SeqCst), host);
        }
    }

    /// Capture asks this before leaving the pointer out of the video.
    #[test]
    fn capture_draws_the_pointer_unless_the_connected_ipad_does() {
        use eternal_wire::v2::control::{ControlMessage, Hello2, FEATURE_DRAWS_POINTER};
        let shared = SharedControl::new(9876, 15_000_000);
        assert!(!shared.client_draws_pointer(), "nobody connected");
        for (nonce, caps, draws) in [(1, 0, false), (2, FEATURE_DRAWS_POINTER, true)] {
            let hello = ControlMessage::Hello2(Hello2 {
                proto_min: 2,
                proto_max: 2,
                client_nonce: nonce,
                listen_port: 50000,
                decoder_caps: 1,
                feature_caps: caps,
                screen_px_w: 2420,
                screen_px_h: 1668,
                screen_pt_w: 1210,
                screen_pt_h: 834,
                refresh_hz: 120,
                device_name: "Test iPad".into(),
                device_id: 0,
                preferred_fps: 0,
                auth_token: [0; 16],
                pairing_code: 0,
            });
            struct Config;
            impl crate::transport::session::ConfigSource for Config {
                fn stream_config(&self) -> eternal_wire::v2::control::StreamConfig {
                    Default::default()
                }
                fn host_name(&self) -> String {
                    "TEST".into()
                }
            }
            shared.session.lock().handle_control(
                PeerId::udp("10.0.0.5:50000".parse().unwrap()),
                0,
                hello,
                &Config,
                std::time::Instant::now(),
            );
            assert!(shared.client_connected());
            assert!(!shared.client_draws_pointer(), "not before it answers");
            let session_id = shared.session.lock().session_id().unwrap();
            shared.session.lock().handle_control(
                PeerId::udp("10.0.0.5:50000".parse().unwrap()),
                session_id,
                ControlMessage::ReceiverReport(Default::default()),
                &Config,
                std::time::Instant::now(),
            );
            assert!(
                !shared.client_draws_pointer(),
                "not before it holds the image"
            );
            shared.pointer.set_shape(
                crate::supervisor::Publisher::live(&shared),
                crate::capture::pointer::PointerImage {
                    source_type: 2,
                    flags: 0,
                    width: 1,
                    height: 1,
                    hot: (0, 0),
                    bytes: vec![nonce as u8; 4],
                },
            );
            let current = shared.pointer.latest().0.unwrap().id;
            shared.note_pointer_report(current + 1);
            assert!(!shared.client_draws_pointer(), "another image");
            shared.note_pointer_report(current);
            assert_eq!(shared.client_draws_pointer(), draws, "caps {caps:#x}");
        }
    }

    #[test]
    fn the_encoder_planned_rate_is_advertised_when_lower() {
        let shared = SharedControl::new(9876, 15_000_000);
        shared.target_fps.store(120, Ordering::SeqCst);
        assert_eq!(shared.advertised_fps(), 120, "an FFmpeg encoder");
        shared.active_fps.store(60, Ordering::SeqCst);
        assert_eq!(shared.advertised_fps(), 60);
        // A target lowered since the encoder last planned wins at once.
        shared.target_fps.store(30, Ordering::SeqCst);
        assert_eq!(shared.advertised_fps(), 30);
    }

    /// A film with an encoder that follows it: the session stays at 120, and
    /// the iPad must not take a picture for late after half its time.
    #[test]
    fn the_rate_of_the_pictures_that_come_is_advertised() {
        let shared = SharedControl::new(9876, 15_000_000);
        shared.target_fps.store(120, Ordering::SeqCst);
        let mut now = std::time::Instant::now();
        let second = std::time::Duration::from_secs(1);
        let mut come = |per_second: u32| {
            let mut picture = shared.picture.lock();
            picture.choose(Some(crate::picture::Picture::Smoother));
            picture.encoder_follows(true);
            for _ in 0..per_second * 4 {
                now += second / per_second;
                picture.picture_came(now, 120);
            }
        };
        for (per_second, told) in [(120, 120), (60, 60), (24, 60), (85, 90), (120, 120)] {
            come(per_second);
            assert_eq!(shared.advertised_fps(), told, "{per_second} come");
            assert_eq!(shared.effective_fps(), 120);
        }
    }

    #[test]
    fn client_connected_requires_a_session_not_just_an_address() {
        let shared = SharedControl::new(9876, 15_000_000);
        assert!(!shared.client_connected(), "no session, no client");

        // A target address on its own — a persisted setting, or a leftover
        // from a client that has since gone — must not read as "connected".
        // It used to, which held the virtual display up and kept the capture
        // loop at full rate with nobody watching.
        *shared.target_addr.lock() = PeerId::udp("192.168.1.50:9876".parse().unwrap());
        assert!(!shared.client_connected());
    }
}
