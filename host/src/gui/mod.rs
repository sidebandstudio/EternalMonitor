//! The host window: the desk with this PC and the iPad, Settings and live
//! numbers.
//!
//! Automation contract, shared with `scripts/win/Inspect-Host.ps1` and
//! `tests/gui_snapshots.rs`. Keep these names when changing copy:
//! - in the bar at the top, "Help" and "Settings", or "Back" on a page
//!   opened from them; Help offers "Fix a problem", "Check connection", "Send
//!   feedback" and "What's new"; "Update" is there once Later was said three
//!   times, and "What's new" while it waits;
//! - in the line at the bottom, "Later" and "Update now" when there is an
//!   update, "When I'm done" too while an iPad is connected, then "Cancel";
//! - on "What's new in EternalMonitor", see [`whats_new`];
//! - on a new install, until the first picture, "Skip" at the bottom ends
//!   the first start ([`welcome`]). It begins with the image "Code for the
//!   app" and "I have it already", which leads to the image "QR code"; there
//!   the button for help is "It can't find this PC". In Help, "Show the first
//!   start again" brings it back. An update is offered, and What's new comes,
//!   only when it is over;
//! - on the home page while no iPad is connected, the image "QR code", or
//!   "Connect another iPad" to get it, and "My iPad can't find this PC";
//! - on "Fix it", its title, "Stop" while it looks, "Done" once it works,
//!   and "Send report", "See the report" and "Don't send" when it doesn't;
//! - on the home page while one is, the "Second screen", "Mirror" and
//!   "Graphics tablet" choice and "Disconnect";
//! - there too, once an iPad was connected, "iPad settings" for its own
//!   settings and the "Picture", and the switch "Streaming";
//! - on Settings, "Advanced", which opens when clicked, with the
//!   "Streaming", "Address", "USB connection", "PC audio" and "Encoder input"
//!   rows and the "Performance" button;
//! - on Performance, a "Connected iPad" card that lists "Decode rate" and
//!   "Repaired fragments" (or "Waiting for an iPad" when nobody is
//!   connected).
//!
//! In another language these widgets show and are named by the translation,
//! and keep their English name as their UI Automation AutomationId (AccessKit
//! `author_id`, see `widgets::automation_id`): scripts and tests find them by
//! that id first, then by name, so the same name works in every language.
//!
//! The Mac host's window ([`Platform::Mac`]) names this Mac and the iPhone
//! or iPad where the Windows window says PC and iPad ([`Platform::says`]).
//! The home page is the same, without Graphics tablet and turning, and what
//! is in the way there may be a permission ([`mac_permission`]). It leaves
//! out what only works on Windows: which screen to show, the second screen's
//! size and direction, the graphics card, encoder and window drawing rows,
//! the connection check, starting with Windows and the tray. It has no updates
//! (`Updater::off`): no checks and no line about them, and a version mismatch
//! only says which side is older. What's new is the same.

mod agent_asks;
#[cfg(feature = "browser-viewer")]
mod browser_card;
#[cfg(feature = "browser-viewer")]
mod browser_screen;
mod cable_window;
mod camera_card;
mod connection_check;
mod desk;
mod driver_wait;
mod feedback_panel;
mod first_look;
pub(crate) mod fonts;
mod home;
mod icons;
mod mac_permission;
#[cfg(target_os = "macos")]
mod mac_quit;
#[cfg(any(windows, target_os = "linux"))]
mod microphone_card;
mod monitor;
mod name_box;
mod notices;
mod page_agents;
mod page_buttons;
mod page_device;
mod page_fix;
mod page_obs;
mod page_performance;
mod page_settings;
mod port_notice;
mod quit_ask;
pub(crate) mod renderer;
#[cfg(feature = "browser-viewer")]
mod saved_browsers;
mod screen_asks;
mod settings_advanced;
mod sign_in;
mod star_ask;
mod store_code;
#[cfg(any(windows, target_os = "linux"))]
mod stream_monitor;
mod streaming;
#[cfg(all(debug_assertions, feature = "test-hooks"))]
pub mod test_window;
mod theme;
mod tour;
#[cfg(any(windows, target_os = "linux", test))]
mod tray;
#[cfg(target_os = "linux")]
pub(crate) use tray::raise_linux_window;
#[cfg(windows)]
pub(crate) use tray::ClosingSign;
mod scenes;
#[cfg(windows)]
mod tray_icon;
mod try_beta;
mod update_banner;
mod welcome;
mod whats_new;
mod widgets;
#[cfg(windows)]
mod window_bar;

#[cfg(debug_assertions)]
#[doc(hidden)]
pub use page_fix::set_fix_pc;
pub use sign_in::ShowRequests;

#[cfg(target_os = "linux")]
mod linux;
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Color32, Frame, Rect, Sense};
use tracing::{info, warn};

use crate::autostart::{first_lan_ipv4, read_startup_registry, set_startup_registry};
use crate::capture::recovery::CaptureBlock;
use crate::control::{CaptureTarget, GuiControl, Presence};
use crate::gpu_preference::{Change, Preference, SwitchRecord};
use crate::handoff::Handoff;
use crate::i18n::{self, join, tr, trf, Lang};
use crate::pairing::NewPairing;
use crate::picture::Picture;
use crate::relaunch::Reason;
use crate::settings::SettingsFile;
use crate::stats::PIPELINE_STATS;
use crate::supervisor::StreamStatus;
use crate::transport::cable::{self, Wish};
use crate::transport::link::{LinkId, PeerId};
use crate::transport::session::ClientInfo;
use crate::troubleshooting::{Overrides, WindowDrawing};
use eternal_wire::v2::control::ReceiverReport;

use icons::Icon;
use mac_permission::Permission;
use theme::*;

/// Which host the window is for. Chosen at run time rather than by `cfg`,
/// because the snapshot tests render the Windows window on macOS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Linux,
    Mac,
}

impl Platform {
    /// The window's words on this host: `windows` exactly as the Windows
    /// window has always said it, or the Mac window's, which names this Mac
    /// and the iPhone or iPad.
    pub(crate) fn says(self, windows: &'static str, mac: &'static str) -> &'static str {
        match self {
            Self::Windows | Self::Linux => windows,
            Self::Mac => mac,
        }
    }

    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "linux") && !crate::capture::synthetic_requested() {
            Self::Linux
        } else {
            Self::Windows
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Hash, Debug)]
enum Page {
    Home,
    Performance,
    Settings,
    Agents,
    Fix,
    Device,
    Buttons,
    Obs,
    WhatsNew,
    Changes,
}

struct StatsSnapshot {
    listen_addr: String,
    audio: crate::audio::AudioStats,
    capture_fps: f64,
    capture_frame_count: u64,
    capture_resolution: (u32, u32),
    encode_fps: f64,
    encode_frame_count: u64,
    nal_bytes_last: usize,
    bitrate_bps: u32,
    codec_name: String,
    encoder_override: String,
    active_encoder: String,
    using_software_fallback: bool,
    nvidia_driver_update: Option<crate::encoder::NvidiaDriverUpdate>,
    gpu_detection_stalled: bool,
    driver_update_vendors: Vec<crate::gpu::GpuVendor>,
    gpu_name: String,
    capture_display: String,
    transport_fps: f64,
    transport_bytes_sent: u64,
    transport_packets_sent: u64,
    transport_fragments_sent: u64,
    transport_retransmits: u64,
    usb_service_reachable: bool,
    usb_devices: usize,
    usb_link_state: String,
    usb_cabled_devices: usize,
    usb_ipads: usize,
    cable: crate::transport::cable::View,
    usb_frames_dropped: u64,
    target_addr: String,
    bandwidth_mbps: f64,
    encode_time_history: Vec<f64>,
    pipeline_running: bool,
    stream_status: Option<StreamStatus>,
    stream_start_attempt: u64,
    uptime_secs: f64,
    mdns_active: bool,
}

impl StatsSnapshot {
    fn take() -> Self {
        let s = PIPELINE_STATS.lock();
        Self {
            listen_addr: s.listen_addr.clone(),
            audio: s.audio.clone(),
            capture_fps: s.capture_fps,
            capture_frame_count: s.capture_frame_count,
            capture_resolution: s.capture_resolution,
            encode_fps: s.encode_fps,
            encode_frame_count: s.encode_frame_count,
            nal_bytes_last: s.nal_bytes_last,
            bitrate_bps: s.bitrate_bps,
            codec_name: s.codec_name.clone(),
            encoder_override: s.encoder_override.clone(),
            active_encoder: s.active_encoder.clone(),
            using_software_fallback: s.using_software_fallback,
            nvidia_driver_update: s.nvidia_driver_update(),
            gpu_detection_stalled: s.gpu_detection_stalled,
            driver_update_vendors: s.driver_update_vendors.clone(),
            gpu_name: s.gpu_name.clone(),
            capture_display: s.capture_display.clone(),
            transport_fps: s.transport_fps,
            transport_bytes_sent: s.transport_bytes_sent,
            transport_packets_sent: s.transport_packets_sent,
            transport_fragments_sent: s.transport_fragments_sent,
            transport_retransmits: s.transport_retransmits,
            usb_service_reachable: s.usb_service_reachable,
            usb_devices: s.usb_devices,
            usb_link_state: s.usb_link_state.clone(),
            usb_cabled_devices: s.usb_cabled_devices,
            usb_ipads: s.usb_ipads,
            cable: s.cable,
            usb_frames_dropped: s.usb_frames_dropped,
            target_addr: s.target_addr.clone(),
            bandwidth_mbps: s.bandwidth_mbps,
            encode_time_history: s.encode_time_history.iter().copied().collect(),
            pipeline_running: s.pipeline_running,
            stream_status: s.stream_status,
            stream_start_attempt: s.stream_start_attempt,
            uptime_secs: s.uptime_secs(),
            mdns_active: s.mdns_active,
        }
    }
}

impl StatsSnapshot {
    fn online(&self) -> bool {
        has_address(&self.listen_addr)
    }
}

/// This PC has an address iPads can reach: `detect_local_ip` says
/// "unknown:<port>" when no network adapter is up.
pub(crate) fn has_address(listen_addr: &str) -> bool {
    !listen_addr.is_empty() && !listen_addr.starts_with("unknown")
}

/// The connected iPad, if any, read once per frame.
struct ClientSnapshot {
    info: Option<ClientInfo>,
    peer: Option<PeerId>,
    session_id: Option<u32>,
    report: Option<ReceiverReport>,
    /// Why Windows is withholding the screen from it, if it is.
    capture_block: Option<CaptureBlock>,
    /// What macOS still wants from the user first, if anything.
    permission: Option<Permission>,
}

impl ClientSnapshot {
    fn take(control: &GuiControl) -> Self {
        let capture_block = *control.shared.capture_block.lock();
        #[cfg(target_os = "macos")]
        let input_blocked = *control.shared.input_blocked.lock();
        let session = control.shared.session.lock();
        #[cfg(target_os = "macos")]
        let permission = {
            let refused = control.shared.local_network_refused.load(Ordering::SeqCst);
            let unreachable = refused && session.peer().is_none();
            Permission::missing(capture_block, unreachable, input_blocked)
        };
        #[cfg(not(target_os = "macos"))]
        let permission = None;
        Self {
            info: session.client_info(),
            peer: session.peer(),
            session_id: session.session_id(),
            report: session.last_report(),
            capture_block,
            permission,
        }
    }

    /// The device that shows a picture or draws: not one with only its
    /// buttons.
    fn viewer(&self) -> Option<&ClientInfo> {
        self.info.as_ref().filter(|info| !info.only_deck())
    }

    /// Whether an iPad is streaming over the USB cable right now.
    fn on_usb(&self) -> bool {
        self.peer
            .is_some_and(|p| matches!(p.link, LinkId::Usb { .. }))
    }

    fn on_browser(&self) -> bool {
        cfg!(feature = "browser-viewer")
            && self
                .peer
                .is_some_and(|peer| matches!(peer.link, LinkId::Browser { .. }))
    }

    fn link_name(&self) -> &'static str {
        if self.on_browser() {
            tr("Browser")
        } else if self.on_usb() {
            "USB"
        } else {
            "Wi-Fi"
        }
    }
}

/// The stream as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamState {
    Off,
    Starting,
    Recovering,
    WaitingForPort,
    ShuttingDown,
    Ready,
    Streaming,
    /// An iPad is connected, but Windows withholds the screen, so its
    /// picture is frozen. Capture retries until Windows allows it again.
    Paused,
}

impl StreamState {
    fn of(snap: &StatsSnapshot, client: &ClientSnapshot) -> Self {
        let status = snap.stream_status.unwrap_or(if snap.pipeline_running {
            StreamStatus::Running
        } else if crate::startup::port::held().is_some() {
            // The port check may find a holder before the supervisor
            // publishes a status.
            StreamStatus::WaitingForPort
        } else {
            StreamStatus::Stopped
        });
        Self::from_status(
            status,
            client.info.is_some(),
            client.capture_block.is_some() && client.viewer().is_some(),
        )
    }

    fn from_status(status: StreamStatus, connected: bool, capture_blocked: bool) -> Self {
        match status {
            StreamStatus::Stopped => Self::Off,
            StreamStatus::Starting => Self::Starting,
            StreamStatus::Recovering => Self::Recovering,
            StreamStatus::WaitingForPort => Self::WaitingForPort,
            StreamStatus::ShuttingDown => Self::ShuttingDown,
            StreamStatus::Running if !connected => Self::Ready,
            StreamStatus::Running if capture_blocked => Self::Paused,
            StreamStatus::Running => Self::Streaming,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenMode {
    Mirror,
    Second,
    Tablet,
}
// The settings sentinel for the managed virtual display lives in control.rs
// (shared with the startup preload).
use crate::control::CAPTURE_VIRTUAL_SENTINEL;

const ENCODER_AUTO_LABEL: &str = "Auto";
const ENCODER_CHOICES: &[(&str, &str)] = &[
    (ENCODER_AUTO_LABEL, ""),
    ("NVENC", "h264_nvenc"),
    ("AMF", "h264_amf"),
    ("QSV", "h264_qsv"),
    #[cfg(target_os = "linux")]
    ("VA-API", "h264_vaapi"),
    ("x264", "libx264"),
];

/// Samples of the live rates, kept by the window for its trend lines.
struct History {
    capture_fps: VecDeque<f32>,
    encode_fps: VecDeque<f32>,
    send_fps: VecDeque<f32>,
    bandwidth_mbps: VecDeque<f32>,
    last_sample: Option<Instant>,
}

/// This PC's address is worked out again this often while no iPad is
/// connected, in the window's own seconds.
const READ_ADDRESS_EVERY: f64 = 3.0;

/// The window as it first opens.
const WINDOW_SIZE: egui::Vec2 = vec2(820.0, 640.0);
/// Pages grow with the window up to this.
const PAGE_WIDTH: f32 = 880.0;

/// What a wide window leaves on each side of a page.
fn page_side(window: f32) -> f32 {
    ((window - PAGE_WIDTH) / 2.0).max(28.0)
}

/// Where a bar has its text and buttons, in line with the page. The buttons
/// at its end have a margin of their own.
fn over_the_page(ui: &egui::Ui) -> Rect {
    let mut bar = ui.max_rect();
    let side = page_side(bar.width());
    bar.min.x += side;
    bar.max.x -= side - 10.0;
    bar
}

const HISTORY_SAMPLES: usize = 240; // one minute at 4 Hz

impl History {
    fn new() -> Self {
        Self {
            capture_fps: VecDeque::with_capacity(HISTORY_SAMPLES),
            encode_fps: VecDeque::with_capacity(HISTORY_SAMPLES),
            send_fps: VecDeque::with_capacity(HISTORY_SAMPLES),
            bandwidth_mbps: VecDeque::with_capacity(HISTORY_SAMPLES),
            last_sample: None,
        }
    }

    fn sample(&mut self, snap: &StatsSnapshot, now: Instant) {
        if self
            .last_sample
            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(250))
        {
            return;
        }
        self.last_sample = Some(now);
        for (series, value) in [
            (&mut self.capture_fps, snap.capture_fps),
            (&mut self.encode_fps, snap.encode_fps),
            (&mut self.send_fps, snap.transport_fps),
            (&mut self.bandwidth_mbps, snap.bandwidth_mbps),
        ] {
            if series.len() == HISTORY_SAMPLES {
                series.pop_front();
            }
            series.push_back(value as f32);
        }
    }
}

/// Which "copy" button last succeeded, to show a check mark briefly.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Copied {
    #[cfg(any(windows, target_os = "linux"))]
    Diagnostics,
    Address,
    Logs,
    Email,
    AgentLine(crate::agents::Agent),
    /// A firewall command from Check connection on Linux.
    Ufw(connection_check::Ufw),
}

pub struct AnalyzerApp {
    control: GuiControl,
    platform: Platform,
    /// `SettingsFile::mac_second_screen`, as the home page shows it.
    #[cfg(target_os = "macos")]
    settings_mac_second_screen: bool,
    /// The user was sent to System Settings for Screen Recording.
    sent_for_screen_recording: bool,
    /// The app's quit path: see [`Self::quitting_with`].
    #[cfg(target_os = "macos")]
    quit: Option<Box<dyn FnOnce() + Send>>,
    page: Page,
    settings_bitrate_mbps: f32,
    settings_fps_target: u32,
    /// Sharper or Smoother, once picked and until a number is set by hand.
    settings_picture: Option<Picture>,
    settings_encoder_input: crate::encoder::input::EncoderInput,
    settings_check_updates: bool,
    /// iPhones connect as well as iPads.
    goes_with_iphones: bool,
    /// The app that goes with this build: the finished one or the Beta.
    build: store_code::Store,
    /// As the last pass ended, Escape was for something open on the page.
    escape_is_taken: bool,
    settings_beta_updates: bool,
    settings_try_beta: bool,
    settings_browser_viewer: bool,
    #[cfg(feature = "browser-viewer")]
    browser_card: browser_card::Card,
    /// The code for the app's Beta, while Settings shows it.
    beta_code: (bool, store_code::StoreCode),
    updates: crate::updates::Updater,
    #[cfg(target_os = "linux")]
    linux_releases: crate::updates::linux::Releases,
    /// The line about updates, also while it closes.
    update_line: Option<update_banner::Line>,
    /// "What's new" is open there.
    update_more: bool,
    update_fixes: bool,
    /// Later was just clicked, and what comes of it.
    update_said: Option<(crate::updates::Again, f64)>,
    news: whats_new::WhatsNew,
    cable_window_open: bool,
    /// A restarted update waits for decoded video even after its banner is dismissed.
    update_video: update_banner::UpdateVideo,
    connection_check: Option<connection_check::Check>,
    fix: page_fix::FixIt,
    /// "Your iPad app is out of date" was dismissed for this run.
    ipad_notice_dismissed: bool,
    /// "Let it connect" was clicked, and no iPad has tried again since.
    older_let_in: Option<crate::ipads::Knock>,
    settings_packet_size: u32,
    /// Windows refused the last change to opening with Windows.
    start_refused: bool,
    /// Why the last new code or key couldn't be made.
    pairing_error: Option<String>,
    /// The device the question before Remove is about.
    removing: Option<NewPairing>,
    /// The notice about several new pairings shows each of them.
    pairings_open: bool,
    address_read: Option<f64>,
    settings_start_on_boot: bool,
    /// The one question after the first picture hasn't been answered.
    ask_start_on_boot: bool,
    /// The short tour is still to come with a picture.
    tour_due: bool,
    tour: tour::Tour,
    /// The first start, until the first picture.
    welcome: Option<welcome::Welcome>,
    settings_keep_running_in_tray: bool,
    settings_camera: bool,
    tray_icon_used: bool,
    #[cfg(any(windows, target_os = "linux"))]
    tray: tray::Tray,
    /// The question about the camera on the iPad was mentioned next to the
    /// clock.
    #[cfg(windows)]
    camera_noted: bool,
    settings_hevc_enabled: bool,
    settings_vdd_match: bool,
    settings_vdd_orientation: crate::vdd_settings::Orientation,
    /// Set when a high-frequency control (the bitrate slider) changed; the
    /// settings file is written once the value has been stable for 800 ms.
    settings_dirty_at: Option<Instant>,
    settings_encoder_choice: String, // display label, e.g. "Auto" or "NVENC"
    /// DXGI `DeviceName` of the chosen capture display; empty string means auto (primary).
    settings_capture_display: String,
    /// The display the graphics tablet maps to, empty for the main one.
    /// Mirror keeps its own choice above.
    settings_tablet_display: String,
    /// The monitor Mirror shows, whichever mode is chosen.
    mirror_display: String,
    /// A change that only takes effect when the stream restarts.
    restart_pending: bool,
    home: home::Home,
    buttons: page_buttons::Buttons,
    obs: page_obs::ObsPage,
    /// The iPad that showed a picture last.
    last_ipad: Option<crate::settings::KnownIpad>,
    ipad_fit: Vec<crate::settings::IpadFit>,
    asks: screen_asks::ScreenAsks,
    device: page_device::DevicePage,
    agents: agent_asks::AgentAsks,
    agents_page: page_agents::AgentsPage,
    /// The home network address offered under a VPN's or virtual switch's.
    address_hint: crate::network::HintCache,
    copied: Option<(Copied, Instant)>,
    /// The Send feedback dialog, while open.
    feedback: Option<feedback_panel::Draft>,
    /// What was written there when it closed without its Close button.
    feedback_kept: Option<feedback_panel::Draft>,
    feedback_ask: crate::feedback::Ask,
    star_clicked: bool,
    star: star_ask::StarQuestion,
    /// Settings > Advanced is open.
    advanced_open: bool,
    /// What Share technical details sends is spelled out.
    diagnostics_open: bool,
    /// The networks Listen on offers, by name with their address, listed
    /// when Advanced opens and when the stream binds to a new address.
    listen_choices: crate::network::ListenChoices,
    listen_listed_for: String,
    /// Which values under Advanced an environment variable fixes.
    overrides: Overrides,
    settings_window_drawing: WindowDrawing,
    /// EternalMonitor's own Windows graphics preference value, read when
    /// Advanced opens.
    gpu_value: Option<String>,
    /// A graphics card choice waiting for "Restart EternalMonitor".
    gpu_choice: Option<Change>,
    /// The graphics card switch record as last saved; capture changes it.
    saved_gpu_switch: Option<SwitchRecord>,
    /// Why a graphics card setting couldn't be saved, when it couldn't.
    gpu_error: Option<String>,
    /// "Restart EternalMonitor": waiting for the new copy, or failed.
    restart: crate::relaunch::Restart,
    /// A restart an update refused (its reason says which button), and an
    /// update a restart refused, while what refused it hands over.
    restart_refused: Option<Reason>,
    update_refused: bool,
    quit_ask: quit_ask::QuitAsk,
    #[cfg(any(windows, target_os = "linux"))]
    monitor: stream_monitor::Dashboard,
    history: History,
    quality: QualityMeter,
    /// The logo for a scale and the window renderer's device it was made
    /// on: textures go with a lost device.
    logo: Option<(f32, u64, egui::TextureHandle)>,
    /// The saved language choice (see `i18n::resolve`).
    settings_language: Option<String>,
    /// The saved `transport_v3` setting, kept as read: no control changes
    /// it yet.
    settings_transport_v3: bool,
    /// A language whose fonts were just installed; it shows from the next
    /// frame, when egui uses them.
    pending_language: Option<Lang>,
    /// Windows started this launch at sign-in, until the window is like any
    /// other ([`sign_in::SignIn`]).
    sign_in: Option<sign_in::SignIn>,
    /// Where the warnings are drawn while the window is minimised in
    /// [`sign_in::GRACE`], to see whether it would show one.
    offscreen: Option<egui::Context>,
    /// One-shot deadline after startup to trim cold GPU/shader init pages
    /// from the Windows working set once the first frames have painted.
    startup_trim_at: Option<Instant>,
    #[cfg(target_os = "linux")]
    linux_access: crate::capture::linux::Access,
    /// A choice that waits for desktop access, which Settings explains.
    #[cfg(target_os = "linux")]
    linux_blocked: Option<home::Way>,
    #[cfg(target_os = "linux")]
    linux_graphics_card: Option<String>,
    #[cfg(target_os = "linux")]
    linux_graphics_at_launch: Option<String>,
}

impl AnalyzerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, control: GuiControl) -> Self {
        Self::for_platform(cc, control, Platform::current())
    }

    pub fn for_platform(
        cc: &eframe::CreationContext<'_>,
        control: GuiControl,
        platform: Platform,
    ) -> Self {
        renderer::remember_window(cc);
        first_look::dark(cc);
        #[cfg(windows)]
        window_bar::ours(cc);
        widgets::set_reduced_motion(&cc.egui_ctx, reduced_motion(platform));
        // Load persisted settings first; values fall back to the live runtime state when the
        // file is missing or unreadable.
        let persisted = SettingsFile::load();
        let language = theme::install(&cc.egui_ctx, i18n::resolve(persisted.language.as_deref()));
        i18n::activate(language);
        info!(language = language.code(), "Window language");

        let runtime_bitrate_mbps =
            control.shared.bitrate_bps.load(Ordering::SeqCst) as f32 / 1_000_000.0;
        let bitrate_mbps = if persisted.bitrate_mbps > 0.0 {
            control.shared.bitrate_bps.store(
                (persisted.bitrate_mbps * 1_000_000.0).round() as u32,
                Ordering::SeqCst,
            );
            PIPELINE_STATS
                .lock()
                .set_bitrate((persisted.bitrate_mbps * 1_000_000.0).round() as u32);
            persisted.bitrate_mbps
        } else {
            runtime_bitrate_mbps
        };

        // An environment variable wins over each saved value (developers,
        // CI); the settings below keep the saved values, which are what the
        // file stores.
        let overrides = Overrides::from_process(&persisted).unwrap_or_else(|_| {
            Overrides::resolve(&persisted, |_| None).expect("no environment, no error")
        });
        let fps_target = if [30, 60, 90, 120].contains(&persisted.target_fps) {
            persisted.target_fps
        } else {
            crate::control::DEFAULT_TARGET_FPS
        };
        control
            .shared
            .target_fps
            .store(overrides.target_fps.value, Ordering::SeqCst);
        *control.shared.encoder_override.lock() = overrides.encoder.value.clone();

        let encoder_choice = if let Some(name) = persisted.encoder_override.as_deref() {
            ENCODER_CHOICES
                .iter()
                .find(|(_, ffmpeg)| *ffmpeg == name)
                .map(|(label, _)| label.to_string())
                .unwrap_or_else(|| ENCODER_AUTO_LABEL.to_string())
        } else {
            ENCODER_AUTO_LABEL.to_string()
        };

        // Apply the persisted capture display into SharedControl so the next stream restart
        // honors it (same model as encoder_override — the first pipeline run started before
        // the GUI loaded settings).
        // The Mac host has no tablet mode yet.
        control
            .shared
            .restore_tablet_mode(persisted.tablet_mode && platform != Platform::Mac);
        control
            .shared
            .mark_pen
            .store(persisted.tablet_ring, Ordering::SeqCst);
        let settings_tablet_display = persisted.tablet_display.clone().unwrap_or_default();
        *control.shared.tablet_target.lock() =
            CaptureTarget::from_setting(persisted.tablet_display.as_deref());
        let settings_capture_display = match persisted.capture_display.as_deref() {
            Some(s) if s == CAPTURE_VIRTUAL_SENTINEL => {
                *control.shared.capture_target.lock() = CaptureTarget::VirtualExtended;
                CAPTURE_VIRTUAL_SENTINEL.to_string()
            }
            Some(name) if !name.is_empty() => {
                *control.shared.capture_target.lock() = CaptureTarget::Output(name.to_string());
                name.to_string()
            }
            _ => {
                *control.shared.capture_target.lock() = CaptureTarget::PrimaryAuto;
                String::new()
            }
        };
        // Same model as encoder_override: push the persisted preference into
        // SharedControl so the encoder honours it without a restart.
        control
            .shared
            .hevc_enabled
            .store(overrides.hevc.value, Ordering::SeqCst);
        let sound_on_device = persisted.sound_on_device(platform == Platform::Mac);
        control
            .shared
            .audio_enabled
            .store(sound_on_device, Ordering::SeqCst);
        control.shared.computer_plays_too.store(
            persisted.computer_plays_too(platform == Platform::Mac),
            Ordering::SeqCst,
        );

        // The registry is the ground truth; an entry that is on is written
        // again for the current exe, with the sign-in argument.
        let start_on_boot = crate::autostart::refresh_at_launch(read_startup_registry(), || {
            set_startup_registry(true)
        });

        #[cfg(windows)]
        let tray = tray::Tray::new(cc, persisted.keep_running_in_tray);
        // Only a regular Windows build may fetch or run the installer.
        let updates = if crate::build_identity::DEVELOPER || platform != Platform::Windows {
            crate::updates::Updater::off()
        } else {
            let ctx = cc.egui_ctx.clone();
            crate::updates::Updater::start(
                persisted.check_for_updates,
                persisted.gets_betas(env!("CARGO_PKG_VERSION")),
                control.shared.session.clone(),
                control.shared.handoff.clone(),
                std::sync::Arc::new(move || ctx.request_repaint()),
            )
        };
        *control.shared.encoder_input.lock() = overrides.encoder_input.value;
        let ctx = cc.egui_ctx.clone();
        control
            .shared
            .screen_controls
            .attach(move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        control
            .shared
            .device_settings
            .attach(move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        control.shared.deck.attach(move || ctx.request_repaint());
        let ctx = cc.egui_ctx.clone();
        control.shared.agents.attach(move || ctx.request_repaint());
        let saved_gpu_switch = control.shared.gpu_switch.lock().clone();
        let restart = crate::relaunch::Restart::new(control.shared.handoff.clone());
        let build = store_code::Store::of(env!("CARGO_PKG_VERSION"));
        let mut app = Self {
            #[cfg(target_os = "linux")]
            linux_access: persisted.linux_access.unwrap_or_default(),
            #[cfg(target_os = "linux")]
            linux_blocked: None,
            #[cfg(target_os = "linux")]
            linux_graphics_card: persisted.linux_graphics_card.clone(),
            #[cfg(target_os = "linux")]
            linux_graphics_at_launch: persisted.linux_graphics_card.clone(),
            settings_encoder_input: persisted.encoder_input,
            settings_check_updates: persisted.check_for_updates,
            settings_beta_updates: persisted.beta_updates,
            settings_try_beta: persisted.try_beta,
            settings_browser_viewer: persisted.browser_viewer,
            #[cfg(feature = "browser-viewer")]
            browser_card: Default::default(),
            goes_with_iphones: platform != Platform::Windows || build.has_iphone(build),
            build,
            escape_is_taken: false,
            beta_code: (false, store_code::StoreCode::new(store_code::Store::Beta)),
            update_video: update_banner::UpdateVideo {
                waiting: updates.just_installed(),
            },
            updates,
            #[cfg(target_os = "linux")]
            linux_releases: Default::default(),
            update_line: None,
            update_more: false,
            update_fixes: false,
            update_said: None,
            news: whats_new::WhatsNew::new(persisted.whats_new_seen.clone()),
            cable_window_open: false,
            connection_check: None,
            fix: page_fix::FixIt::new(&cc.egui_ctx, persisted.fix_resume),
            ipad_notice_dismissed: false,
            older_let_in: None,
            settings_packet_size: u32::from(persisted.max_dgram.clamp(576, 1400)),
            control,
            platform,
            #[cfg(target_os = "macos")]
            settings_mac_second_screen: persisted.mac_second_screen,
            page: Page::Home,
            settings_bitrate_mbps: bitrate_mbps,
            settings_fps_target: fps_target,
            settings_picture: persisted.picture,
            start_refused: false,
            pairing_error: None,
            removing: None,
            pairings_open: false,
            address_read: None,
            settings_start_on_boot: start_on_boot,
            ask_start_on_boot: persisted.ask_start_on_boot,
            tour_due: persisted.tour_due,
            tour: Default::default(),
            welcome: welcome::Welcome::saved(persisted.welcome, platform),
            settings_keep_running_in_tray: persisted.keep_running_in_tray,
            settings_camera: persisted.camera_for_calls,
            tray_icon_used: persisted.tray_icon_used,
            #[cfg(windows)]
            tray,
            #[cfg(target_os = "linux")]
            tray: tray::Tray::default(),
            #[cfg(windows)]
            camera_noted: false,
            settings_hevc_enabled: persisted.hevc_enabled,
            // The "let Windows choose" setting in a migrated profile cannot
            // override the Linux preset or disable rotation.
            settings_vdd_match: platform == Platform::Linux || persisted.vdd_match_resolution,
            settings_vdd_orientation: persisted.vdd_orientation,
            settings_dirty_at: None,
            settings_encoder_choice: encoder_choice,
            mirror_display: if settings_capture_display == CAPTURE_VIRTUAL_SENTINEL {
                persisted.mirror_display.unwrap_or_default()
            } else {
                settings_capture_display.clone()
            },
            settings_capture_display,
            settings_tablet_display,
            restart_pending: false,
            home: Default::default(),
            buttons: Default::default(),
            obs: Default::default(),
            last_ipad: persisted.last_ipad,
            ipad_fit: persisted.ipad_fit,
            asks: Default::default(),
            device: Default::default(),
            agents: Default::default(),
            agents_page: Default::default(),
            address_hint: Default::default(),
            copied: None,
            feedback: None,
            feedback_kept: None,
            feedback_ask: crate::feedback::Ask::new(
                persisted.feedback_sessions,
                persisted.feedback_ask_done,
            ),
            star_clicked: persisted.star_clicked,
            star: star_ask::StarQuestion::new(persisted.star_ask),
            advanced_open: false,
            diagnostics_open: false,
            listen_choices: Default::default(),
            listen_listed_for: String::new(),
            overrides,
            settings_window_drawing: persisted.window_drawing,
            gpu_value: None,
            gpu_choice: None,
            saved_gpu_switch,
            gpu_error: None,
            restart,
            restart_refused: None,
            quit_ask: Default::default(),
            sent_for_screen_recording: false,
            #[cfg(target_os = "macos")]
            quit: None,
            update_refused: false,
            #[cfg(any(windows, target_os = "linux"))]
            monitor: stream_monitor::Dashboard::default(),
            history: History::new(),
            quality: QualityMeter::default(),
            logo: None,
            settings_language: persisted.language,
            settings_transport_v3: persisted.transport_v3,
            pending_language: None,
            sign_in: None,
            offscreen: None,
            startup_trim_at: cfg!(windows).then(|| Instant::now() + Duration::from_secs(3)),
        };
        app.share_picture();
        app.resume_fix();
        app
    }

    /// `quit` runs when the app exits, whatever ended it. macOS ends the
    /// process itself after Cmd+Q, Quit in the Dock and a sign-out, and never
    /// comes back to the caller of [`run_gui`].
    #[cfg(target_os = "macos")]
    pub fn quitting_with(mut self, quit: impl FnOnce() + Send + 'static) -> Self {
        self.quit = Some(Box::new(quit));
        self
    }

    /// The window after the user was sent to System Settings.
    #[cfg(feature = "test-hooks")]
    pub fn sent_for_screen_recording(&mut self) {
        self.sent_for_screen_recording = true;
    }

    /// The window of this `version`, a finished one or a Beta.
    #[cfg(feature = "test-hooks")]
    pub fn as_version(&mut self, version: &str) {
        self.build = store_code::Store::of(version);
    }

    /// Windows started this launch at sign-in ("Start with Windows"): the
    /// window goes to the taskbar once it is confirmed drawing.
    /// `show_requests` hears later launches asking to show it.
    pub fn started_at_sign_in(mut self, show_requests: ShowRequests) -> Self {
        self.sign_in = Some(sign_in::SignIn::new(show_requests));
        self
    }

    fn persist_settings(&self) {
        // Logged in `save`; nothing here depends on the file.
        let _ = self.settings_file().save();
    }

    fn flush_settings_if_due(&mut self) {
        if self
            .settings_dirty_at
            .is_some_and(|dirty_at| dirty_at.elapsed() >= Duration::from_millis(800))
        {
            self.settings_dirty_at = None;
            self.persist_settings();
        }
    }

    fn settings_file(&self) -> SettingsFile {
        let encoder_override = ENCODER_CHOICES
            .iter()
            .find(|(label, _)| *label == self.settings_encoder_choice)
            .and_then(|(_, ffmpeg)| {
                if ffmpeg.is_empty() {
                    None
                } else {
                    Some((*ffmpeg).to_string())
                }
            });
        let new_ipads_normal_text = self.control.shared.vdd_resolutions.lock().normal_text;
        // Kept by the Mac host itself, not edited here: carried over from
        // the file, or from its last good values while it cannot be read.
        let on_disk = crate::settings::settings_path()
            .filter(|_| cfg!(target_os = "macos"))
            .map(|path| SettingsFile::current_or_last_good(&path))
            .unwrap_or_default();
        let pairing = self.control.shared.pairing.lock();
        let mac = self.platform == Platform::Mac;
        let sound_on_device = self.control.shared.audio_enabled.load(Ordering::SeqCst);
        let plays_too = self
            .control
            .shared
            .computer_plays_too
            .load(Ordering::SeqCst);
        let (display, tablet, orientation) = (
            &self.settings_capture_display,
            self.tablet_mode(),
            self.settings_vdd_orientation,
        );
        #[cfg(feature = "browser-viewer")]
        let (display, tablet, orientation) = {
            let screen = &self.asks.browser;
            let (display, tablet) = screen
                .display
                .as_ref()
                .map_or((display, tablet), |(name, tablet)| (name, *tablet));
            (display, tablet, screen.orientation.unwrap_or(orientation))
        };
        SettingsFile {
            new_ipads_normal_text,
            bitrate_mbps: self.settings_bitrate_mbps,
            target_fps: self.settings_fps_target,
            picture: self
                .picture()
                .filter(|&picture| picture != Picture::Automatic),
            max_dgram: self.settings_packet_size as u16,
            // v2 has no manual target; the field stays in the file only so
            // older settings.json still parse.
            target_ip: None,
            encoder_override,
            encoder_input: self.settings_encoder_input,
            check_for_updates: self.settings_check_updates,
            beta_updates: self.settings_beta_updates,
            try_beta: self.settings_try_beta,
            browser_viewer: self.settings_browser_viewer,
            capture_display: (!display.is_empty()).then(|| display.clone()),
            mirror_display: (!self.mirror_display.is_empty()).then(|| self.mirror_display.clone()),
            tablet_mode: tablet,
            tablet_display: (!self.settings_tablet_display.is_empty())
                .then(|| self.settings_tablet_display.clone()),
            tablet_ring: self.control.shared.mark_pen.load(Ordering::SeqCst),
            #[cfg(target_os = "linux")]
            linux_access: self
                .control
                .shared
                .linux
                .as_ref()
                .and_then(|host| *host.access.lock()),
            #[cfg(target_os = "linux")]
            linux_graphics_card: self.linux_graphics_card.clone(),
            #[cfg(target_os = "linux")]
            linux_default_size: self
                .control
                .shared
                .linux
                .as_ref()
                .and_then(|h| *h.default_size.lock()),
            hevc_enabled: self.settings_hevc_enabled,
            stream_audio: if mac {
                on_disk.stream_audio
            } else {
                sound_on_device
            },
            stream_mac_audio: if mac {
                sound_on_device
            } else {
                on_disk.stream_mac_audio
            },
            pc_plays_too: if mac { on_disk.pc_plays_too } else { plays_too },
            mac_plays_too: if mac {
                plays_too
            } else {
                on_disk.mac_plays_too
            },
            vdd_match_resolution: self.settings_vdd_match,
            vdd_orientation: orientation,
            start_on_boot: self.settings_start_on_boot,
            ask_start_on_boot: self.ask_start_on_boot,
            tour_due: self.tour_due,
            welcome: self
                .welcome
                .as_ref()
                .map_or_else(Default::default, |welcome| welcome.to_save()),
            whats_new_seen: self.news.seen.clone(),
            last_ipad: self.last_ipad.clone(),
            ipad_fit: self.ipad_fit.clone(),
            keep_running_in_tray: self.settings_keep_running_in_tray,
            camera_for_calls: self.settings_camera,
            tray_icon_used: self.tray_icon_used,
            require_pairing: pairing.required,
            auth_token_hex: crate::pairing::token_hex(&pairing.token()),
            listen_on: self.control.shared.listen_on.lock().clone(),
            feedback_sessions: self.feedback_ask.long_sessions,
            feedback_ask_done: self.feedback_ask.done,
            star_clicked: self.star_clicked,
            star_ask: self.star.kept.clone(),
            window_drawing: self.settings_window_drawing,
            gpu_switch: self.control.shared.gpu_switch.lock().clone(),
            fix_resume: self.fix.resume(),
            language: self.settings_language.clone(),
            transport_v3: self.settings_transport_v3,
            computer_name: self.control.shared.computer.chosen(),
            mac_second_screen: on_disk.mac_second_screen,
            mac_second_screen_grace_secs: on_disk.mac_second_screen_grace_secs,
        }
    }
}

// ── Settings actions ────────────────────────────────────────────────────────
// Each applies the value live where the pipeline allows it, then persists.

impl AnalyzerApp {
    /// What Picture shows as chosen, or none for someone's own numbers.
    fn picture(&self) -> Option<Picture> {
        Picture::of(
            self.settings_picture,
            self.settings_fps_target,
            self.settings_bitrate_mbps,
        )
    }

    fn set_picture(&mut self, picture: Picture) {
        info!(?picture, "Picture chosen");
        self.set_fps(picture.fps());
        self.set_bitrate_mbps(picture.limit_mbps());
        self.settings_picture = Some(picture);
        self.share_picture();
        self.persist_settings();
    }

    /// Sharper and Smoother give way on a slow connection, numbers set by
    /// hand or by an environment variable don't.
    fn share_picture(&self) {
        let picture = self
            .picture()
            .filter(|_| self.overrides.target_fps.env().is_none());
        self.control.shared.picture.lock().choose(picture);
    }

    fn set_bitrate_mbps(&mut self, mbps: f32) {
        if self.settings_bitrate_mbps == mbps {
            return;
        }
        self.settings_bitrate_mbps = mbps;
        self.settings_picture = None;
        self.share_picture();
        let bitrate_bps = (mbps * 1_000_000.0).round() as u32;
        self.control
            .shared
            .bitrate_bps
            .store(bitrate_bps, Ordering::SeqCst);
        PIPELINE_STATS.lock().set_bitrate(bitrate_bps);
        self.persist_settings();
    }

    fn set_fps(&mut self, fps: u32) {
        if self.settings_fps_target == fps {
            return;
        }
        self.settings_fps_target = fps;
        self.settings_picture = None;
        self.share_picture();
        let fps = self.overrides.target_fps.live(fps);
        self.control.shared.target_fps.store(fps, Ordering::SeqCst);
        info!(target_fps = fps, "Capture target FPS updated from GUI");
        self.persist_settings();
    }

    fn set_packet_size(&mut self, bytes: u32) {
        self.settings_packet_size = bytes;
        let bytes = self.overrides.max_dgram.live(bytes as u16);
        self.control
            .shared
            .max_dgram
            .store(u32::from(bytes), Ordering::SeqCst);
        info!(max_dgram = bytes, "Media packet size changed");
        self.persist_settings();
    }

    fn set_encoder_input(&mut self, input: crate::encoder::input::EncoderInput) {
        if self.settings_encoder_input == input {
            return;
        }
        self.settings_encoder_input = input;
        *self.control.shared.encoder_input.lock() = self.overrides.encoder_input.live(input);
        self.persist_settings();
        self.restart_pending |= self.overrides.encoder_input.env().is_none();
    }

    fn set_encoder_choice(&mut self, label: &str) {
        if self.settings_encoder_choice == label {
            return;
        }
        self.settings_encoder_choice = label.to_string();
        let ffmpeg_name = ENCODER_CHOICES
            .iter()
            .find(|(choice, _)| *choice == label)
            .map(|(_, ffmpeg)| (*ffmpeg).to_string());
        *self.control.shared.encoder_override.lock() = self.overrides.encoder.live(
            ffmpeg_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        );
        info!(
            encoder = self.settings_encoder_choice,
            "Encoder override set — takes effect on next stream restart"
        );
        self.persist_settings();
        self.restart_pending |= self.overrides.encoder.env().is_none();
    }

    fn set_capture_display(&mut self, display: String) {
        #[cfg(feature = "browser-viewer")]
        if !self.asks.browser.applying {
            self.asks.browser.display = None;
        }
        if self.settings_capture_display == display {
            return;
        }
        if display != CAPTURE_VIRTUAL_SENTINEL {
            self.mirror_display.clone_from(&display);
        }
        self.settings_capture_display = display;
        *self.control.shared.capture_target.lock() = if self.settings_capture_display.is_empty() {
            CaptureTarget::PrimaryAuto
        } else if self.settings_capture_display == CAPTURE_VIRTUAL_SENTINEL {
            CaptureTarget::VirtualExtended
        } else {
            CaptureTarget::Output(self.settings_capture_display.clone())
        };
        info!(display = %self.settings_capture_display, "Display selected");
        self.persist_settings();
        self.restart_pending = true;
    }

    /// The tablet's display. Its watcher follows the change at once.
    fn set_tablet_display(&mut self, display: String) {
        if self.settings_tablet_display == display {
            return;
        }
        self.settings_tablet_display = display;
        *self.control.shared.tablet_target.lock() =
            CaptureTarget::from_setting(Some(&self.settings_tablet_display));
        info!(display = %self.settings_tablet_display, "Graphics tablet display selected");
        self.persist_settings();
    }

    fn set_mark_pen(&mut self, on: bool) {
        self.control.shared.mark_pen.store(on, Ordering::SeqCst);
        info!(on, "Ring around the Pencil changed");
        self.persist_settings();
    }

    fn tablet_mode(&self) -> bool {
        self.control.shared.tablet_requested.load(Ordering::SeqCst)
    }

    fn pen_enabled(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.control.shared.linux {
            return host.permissions().pen;
        }
        true
    }

    fn screen_mode(&self) -> ScreenMode {
        #[cfg(target_os = "macos")]
        if self.platform == Platform::Mac {
            return if self.settings_mac_second_screen {
                ScreenMode::Second
            } else {
                ScreenMode::Mirror
            };
        }
        if self.tablet_mode() {
            ScreenMode::Tablet
        } else if self.settings_capture_display == CAPTURE_VIRTUAL_SENTINEL {
            ScreenMode::Second
        } else {
            ScreenMode::Mirror
        }
    }

    fn set_screen_mode(&mut self, mode: ScreenMode, running: bool) {
        #[cfg(feature = "browser-viewer")]
        if !self.asks.browser.applying {
            self.asks.browser.display = None;
        }
        #[cfg(target_os = "macos")]
        if self.platform == Platform::Mac {
            self.set_mac_second_screen(mode == ScreenMode::Second, running);
            return;
        }
        if mode == self.screen_mode() {
            return;
        }
        self.home.no_tablet = None;
        self.control
            .shared
            .tablet_requested
            .store(mode == ScreenMode::Tablet, Ordering::SeqCst);
        // A tablet leaves the stream's display alone, so going back to
        // Mirror or Second screen shares what it did before.
        let display = match mode {
            ScreenMode::Tablet => None,
            _ => mode_target(
                &self.settings_capture_display,
                &self.mirror_display,
                mode == ScreenMode::Second,
            ),
        };
        if let Some(display) = display {
            self.set_capture_display(display.to_owned());
        } else {
            self.persist_settings();
        }
        self.apply_display(running);
    }

    /// The stream shows what was chosen, on the home page or in Settings, at
    /// once, if it is on.
    fn apply_display(&mut self, running: bool) {
        self.asks.restarts();
        if running {
            // Stop may still be queued when the tray or window changes mode.
            // Recheck the display driver, but never turn streaming back on.
            self.restart_pending = false;
            // As the supervisor does for Restart. This one is dropped only
            // while the stream is off.
            crate::encoder::forget_launch_failures();
            self.control
                .request_pipeline_start(crate::control::SupervisorCommand::RestartIfOn);
        } else {
            // A restart clears pipeline_running while the old workers exit.
            // Let the supervisor apply a change made in that window. It
            // ignores this command if the user actually stopped the stream.
            self.control.request_restart_if_on();
        }
    }

    /// Second screen or Mirror on the Mac host. Every other save carries the
    /// value on disk over; this is the one place the window changes it.
    /// Off removes the display at once, running or not (a stopped stream
    /// has no capture pass to do it), on its own thread so the window never
    /// waits for macOS. Each change is numbered, so an off request still on
    /// its way when the user switches on again is ignored. A running stream
    /// restarts: capture picks the display for a new generation, and the
    /// device reconnects by itself.
    #[cfg(target_os = "macos")]
    fn set_mac_second_screen(&mut self, on: bool, running: bool) {
        if self.settings_mac_second_screen == on {
            return;
        }
        self.settings_mac_second_screen = on;
        let revision = crate::capture::second_screen_switched();
        let mut file = self.settings_file();
        file.mac_second_screen = on;
        // Logged in `save`, as in `persist_settings`.
        let _ = file.save();
        info!(on, "Second screen switched from the window");
        if !on {
            if let Err(error) = std::thread::Builder::new()
                .name("second-screen-off".into())
                .spawn(move || crate::capture::second_screen_switched_off(revision))
            {
                warn!(%error, "Could not remove the second-screen display");
            }
        }
        if running {
            self.asks.restarts();
            self.restart_stream();
        }
    }

    /// Back to the recommended encoder choices, for the CPU fallback notice.
    fn reset_video_settings(&mut self) {
        self.set_encoder_choice(ENCODER_AUTO_LABEL);
        self.set_encoder_input(crate::encoder::input::EncoderInput::default());
        self.restart_stream();
    }

    fn set_vdd_match(&mut self, enabled: bool) {
        self.settings_vdd_match = enabled;
        info!(
            enabled,
            "VDD resolution match changed — applies next time the extended display starts"
        );
        self.persist_settings();
    }

    /// Landscape or Portrait for the second screen. One that is on, with
    /// modes written for its iPad, changes its size at once and the stream
    /// goes on; otherwise the next start uses it.
    fn set_vdd_orientation(&mut self, orientation: crate::vdd_settings::Orientation) {
        #[cfg(feature = "browser-viewer")]
        if !self.asks.browser.applying {
            self.asks.browser.orientation = None;
        }
        self.settings_vdd_orientation = orientation;
        *self.control.shared.vdd_orientation.lock() = orientation;
        let live = self.second_screen_turns();
        info!(?orientation, live, "Second screen orientation changed");
        self.persist_settings();
        if live {
            self.asks.turns();
            self.apply_live_orientation();
        }
    }

    fn apply_live_orientation(&self) {
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.control.shared.linux {
            host.request_size();
        }
        if self.platform == Platform::Windows {
            crate::capture::second_screen::settle_again(&self.control.shared);
        }
    }

    /// A second screen on now takes a new orientation at once. One
    /// that started with Windows' own sizes keeps them until its next start
    /// (`capture::reuse_vdd`).
    fn second_screen_turns(&self) -> bool {
        let shared = &self.control.shared;
        self.settings_vdd_match
            && shared.vdd_output.lock().is_some()
            && (self.platform == Platform::Linux || shared.vdd_prepared.lock().is_some())
    }

    fn set_hevc(&mut self, enabled: bool) {
        self.settings_hevc_enabled = enabled;
        let enabled = self.overrides.hevc.live(enabled);
        self.control
            .shared
            .hevc_enabled
            .store(enabled, Ordering::SeqCst);
        self.control.shared.session.lock().hevc_chosen(enabled);
        info!(
            enabled,
            "HEVC preference changed — applies at the next frame"
        );
        self.persist_settings();
    }

    fn set_stream_audio(&mut self, enabled: bool) {
        self.control
            .shared
            .audio_enabled
            .store(enabled, Ordering::SeqCst);
        self.persist_settings();
    }

    fn set_computer_plays_too(&mut self, too: bool) {
        self.control.shared.set_computer_plays_too(too);
        self.persist_settings();
    }

    /// False if the desktop refused.
    fn set_start_on_boot(&mut self, enabled: bool) -> bool {
        match set_startup_registry(enabled) {
            Ok(()) => {
                self.settings_start_on_boot = enabled;
                self.start_refused = false;
                self.persist_settings();
                true
            }
            Err(error) => {
                warn!(%error, "Could not change opening at sign-in");
                self.start_refused = true;
                false
            }
        }
    }

    /// `choice` is a language code or `i18n::SYSTEM`. The window redraws in
    /// it from the next frame, once its fonts are in.
    fn set_language(&mut self, ctx: &egui::Context, choice: &str) {
        if self.settings_language.as_deref() == Some(choice) {
            return;
        }
        self.settings_language = Some(choice.to_string());
        self.persist_settings();
        let language = theme::set_language(ctx, i18n::resolve(Some(choice)));
        info!(
            choice,
            language = language.code(),
            "Window language changed"
        );
        self.control.shared.computer.suggest(language);
        self.pending_language = Some(language);
        ctx.request_repaint();
    }

    /// What the language picker shows as chosen: `None` for System
    /// language. Before a choice in the app, the installer's.
    fn language_choice(&self) -> Option<Lang> {
        match self.settings_language.as_deref() {
            Some(i18n::SYSTEM) => None,
            Some(code) => Lang::from_code(code).or_else(i18n::installer_language),
            None => i18n::installer_language(),
        }
    }

    fn set_check_updates(&mut self, enabled: bool) {
        self.settings_check_updates = enabled;
        self.updates.set_auto(enabled);
        self.persist_settings();
    }

    fn set_require_pairing(&mut self, required: bool) {
        {
            let mut pairing = self.control.shared.pairing.lock();
            pairing.required = required;
            pairing.log_if_off();
        }
        self.persist_settings();
    }

    /// False when there is no new code.
    fn new_pairing_code(&mut self) -> bool {
        let result = self.control.shared.pairing.lock().rotate_code();
        self.code_made(result)
    }

    /// False when there is no new code.
    fn resume_code_pairing(&mut self) -> bool {
        let result = self.control.shared.pairing.lock().resume_code_pairing();
        self.code_made(result)
    }

    fn code_made(&mut self, result: Result<(), getrandom::Error>) -> bool {
        if let Err(error) = &result {
            self.pairing_failed("Could not create a pairing code", error);
        }
        result.is_ok()
    }

    fn forget_all_ipads(&mut self) {
        match crate::transport::v3::remove(&self.control.shared, None) {
            Ok(()) => {
                self.last_ipad = None;
                cable::forget();
            }
            Err(error) => self.pairing_failed("Could not reset pairing", &error),
        }
        self.save_new_token();
    }

    fn paired_with(&self, device: &NewPairing) -> String {
        let ipad = || tr("Paired with an iPad");
        match device.name.as_str() {
            "" => i18n::about_device(self.some_device(), ipad).into(),
            name => home::about(name, |device| trf("Paired with {device}", device), ipad),
        }
    }

    /// Whether somebody has our window open and no iPad shows a picture yet: a
    /// device with only the buttons is none. A window that Windows opened at
    /// the sign-in is nobody's yet.
    fn cable_wish(&self, seen: bool, client: &ClientSnapshot) -> Wish {
        let iphone = self.awaits_iphone(client);
        match client.viewer() {
            None if seen && self.sign_in.is_none() => Wish::Person { iphone },
            Some(_) if !client.on_usb() => Wish::Wifi {
                iphone: iphone == Some(true),
            },
            _ => Wish::Nobody,
        }
    }

    /// What the question before Remove says: the others that pair again too.
    fn remove_question(&self, device: &NewPairing) -> (String, String) {
        let ipad = || tr("Remove this iPad?");
        let title = match device.name.as_str() {
            "" => i18n::about_device(self.some_device(), ipad).into(),
            name => home::about(name, |device| trf("Remove {device}?", device), ipad),
        };
        let mut text = tr("It can only connect after pairing again.").to_owned();
        let shared = &self.control.shared;
        if crate::transport::v3::takes_older(shared) == Some(true) {
            let pairing = shared.pairing.lock();
            let mut others = pairing.ipads.not_moved(crate::ipads::now_s());
            if device.slot.is_none() {
                others = others.saturating_sub(1);
            }
            if pairing.required && others > 0 {
                let number = others.to_string();
                let others = trf(
                    "Older iPad apps share one key. iPads that will ask for the code once more: {number}",
                    &[("number", &number)],
                );
                text = join(&[&text, &others]);
            }
        }
        (title, text)
    }

    fn remove_ipad(&mut self, device: &NewPairing) {
        let shared = &self.control.shared;
        shared.pairing.lock().seen(device);
        let slot = device.slot.as_ref();
        let removed = match slot {
            Some(slot) => crate::transport::v3::remove(shared, Some(slot)),
            None => crate::transport::v3::remove_older(shared),
        };
        if let Err(error) = removed {
            self.pairing_failed("Could not remove an iPad", &error);
        }
        self.save_new_token();
    }

    fn start_pairing_over(&mut self) {
        if let Err(error) = crate::transport::v3::start_over(&self.control.shared) {
            self.pairing_failed("Could not start the pairings over", &error);
        }
        self.save_new_token();
    }

    /// The token iPads have from before v3 may be another one now.
    fn save_new_token(&self) {
        let unsaved = self.control.shared.pairing.lock().take_unsaved();
        if unsaved {
            self.persist_settings();
        }
    }

    fn pairing_failed(&mut self, what: &str, error: &dyn std::fmt::Display) {
        tracing::warn!(%error, "{what}");
        self.pairing_error = Some(tr("That didn't work. Try again.").to_owned());
    }

    fn restart_stream(&mut self) {
        self.restart_pending = false;
        self.control.request_restart();
    }

    /// The home page notice: move EternalMonitor onto the card the screen
    /// is wired to. The value is saved now; Windows applies it when the app
    /// starts, so EternalMonitor then restarts.
    fn switch_graphics_card(&mut self, preference: Preference, gpu: &str) {
        if !self.restart_allowed() {
            return;
        }
        info!(
            ?preference,
            gpu, "Graphics card switch: saving the card the screen is wired to"
        );
        let saved = self.save_gpu(|store, record, persist| {
            crate::gpu_preference::switch(store, record, preference, gpu, persist)
        });
        if saved {
            self.restart_now(Reason::GraphicsCard);
        }
    }

    /// Puts EternalMonitor's graphics card setting back as it was before the
    /// switch, and restarts. A refused write keeps the switch and its Undo.
    fn undo_graphics_switch(&mut self) {
        if !self.restart_allowed() {
            return;
        }
        let Some(record) = self.control.shared.gpu_switch.lock().clone() else {
            return;
        };
        info!(
            preference = ?crate::gpu_preference::preference_in(record.before.as_deref()),
            "Graphics card switch undone"
        );
        if self
            .save_gpu(|store, record, persist| crate::gpu_preference::undo(store, record, persist))
        {
            self.restart_now(Reason::GraphicsCard);
        }
    }

    /// Runs `save` on EternalMonitor's own graphics preference with the
    /// switch record; each record it keeps is saved to settings.json, and
    /// the last one is shared with capture once it worked (see
    /// `save_gpu_switch`). False, with the reason shown, when it failed:
    /// then nothing changed.
    fn save_gpu(
        &mut self,
        save: impl FnOnce(
            &mut crate::gpu_preference::OwnValue,
            &mut Option<SwitchRecord>,
            &mut dyn FnMut(&Option<SwitchRecord>) -> Result<(), String>,
        ) -> Result<(), String>,
    ) -> bool {
        let last_saved = std::cell::RefCell::new(None);
        let result = crate::capture::recovery::save_gpu_switch(&self.control.shared, |record| {
            let mut store = crate::gpu_preference::OwnValue::new()?;
            save(&mut store, record, &mut |record| {
                let file = SettingsFile {
                    gpu_switch: record.clone(),
                    ..self.settings_file()
                };
                file.save()?;
                *last_saved.borrow_mut() = Some(record.clone());
                Ok(())
            })
        });
        // A verdict capture made meanwhile (a refused write leaves it
        // shared) is saved by the next frame.
        if let Some(saved) = last_saved.into_inner() {
            self.saved_gpu_switch = saved;
        }
        match result {
            Ok(()) => {
                self.gpu_error = None;
                self.gpu_value = crate::gpu_preference::read_value().ok().flatten();
                true
            }
            Err(error) => {
                warn!(%error, "Could not save the graphics card setting");
                self.gpu_error = Some(error);
                false
            }
        }
    }

    /// Starts the new copy and closes this window once it runs (see
    /// `relaunch`). Every restart button does nothing while one waits, and
    /// says why while an update hands over.
    fn restart_now(&mut self, reason: Reason) {
        match self.restart.begin(reason, crate::relaunch::hand_over_now) {
            Ok(()) => info!(?reason, "Restarting EternalMonitor"),
            Err(handoff) => self.refuse_restart(handoff, reason),
        }
    }

    /// Whether a graphics card restart could start now. Checked before the
    /// change is saved, so a change is never saved without its restart.
    fn restart_allowed(&mut self) -> bool {
        match self.restart.blocked() {
            Some(handoff) => {
                self.refuse_restart(handoff, Reason::GraphicsCard);
                false
            }
            None => true,
        }
    }

    fn refuse_restart(&mut self, handoff: Handoff, reason: Reason) {
        if handoff == Handoff::Update {
            info!(?reason, "Restart refused: an update is installing");
            self.restart_refused = Some(reason);
        }
    }

    /// Advanced's Listen on choice, applied when the stream restarts.
    fn set_listen_on(&mut self, choice: crate::network::ListenOn) {
        if *self.control.shared.listen_on.lock() == choice {
            return;
        }
        info!(
            listen_on = choice.label(),
            "Listen on changed — takes effect on next stream restart"
        );
        *self.control.shared.listen_on.lock() = choice.clone();
        self.listen_choices = crate::network::listen_choices();
        self.refresh_listen_addr(&choice);
        self.persist_settings();
        self.restart_pending = true;
    }

    /// The Address row and QR code follow the Listen on choice.
    fn refresh_listen_addr(&self, choice: &crate::network::ListenOn) {
        let port = PIPELINE_STATS
            .lock()
            .listen_addr
            .rsplit(':')
            .next()
            .and_then(|p| p.parse::<u16>().ok());
        if let Some(port) = port {
            // Resolved before locking: the stats lock is shared with every
            // pipeline thread.
            let ip = self
                .listen_choices
                .ip(choice)
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST);
            let listen_addr = shown_address(ip, port);
            PIPELINE_STATS.lock().set_listen_addr(listen_addr);
        }
    }

    /// Reads the graphics cards and EternalMonitor's own preference when
    /// Advanced opens. Outside Windows the fixture's facts stay.
    fn refresh_gpu_facts(&mut self) {
        if let Some(facts) = crate::gpu_preference::facts() {
            *self.control.shared.gpu_facts.lock() = Some(facts);
        }
        self.gpu_value = crate::gpu_preference::read_value().ok().flatten();
    }

    /// Advanced's graphics card choice, applied at the restart.
    fn choose_graphics_card(&mut self, preference: Preference) {
        let current = crate::gpu_preference::preference_in(self.gpu_value.as_deref()).unwrap_or(0);
        self.gpu_choice = (preference.value() != current).then_some(Change::Set(preference));
    }

    fn apply_graphics_card(&mut self) {
        if !self.restart_allowed() {
            return;
        }
        let Some(change) = self.gpu_choice.clone() else {
            return;
        };
        info!(
            preference = match &change {
                Change::Set(preference) => preference.value(),
                Change::Restore(value) =>
                    crate::gpu_preference::preference_in(value.as_deref()).unwrap_or(0),
            },
            "Graphics card choice changed in Settings"
        );
        // The user's own choice, or Reset's undo, replaces any switch the
        // notice made.
        let saved = self.save_gpu(|store, record, persist| {
            crate::gpu_preference::save_change(store, record, &change, None, persist)
        });
        if saved {
            self.gpu_choice = None;
            self.restart_now(Reason::GraphicsCard);
        }
    }

    fn set_window_drawing(&mut self, drawing: WindowDrawing) {
        if self.settings_window_drawing == drawing {
            return;
        }
        self.settings_window_drawing = drawing;
        info!(
            ?drawing,
            "Window drawing changed — applies at the next start"
        );
        self.persist_settings();
    }

    /// Every choice under Advanced that has Automatic back to it. A value
    /// an environment variable sets stays in effect; only the saved choice
    /// goes. The graphics card waits for "Restart EternalMonitor", like any
    /// change to it.
    fn reset_advanced(&mut self) {
        info!("Advanced settings reset to Automatic");
        self.set_picture(Picture::Automatic);
        self.set_encoder_choice(ENCODER_AUTO_LABEL);
        self.set_encoder_input(crate::encoder::input::EncoderInput::default());
        self.control
            .shared
            .session
            .lock()
            .forget_large_hevc_refusals();
        let hevc = self.platform == Platform::Mac;
        if self.settings_hevc_enabled != hevc {
            self.set_hevc(hevc);
        }
        if self.settings_packet_size != u32::from(crate::troubleshooting::FULL_PACKET) {
            self.set_packet_size(u32::from(crate::troubleshooting::FULL_PACKET));
        }
        #[cfg(target_os = "linux")]
        if self.linux_graphics_card.take().is_some() {
            self.persist_settings();
        }
        self.set_window_drawing(WindowDrawing::Automatic);
        self.set_listen_on(crate::network::ListenOn::All);
        // A switch the notice made is undone, back to what the user had;
        // otherwise a preference is cleared.
        let record = self.control.shared.gpu_switch.lock().clone();
        self.gpu_choice = match record {
            Some(record) => {
                (record.before != self.gpu_value).then_some(Change::Restore(record.before))
            }
            None => crate::gpu_preference::preference_in(self.gpu_value.as_deref())
                .filter(|&value| value != 0)
                .map(|_| Change::Set(Preference::Automatic)),
        };
    }

    fn copy(&mut self, ctx: &egui::Context, what: Copied, text: String) {
        ctx.copy_text(text);
        self.copied = Some((what, Instant::now()));
    }

    fn recently_copied(&self, what: Copied) -> bool {
        self.copied
            .is_some_and(|(w, at)| w == what && at.elapsed() < Duration::from_millis(1600))
    }
}

impl eframe::App for AnalyzerApp {
    fn on_exit(&mut self) {
        #[cfg(windows)]
        {
            tray_icon::shutdown();
            self.tray.set_enabled(false);
            self.record_tray_icon_use();
        }
        self.fix_exits();
        self.save_new_token();
        if self.settings_dirty_at.take().is_some() {
            self.persist_settings();
        }
        #[cfg(target_os = "macos")]
        if let Some(quit) = self.quit.take() {
            quit();
        }
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        CANVAS.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        renderer::frame_started(ui.ctx());
        #[cfg(any(windows, target_os = "linux"))]
        if microphone_card::mute_requested(ui) {
            self.control.shared.microphone.toggle_mute();
        }
        renderer::release_render_state(frame);
        crate::startup::simulate_window_failure();
        let ctx = ui.ctx().clone();
        if let Some(language) = self.pending_language.take() {
            i18n::activate(language);
        }
        i18n::begin_pass();
        // Work that must go on while the window is minimised is in `logic`.
        let snap = StatsSnapshot::take();
        let client = ClientSnapshot::take(&self.control);
        self.history.sample(&snap, Instant::now());
        // A refusal is shown while what refused it still hands over.
        let holder = self.control.shared.handoff.holder();
        if holder != Some(Handoff::Update) {
            self.restart_refused = None;
        }
        if holder != Some(Handoff::Restart) {
            self.update_refused = false;
        }
        if !snap.pipeline_running {
            // A stopped pipeline starts with the new settings anyway.
            self.restart_pending = false;
        }

        if ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(true))) {
            // Changed in Windows' settings meanwhile, perhaps.
            widgets::set_reduced_motion(&ctx, reduced_motion(self.platform));
        }

        let time = ctx.input(|i| i.time);
        if client.peer.is_none()
            && self
                .address_read
                .is_none_or(|read| time - read >= READ_ADDRESS_EVERY)
        {
            self.address_read = Some(time);
            connection_check::refresh_address(&self.control.shared);
        }

        self.draw_bar(ui, &snap);
        #[cfg(any(windows, target_os = "linux"))]
        if self.page != Page::Performance {
            self.monitor.leave();
        }
        if self.page == Page::Settings {
            self.restart_bar(ui);
        }
        self.welcome_strip(ui, &client);
        let room = ui.available_height();
        self.update_line(ui);
        self.whats_new_end(ui);
        // The line about updates takes its part of the window.
        let window = ctx.content_rect().size() - vec2(0.0, room - ui.available_height());

        egui::CentralPanel::default()
            .frame(Frame::new().fill(CANVAS))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(self.page)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // A wide window centres the page.
                        let side = page_side(ui.available_width());
                        let page = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                            // Each page fades and settles in when opened.
                            let shown =
                                widgets::appear(ui, egui::Id::new(("page", self.page)), 0.22);
                            ui.add_space(4.0 + (1.0 - shown) * 10.0);
                            ui.set_opacity(shown);
                            ui.spacing_mut().item_spacing.y = 10.0;
                            self.tick_updates(ui.ctx(), &client);
                            let top = ui.cursor().top();
                            self.mismatch_notice(ui, &client);
                            self.restart_banner(ui);
                            let notices = ui.cursor().top() - top;
                            self.star.notice = notices > 0.0;
                            let window = window - vec2(0.0, notices);
                            // Rated at every report, whichever page shows it.
                            self.quality
                                .update(client.session_id, client.report.as_ref());
                            match self.page {
                                Page::Home => self.home_page(ui, &snap, &client, window),
                                Page::Performance => self.performance_page(ui, &snap, &client),
                                Page::Settings => self.settings_page(ui, &snap, &client),
                                Page::Agents => self.agents_page(ui, &client),
                                Page::Fix => self.fix_page(ui, &snap, &client),
                                Page::Device => self.device_page(ui, &client),
                                Page::Buttons => self.buttons_page(ui),
                                Page::Obs => self.obs_page(ui),
                                Page::WhatsNew => self.whats_new_page(ui),
                                Page::Changes => self.changes_page(ui),
                            }
                            ui.add_space(12.0);
                            widgets::follow_focus(ui);
                        });
                    });
            });

        #[cfg(target_os = "linux")]
        self.linux_first_use(&ctx);
        self.draw_connection_check(&ctx, &snap, &client);
        self.cable_window(&ctx, &snap);
        self.draw_feedback_panel(&ctx, &client);
        self.tour(&ctx, &client);
        self.quit_question(&ctx);
        self.star_question(&ctx, &snap, &client);
        self.escape_goes_back(&ctx);
        self.finish_sign_in_pass(&ctx);
    }

    /// eframe calls this before every UI pass and, while the window is
    /// minimised and runs no UI pass, on its own: the work here goes on
    /// whether or not the window is drawn.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Live numbers refresh five times a second. Input and animations
        // repaint on their own, and a quieter window leaves the GPU to the
        // encoder. Minimised, this keeps `logic` running.
        ctx.request_repaint_after(Duration::from_millis(200));

        #[cfg(windows)]
        {
            self.tray.retry_icon();
            self.record_tray_icon_use();
        }
        self.flush_settings_if_due();
        self.save_new_token();

        // Holds no lock: a second screen record writer that could not start
        // is started here, once its wait is over.
        crate::capture::second_screen::retry_saving(&self.control.shared);
        let client = ClientSnapshot::take(&self.control);
        i18n::set_device(self.owners_device(&client));
        self.observe_session(&client);
        self.star_logic(ctx, &client);
        self.fix_logic();
        #[cfg(windows)]
        {
            self.tray
                .offer_hide_hint(self.tray_icon_used, client.info.is_some());
            self.tray_controls(&client);
            self.camera_note();
        }
        #[cfg(target_os = "linux")]
        if self.control.shared.linux.is_some() {
            self.tray_controls(ctx, &client, _frame);
        }
        self.ipads_tour_ends(&client);
        self.show_who_asks();
        self.screen_asks(&client);
        self.follow_device(&client);
        let seen = ctx.input(|input| input.viewport().visible() != Some(false));
        #[cfg(feature = "browser-viewer")]
        if self.page != Page::Settings || !seen || client.info.is_some() {
            self.close_browser_invitation();
        }
        let buttons = matches!(self.page, Page::Buttons | Page::Obs);
        self.control.shared.deck.shown_in_window(seen && buttons);
        self.control.shared.deck.obs.set_up(self.page == Page::Obs);
        cable::wish(self.cable_wish(seen, &client));
        self.agent_asks(&client);
        if ctx.input(|i| update_tick_in_logic(i.viewport())) {
            self.tick_updates(ctx, &client);
        }
        let left = self.control.shared.tablet_left.lock().take();
        if let Some(left) = left {
            self.home.no_tablet = left.ipad.map(|ipad| (ipad, None));
            self.persist_settings();
        }
        // The new copy runs: this one leaves.
        if self.restart.poll() {
            self.close_without_asking(ctx);
        }
        if self.restart.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        // Capture recorded how a graphics card switch went: save that.
        let gpu_switch = self.control.shared.gpu_switch.lock().clone();
        if gpu_switch != self.saved_gpu_switch {
            self.saved_gpu_switch = gpu_switch;
            self.persist_settings();
        }
        if self.startup_trim_at.is_some_and(|at| Instant::now() >= at) {
            self.startup_trim_at = None;
            trim_working_set();
        }
        self.sign_in_logic(ctx);
        self.ask_before_quitting(ctx);
    }
}

/// Every named Windows output is a mirror. Selecting the current mode
/// cannot change the shared monitor or trigger another restart.
fn mode_target<'a>(current: &str, mirror_display: &'a str, second: bool) -> Option<&'a str> {
    if (current == CAPTURE_VIRTUAL_SENTINEL) == second {
        None
    } else if second {
        Some(CAPTURE_VIRTUAL_SENTINEL)
    } else {
        Some(mirror_display)
    }
}

fn update_tick_in_logic(viewport: &egui::ViewportInfo) -> bool {
    // Match eframe's visibility check for the root viewport.
    viewport.visible() == Some(false)
}

impl AnalyzerApp {
    #[cfg(windows)]
    fn record_tray_icon_use(&mut self) {
        if self.tray.take_icon_used() && !self.tray_icon_used {
            self.tray_icon_used = true;
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    /// A sign-in start, at every pass and while minimised: whether the user
    /// took the window, and in the grace, whether a warning brings it back.
    fn sign_in_logic(&mut self, ctx: &egui::Context) {
        let Some(sign_in) = self.sign_in.as_mut() else {
            return;
        };
        let now = Instant::now();
        let (focused, minimized) = ctx.input(|i| (i.viewport().focused, i.viewport().minimized));
        if sign_in.observe(now, ctx.cumulative_frame_nr(), focused, minimized) {
            #[cfg(windows)]
            self.tray.show_after_second_launch();
        }
        if minimized == Some(true) && sign_in.in_grace() {
            // Nothing draws a minimised window: draw its warnings offscreen.
            let needs_user = self.warning_offscreen(ctx);
            let command = self
                .sign_in
                .as_mut()
                .and_then(|sign_in| sign_in.decide(now, true, needs_user));
            self.sign_in_command(ctx, command);
        }
        if self.sign_in.as_ref().is_some_and(sign_in::SignIn::done) {
            self.sign_in = None;
            self.offscreen = None;
        }
    }

    /// After the pass drew everything: whether a window started at sign-in
    /// goes to the taskbar now, stays on screen, or comes back.
    fn finish_sign_in_pass(&mut self, ctx: &egui::Context) {
        if self.sign_in.is_none() {
            return;
        }
        // Read only in a UI pass: `logic` alone sees the last pass's input.
        let user_acted = ctx.input(|i| {
            i.pointer.any_pressed()
                || i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        });
        let needs_user = self.cable_window_open || widgets::warning_shown(ctx);
        #[cfg(target_os = "linux")]
        let needs_user = needs_user
            || self
                .control
                .shared
                .linux
                .as_ref()
                .is_some_and(|h| self.welcome.is_some() || h.access.lock().is_none());
        let Some(sign_in) = self.sign_in.as_mut() else {
            return;
        };
        if user_acted {
            sign_in.user_input();
        }
        let command = sign_in.decide(Instant::now(), renderer::drawing(), needs_user);
        self.sign_in_command(ctx, command);
    }

    /// Whether the home page would show a warning or error now
    /// ([`widgets::warning_shown`]), drawn where no one sees it.
    fn warning_offscreen(&mut self, ctx: &egui::Context) -> bool {
        let offscreen = self
            .offscreen
            .get_or_insert_with(|| {
                let offscreen = egui::Context::default();
                offscreen.set_fonts(ctx.fonts(|fonts| fonts.definitions().clone()));
                offscreen.set_theme(egui::Theme::Dark);
                offscreen.set_style_of(egui::Theme::Dark, ctx.style_of(egui::Theme::Dark));
                offscreen
            })
            .clone();
        let snap = StatsSnapshot::take();
        let client = ClientSnapshot::take(&self.control);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, WINDOW_SIZE)),
            ..Default::default()
        };
        let mut shown = false;
        let output = offscreen.run_ui(input, |ui| {
            self.update_line(ui);
            self.mismatch_notice(ui, &client);
            self.restart_banner(ui);
            self.notices(ui, &snap);
            shown = widgets::warning_shown(ui.ctx()) || self.home_warns(&snap, &client);
        });
        // Nothing is painted: its fonts' texture is never made.
        output.drop_without_applying_deltas();
        shown
    }

    fn sign_in_command(&self, ctx: &egui::Context, command: Option<sign_in::Command>) {
        #[cfg(any(windows, target_os = "linux"))]
        if self.tray.sign_in_command(command) {
            return;
        }
        match command {
            Some(sign_in::Command::Minimise) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true))
            }
            Some(sign_in::Command::Restore) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false))
            }
            None => {}
        }
    }
}

// ── The bar at the top ──────────────────────────────────────────────────────

impl AnalyzerApp {
    /// The app's name with Help and Settings, or the way back from a page.
    fn draw_bar(&mut self, ui: &mut egui::Ui, snap: &StatsSnapshot) {
        let (mut open, mut back) = (None, false);
        egui::Panel::top("bar")
            .exact_size(44.0)
            .show_separator_line(false)
            .frame(Frame::new().fill(CANVAS))
            .show(ui, |ui| {
                let bar = over_the_page(ui);
                let bar = egui::UiBuilder::new().max_rect(bar);
                ui.scope_builder(
                    bar.layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        match self.page {
                            // There is nowhere to go back to.
                            Page::WhatsNew if self.whats_new_came_by_itself() => {
                                self.draw_brand(ui)
                            }
                            Page::Home => {
                                // The first pages have the logo themselves.
                                let has_logo = |welcome: &welcome::Welcome| welcome.has_logo();
                                if !self.welcome.as_ref().is_some_and(has_logo) {
                                    self.draw_brand(ui);
                                }
                                if crate::build_identity::DEVELOPER {
                                    ui.label(
                                        egui::RichText::new(" DEV ")
                                            .monospace()
                                            .size(12.0)
                                            .color(ON_ACCENT)
                                            .background_color(egui::Color32::from_rgb(
                                                84, 207, 255,
                                            )),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if widgets::tool_button(ui, Icon::Gear, tr("Settings"))
                                            .clicked()
                                        {
                                            open = Some(Page::Settings);
                                        }
                                        self.help_menu(ui, snap);
                                        #[cfg(any(windows, target_os = "linux"))]
                                        if self.welcome.is_none()
                                            && widgets::tool_button(
                                                ui,
                                                Icon::Activity,
                                                crate::i18n::tr("Live performance"),
                                            )
                                            .clicked()
                                        {
                                            self.monitor.from_home = true;
                                            open = Some(Page::Performance);
                                        }
                                        if self.welcome.is_none() {
                                            self.whats_new_button(ui);
                                            self.small_update_button(ui);
                                        }
                                    },
                                );
                            }
                            _ => {
                                // The arrow lines up with the page under it.
                                ui.add_space(-12.0);
                                back = widgets::tool_button(ui, Icon::Back, tr("Back")).clicked();
                            }
                        }
                    },
                );
            });
        if let Some(page) = open {
            self.page = page;
        } else if back {
            self.go_back();
        }
    }

    fn go_back(&mut self) {
        match self.page {
            Page::Fix => return self.leave_fix(),
            Page::WhatsNew => return self.leave_whats_new(),
            Page::Changes => return self.leave_changes(),
            #[cfg(any(windows, target_os = "linux"))]
            Page::Performance if self.monitor.from_home => {
                self.monitor.from_home = false;
                self.page = Page::Home;
            }
            Page::Performance | Page::Agents => self.page = Page::Settings,
            Page::Obs => self.page = Page::Buttons,
            _ => self.page = Page::Home,
        }
        self.device.close();
    }

    /// Escape is Back, unless something else took it: what was open on the
    /// page when it was pressed closes first, and only that.
    fn escape_goes_back(&mut self, ctx: &egui::Context) {
        let taken = egui::Popup::is_any_open(ctx)
            || ctx.memory(|memory| memory.top_modal_layer().is_some())
            || ctx.text_edit_focused()
            || ctx.dragged_id().is_some();
        let was_taken = std::mem::replace(&mut self.escape_is_taken, taken);
        let escape = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        if escape && !was_taken && self.page != Page::Home {
            self.go_back();
            ctx.request_repaint();
        }
    }

    fn help_menu(&mut self, ui: &mut egui::Ui, snap: &StatsSnapshot) {
        let ctx = ui.ctx().clone();
        let button = widgets::tool_button(ui, Icon::Help, tr("Help"));
        self.tour.help = Some(button.rect);
        let mut stands = false;
        // No stop for Tab itself.
        let menu = egui::Popup::menu(&button).gap(4.0).sense(Sense::CLICK);
        let menu = menu.show(|ui| {
            stands = !ui.is_sizing_pass();
            ui.set_min_width(190.0);
            let mut item = |label| {
                let item = egui::Button::selectable(false, label).min_size(vec2(190.0, 30.0));
                let item = widgets::menu_item(ui, item);
                widgets::automation_id(&item, label);
                item.clicked()
            };
            if self.platform != Platform::Mac && item(tr("Fix a problem")) {
                self.fix_a_problem(None);
            }
            if self.platform != Platform::Mac && item(tr("Check connection")) {
                self.check_connection(snap);
            }
            if item(tr("Send feedback")) {
                self.open_feedback();
            }
            if whats_new::exists(self.platform) && item(tr("What's new")) {
                self.open_whats_new();
            }
            if item(tr("Star on GitHub")) {
                self.open_star(&ctx);
            }
            if item(tr("Show the short tour")) {
                self.tour.asked = true;
            }
            let alone = self.control.shared.presence() == Presence::Nobody;
            if alone && self.welcome.is_none() && item(tr("Show the first start again")) {
                self.show_welcome_again();
            }
        });
        let menu = menu.filter(|_| stands);
        self.tour.menu = menu.map(|menu| menu.response.rect);
    }

    fn draw_brand(&mut self, ui: &mut egui::Ui) {
        const LOGO: f32 = 20.0;
        self.load_logo(ui.ctx());
        ui.spacing_mut().item_spacing.x = 9.0;
        let (rect, _) = ui.allocate_exact_size(vec2(LOGO, LOGO), Sense::hover());
        self.paint_logo(ui.painter(), rect);
        ui.label(
            egui::RichText::new(crate::build_identity::NAME)
                .family(medium())
                .size(BODY)
                .color(TEXT_MUTED),
        );
    }

    /// The logo at the size About shows it, made again after a change of
    /// scale or graphics device.
    fn load_logo(&mut self, ctx: &egui::Context) {
        const LARGEST: f32 = 44.0;
        let ppp = ctx.pixels_per_point();
        let device = renderer::devices();
        if self
            .logo
            .as_ref()
            .is_none_or(|(scale, made_on, _)| (*scale, *made_on) != (ppp, device))
        {
            let pixels = (LARGEST * ppp).round().max(1.0) as usize;
            self.logo = logo_texture(ctx, pixels).map(|texture| (ppp, device, texture));
        }
    }

    fn paint_logo(&self, painter: &egui::Painter, rect: Rect) {
        if let Some((_, _, texture)) = &self.logo {
            painter.image(
                texture.id(),
                rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
}

/// The window logo, downsampled to exactly `pixels` so it stays crisp.
fn logo_texture(ctx: &egui::Context, pixels: usize) -> Option<egui::TextureHandle> {
    // Keep in-app artwork identical to Stable. Only the launcher and window use the Dev icon.
    let icon =
        eframe::icon_data::from_png_bytes(include_bytes!("../../assets/icon_256.png")).ok()?;
    let (w, h) = (icon.width as usize, icon.height as usize);
    let mut out = vec![0u8; pixels * pixels * 4];
    let scale = w as f32 / pixels as f32;
    for y in 0..pixels {
        for x in 0..pixels {
            // Box filter over the source footprint, in premultiplied alpha.
            let (x0, x1) = (
                (x as f32 * scale) as usize,
                (((x + 1) as f32 * scale).ceil() as usize).min(w),
            );
            let (y0, y1) = (
                (y as f32 * scale * h as f32 / w as f32) as usize,
                ((((y + 1) as f32 * scale * h as f32 / w as f32).ceil()) as usize).min(h),
            );
            let mut acc = [0f32; 4];
            let mut n = 0f32;
            for sy in y0..y1.max(y0 + 1) {
                for sx in x0..x1.max(x0 + 1) {
                    let i = (sy.min(h - 1) * w + sx.min(w - 1)) * 4;
                    let a = icon.rgba[i + 3] as f32 / 255.0;
                    acc[0] += icon.rgba[i] as f32 * a;
                    acc[1] += icon.rgba[i + 1] as f32 * a;
                    acc[2] += icon.rgba[i + 2] as f32 * a;
                    acc[3] += a;
                    n += 1.0;
                }
            }
            let o = (y * pixels + x) * 4;
            out[o] = (acc[0] / n).round() as u8;
            out[o + 1] = (acc[1] / n).round() as u8;
            out[o + 2] = (acc[2] / n).round() as u8;
            out[o + 3] = (acc[3] / n * 255.0).round() as u8;
        }
    }
    let image = egui::ColorImage::from_rgba_premultiplied([pixels, pixels], &out);
    Some(ctx.load_texture("eternal-logo", image, egui::TextureOptions::LINEAR))
}

// ── Formatting ──────────────────────────────────────────────────────────────

fn format_bytes(bytes: u64) -> String {
    if bytes > 1_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes > 1_000_000 {
        format!("{:.2} MB", bytes as f64 / 1_000_000.0)
    } else if bytes > 1_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_uptime(uptime_secs: f64) -> String {
    let total = uptime_secs.max(0.0) as u64;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else {
        format!("{m}m {s:02}s")
    }
}

/// `h264_nvenc` → `H.264 · NVENC`, `libx264` → `H.264 · CPU`.
fn friendly_codec(name: &str) -> String {
    if name.is_empty() {
        return tr("Detecting encoder").into();
    }
    let lower = name.to_ascii_lowercase();
    let codec = if lower.contains("hevc") || lower.contains("265") {
        "HEVC"
    } else {
        "H.264"
    };
    let engine = if lower.contains("nvenc") {
        "NVENC"
    } else if lower.contains("amf") {
        "AMF"
    } else if lower.contains("qsv") {
        "Quick Sync"
    } else if lower.contains("videotoolbox") {
        "VideoToolbox"
    } else if lower.starts_with("lib") {
        "CPU"
    } else {
        return name.to_string();
    };
    format!("{codec} · {engine}")
}

/// One word for how well the stream is getting through, from one interval
/// of the iPad's reports: fragments received, repaired and lost, and the
/// round-trip time.
pub(crate) fn connection_quality(
    received: u32,
    repaired: u32,
    lost: u32,
    rtt_ms_x10: u16,
) -> &'static str {
    let total = f64::from(received) + f64::from(repaired) + f64::from(lost);
    if total == 0.0 {
        return "Measuring";
    }
    let loss = 100.0 * f64::from(lost) / total;
    let rtt_ms = f64::from(rtt_ms_x10) / 10.0;
    if loss < 0.5 && rtt_ms < 20.0 {
        "Excellent"
    } else if loss < 2.0 && rtt_ms < 50.0 {
        "Good"
    } else if loss < 6.0 && rtt_ms < 120.0 {
        "Fair"
    } else {
        "Poor"
    }
}

/// Rates the stream from the change between consecutive iPad reports, as the
/// bitrate controller does. The report counters are cumulative for a stream
/// epoch, so a long healthy session would otherwise hide a bad minute.
#[derive(Default)]
struct QualityMeter {
    previous: Option<(u32, ReceiverReport)>,
    rating: Option<&'static str>,
    /// How much of the last interval with a picture never arrived.
    lost_percent: Option<f64>,
}

impl QualityMeter {
    fn update(&mut self, session_id: Option<u32>, report: Option<&ReceiverReport>) -> &'static str {
        let (Some(session_id), Some(report)) = (session_id, report) else {
            *self = Self::default();
            return "Measuring";
        };
        if self.previous == Some((session_id, *report)) {
            return self.rating.unwrap_or("Measuring");
        }
        // A new session or stream epoch restarts the counters: rate what the
        // new counters say, as the bitrate controller does.
        let (received, repaired, lost) = match self.previous {
            Some((session, prev))
                if session == session_id
                    && prev.stream_epoch == report.stream_epoch
                    && report.frags_received >= prev.frags_received =>
            {
                (
                    report.frags_received - prev.frags_received,
                    report.frags_repaired.saturating_sub(prev.frags_repaired),
                    report.frags_lost.saturating_sub(prev.frags_lost),
                )
            }
            _ => (
                report.frags_received,
                report.frags_repaired,
                report.frags_lost,
            ),
        };
        self.previous = Some((session_id, *report));
        let rating = connection_quality(received, repaired, lost, report.rtt_ms_x10);
        // An interval with no fragments (a static screen) keeps the last word.
        if rating != "Measuring" || self.rating.is_none() {
            self.rating = Some(rating);
        }
        let total = f64::from(received) + f64::from(repaired) + f64::from(lost);
        if total > 0.0 {
            self.lost_percent = Some(100.0 * f64::from(lost) / total);
        }
        self.rating.unwrap_or("Measuring")
    }
}

/// Opens a page of Windows' own settings, by its address.
pub(crate) fn open_windows_page(page: &str) {
    #[cfg(windows)]
    if let Err(error) = std::process::Command::new("explorer.exe").arg(page).spawn() {
        warn!(%error, page, "Could not open Windows settings");
    }
    #[cfg(not(windows))]
    let _ = page;
}

/// Opens a page of macOS' System Settings, by its address.
fn open_system_settings(pane: &str) {
    #[cfg(target_os = "macos")]
    {
        info!(pane, "Opening System Settings");
        if let Err(error) = std::process::Command::new("/usr/bin/open")
            .arg(format!("x-apple.systempreferences:{pane}"))
            .spawn()
        {
            warn!(%error, "Could not open System Settings");
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = pane;
}

/// "Animation effects" is off in Windows' settings, or "Reduce motion" on in
/// macOS'. A PC's window in a test on a Mac leaves that Mac's setting out.
fn reduced_motion(platform: Platform) -> bool {
    #[cfg(not(target_os = "macos"))]
    let _ = platform;
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::BOOL;
        use windows::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        };
        let mut animates = BOOL(1);
        let read = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&mut animates as *mut BOOL).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        read.is_ok() && !animates.as_bool()
    }
    #[cfg(target_os = "macos")]
    if platform == Platform::Mac && mac_reduces_motion() {
        return true;
    }
    #[cfg(not(windows))]
    std::env::var_os("ETERNAL_REDUCED_MOTION").is_some()
}

#[cfg(target_os = "macos")]
fn mac_reduces_motion() -> bool {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    let Some(class) = AnyClass::get(c"NSWorkspace") else {
        return false;
    };
    // SAFETY: both have been there with these types since macOS 10.12, and
    // the window asks on the main thread.
    unsafe {
        let workspace: Retained<AnyObject> = objc2::msg_send![class, sharedWorkspace];
        objc2::msg_send![&*workspace, accessibilityDisplayShouldReduceMotion]
    }
}

fn value_or_unknown(value: &str) -> &str {
    if value.is_empty() {
        tr("Unknown")
    } else {
        value
    }
}

pub fn detect_local_ip(listen_port: u16) -> String {
    let route = crate::network::default_route();
    let ip = match crate::network::listed_home() {
        Some(cards) => crate::network::automatic(&cards, route),
        None => match route {
            Some(std::net::IpAddr::V4(ip)) if !ip.is_loopback() && !ip.is_unspecified() => Some(ip),
            _ => first_lan_ipv4(),
        },
    };
    ip.map_or_else(
        || format!("unknown:{listen_port}"),
        |ip| format!("{ip}:{listen_port}"),
    )
}

/// Where iPads reach the stream: [`detect_local_ip`] when it listens on
/// every network, else the chosen network's address. "unknown" while that
/// network isn't connected.
pub fn listen_address(choice: &crate::network::ListenOn, listen_port: u16) -> String {
    shown_address(crate::network::listen_ip_now(choice), listen_port)
}

/// What the Address row shows for a stream listening on `ip`.
pub fn shown_address(ip: std::net::Ipv4Addr, listen_port: u16) -> String {
    match ip {
        ip if ip.is_unspecified() => detect_local_ip(listen_port),
        ip if ip.is_loopback() => format!("unknown:{listen_port}"),
        ip => format!("{ip}:{listen_port}"),
    }
}

/// The app quits from outside its window, as when Windows closes it for an
/// installer, perhaps before the window is confirmed drawing. As for a quit
/// from the graphics driver notice, this launch's renderer marker goes
/// without counting, so the next launch avoids no backend, and nothing still
/// in the driver saves it again.
pub fn quitting_from_outside() {
    #[cfg(windows)]
    remove_icons();
    renderer::abandon();
}

#[cfg(windows)]
pub(in crate::gui) fn trim_working_set() {
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::GetCurrentProcess;
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

#[cfg(not(windows))]
pub(in crate::gui) fn trim_working_set() {}

/// Removes the tray and update icons from the thread that is quitting: the
/// window's own thread may be stuck in the graphics driver.
#[cfg(windows)]
fn remove_icons() {
    tray_icon::shutdown();
    tray_icon::disable_tray();
}

/// Set from a termination signal handler (async-signal-safe: a store). The
/// window then closes as if its close button was clicked, so the host's
/// usual teardown runs.
#[cfg(unix)]
pub static CLOSE_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// How long a window may take to close before the app quits without it.
#[cfg(unix)]
const CLOSES_WITHIN: Duration = Duration::from_secs(5);

/// Closes the window once [`CLOSE_REQUESTED`] is set, and runs `quit` when
/// its thread doesn't get to it.
#[cfg(unix)]
fn close_when_requested(ctx: egui::Context, quit: Quit) {
    std::thread::spawn(move || {
        while !CLOSE_REQUESTED.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
        }
        info!("Termination signal received — closing the window");
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        ctx.request_repaint();
        std::thread::sleep(CLOSES_WITHIN);
        warn!("The window did not close; quitting without it");
        quitting_from_outside();
        quit();
    });
}

/// Takes the windows off the screen, so none stands there while the app
/// still quits. On the main thread.
#[cfg(target_os = "macos")]
fn hide_windows() {
    use objc2::{class, msg_send, runtime::AnyObject};
    // SAFETY: plain AppKit calls, made on the main thread as it quits.
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let windows: *mut AnyObject = msg_send![app, windows];
        let none: *mut AnyObject = std::ptr::null_mut();
        let _: () = msg_send![windows, makeObjectsPerformSelector: objc2::sel!(orderOut:), withObject: none];
    }
}

/// The app's quit path. It ends the process.
pub type Quit = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Launch the GUI window. Blocks the calling thread.
/// Runs the window until it closes; `sign_in` when Windows started this
/// launch at sign-in, with its show requests. `quit` is for whatever ends the
/// app without this returning: a Cancel in the graphics driver notice while
/// the window's thread is stuck before its first frame, a termination signal
/// the window doesn't follow, and on a Mac every quit.
pub fn run_gui(
    control: GuiControl,
    sign_in: Option<ShowRequests>,
    quit: Quit,
) -> eframe::Result<()> {
    let icon = eframe::icon_data::from_png_bytes(crate::build_identity::ICON)
        .expect("embedded icon PNG is valid");

    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(crate::build_identity::NAME)
            .with_inner_size(WINDOW_SIZE)
            // The pages are laid out for 560. Lower they scroll, for a screen
            // with no room for that, such as a small one at 200 %.
            .with_min_inner_size([760.0, 480.0])
            .with_icon(std::sync::Arc::new(icon)),
        ..Default::default()
    };
    #[cfg(target_os = "linux")]
    {
        // Link the Wayland surface to the installed desktop entry.
        options.viewport = options
            .viewport
            .with_app_id(crate::build_identity::DESKTOP_ID);
    }
    // The window's thread makes its first graphics call only once the
    // driver has answered the same calls on another thread, and is watched
    // until it is confirmed drawing.
    let prepared = renderer::prepare();
    #[cfg(windows)]
    let watch = {
        let prompt = driver_wait::Prompt::new(driver_wait::MessageNotice::default());
        let skip_listing = prepared.listing_avoided();
        let probe_limits = crate::stall::Call::GpuProbe.limits();
        let opened = driver_wait::before_window(
            crate::stall::lanes(),
            crate::stall::Call::GpuDetect.limits(),
            probe_limits,
            &prompt,
            driver_wait::POLL,
            || renderer::adapter_list(skip_listing),
            |adapters| {
                renderer::configure(&mut options.wgpu_options, prepared, adapters);
                renderer::probe_spec(&options.wgpu_options)
            },
            |spec| renderer::adapter_probe(spec.clone()),
        );
        if !opened {
            renderer::abandon();
            return Ok(());
        }
        let watch = driver_wait::watch_first_paint(
            prompt,
            probe_limits.limit,
            driver_wait::PROOF_WITHIN,
            driver_wait::POLL,
            std::time::Instant::now,
            renderer::last_pass,
            renderer::window_held,
            move || {
                remove_icons();
                renderer::abandon();
                quit();
            },
        );
        renderer::when_drawing(watch.finisher());
        watch
    };
    #[cfg(not(windows))]
    renderer::configure(&mut options.wgpu_options, prepared, Vec::new());

    let result = eframe::run_native(
        crate::build_identity::NAME,
        options,
        Box::new(move |cc| {
            #[cfg(unix)]
            close_when_requested(cc.egui_ctx.clone(), quit.clone());
            let app = AnalyzerApp::new(cc, control).telling_whats_new();
            #[cfg(target_os = "macos")]
            app.quits_through_the_window(&cc.egui_ctx);
            #[cfg(target_os = "macos")]
            let app = app.quitting_with(move || {
                hide_windows();
                renderer::window_closed();
                quit();
            });
            Ok(Box::new(match sign_in {
                Some(show_requests) => app.started_at_sign_in(show_requests),
                None => app,
            }))
        }),
    );
    #[cfg(windows)]
    let _ = watch.stop();
    if result.is_ok() {
        renderer::window_closed();
    }
    result
}

#[cfg(test)]
mod tests;
