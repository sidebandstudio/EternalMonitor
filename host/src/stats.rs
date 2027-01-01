use std::collections::VecDeque;
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;
use parking_lot::Mutex;

use crate::transport::apple_usb::AppleUsbState;

/// Global pipeline statistics shared between pipeline threads and the GUI.
pub static PIPELINE_STATS: Lazy<Mutex<PipelineStats>> =
    Lazy::new(|| Mutex::new(PipelineStats::new()));

const FPS_WINDOW_SECS: f64 = 1.0;
const HISTORY_LEN: usize = 300;

#[derive(Clone)]
pub struct PipelineStats {
    pub listen_addr: String,
    pub audio: crate::audio::AudioStats,

    // Capture
    pub capture_fps: f64,
    /// The size the stream encodes at: capture's, without an odd last
    /// column or row (see [`crate::encoder::encoded_size`]). The iPad's
    /// stream config, the GUI and the stats summary report it.
    pub capture_resolution: (u32, u32),
    pub capture_frame_count: u64,
    pub gpu_name: String,
    /// Active capture source, e.g. `\\.\DISPLAY3 (2732x2048)`. Empty until capture starts.
    pub capture_display: String,
    capture_timestamps: VecDeque<Instant>,

    // Encoder
    pub encode_fps: f64,
    pub encode_time_us: u128,
    /// From the packet's own capture, including conversion and any earlier
    /// calls during which the encoder kept the picture.
    pub capture_to_packet_us: u128,
    /// The last frame's conversion from capture's BGRA to the encoder's
    /// input (or its copy into a BGRA frame), before `encode_time_us` starts.
    pub convert_time_us: u128,
    pub encode_frame_count: u64,
    pub nal_bytes_last: usize,
    pub bitrate_bps: u32,
    pub codec_name: String,
    /// The encoder override this pipeline applied (one FFmpeg has); empty
    /// for Automatic. Pending Settings edits wait for a Restart.
    pub encoder_override: String,
    /// The encoder that last opened in this pipeline. Empty until one opens
    /// and once the pipeline stops; kept while a session reopens.
    pub active_encoder: String,
    /// True when a hardware encoder failed to open and the pipeline fell back to libx264
    /// (CPU) encoding. Surfaced as a warning banner in the GUI so a tester is never silently
    /// stuck on slow software encoding.
    pub using_software_fallback: bool,
    /// Pictures given to an encoder again to bring out a keyframe it held
    /// (see `encoder::holds_last_frame`), for the connected viewer.
    pub keyframe_resubmits: u64,
    /// Simulates an outdated NVIDIA driver in GUI snapshots.
    pub nvidia_driver_outdated: bool,
    /// What to tell the user after an NVENC open failed on this pipeline.
    pub(crate) nvidia_driver_notice: Option<crate::encoder::NvidiaDriverUpdate>,
    /// The processor encodes because startup's GPU detection did not return
    /// in time. The fallback notice then says the driver did not answer.
    pub gpu_detection_stalled: bool,
    /// AMD and Intel cards on the PC whose encoder failed to open: the
    /// fallback notice says to update their driver.
    pub driver_update_vendors: Vec<crate::gpu::GpuVendor>,
    encode_timestamps: VecDeque<Instant>,

    // Transport
    pub transport_fps: f64,
    pub transport_bytes_sent: u64,
    pub transport_packets_sent: u64,
    pub transport_fragments_sent: u64,
    pub transport_retransmits: u64,
    /// Pointer positions and images sent to an iPad that draws the pointer.
    pub pointer_states_sent: u64,
    pub pointer_shapes_sent: u64,
    /// Apple's service answers, or an iPad is reached without it.
    pub usb_service_reachable: bool,
    /// What is on the cables. `usb_devices` counts the iPhones and iPads the
    /// PC reaches, and `usb_cabled_devices` those Windows sees and it can't
    /// reach. `usb_ipads` counts the ones of either that are iPads, or
    /// iPhones our app has run on: the others may only charge.
    pub usb_devices: usize,
    pub usb_cabled_devices: usize,
    pub usb_ipads: usize,
    /// Of `usb_ipads`, those Windows sees and the PC doesn't reach.
    pub usb_ipads_missed: usize,
    /// How often the cables were looked at, in this app run.
    pub usb_looks: u64,
    pub usb_link_state: String,

    /// What there is to say about an iPad on the cable.
    pub cable: crate::transport::cable::View,
    pub usb_frames_dropped: u64,
    pub target_addr: String,
    pub latency_ms: f64,
    transport_timestamps: VecDeque<Instant>,

    // Bandwidth (bytes per second, rolling 1s window)
    bandwidth_samples: VecDeque<(Instant, u64)>,
    pub bandwidth_bps: f64,
    pub bandwidth_mbps: f64,

    // Encode time history for chart
    pub encode_time_history: VecDeque<f64>,

    // Pipeline state
    pub pipeline_running: bool,
    pub stream_status: Option<crate::supervisor::StreamStatus>,
    /// Advances at each start attempt and when the user stops streaming.
    pub(crate) stream_start_attempt: u64,
    pub start_time: Option<Instant>,

    // mDNS
    pub mdns_active: bool,
}

impl Default for PipelineStats {
    fn default() -> Self {
        Self::new()
    }
}

impl PipelineStats {
    /// What is on the cables: as Windows has it when Apple's service is away,
    /// our `own`, those the service `listed`, and those it `missed`.
    pub fn count_cables(
        &mut self,
        windows: AppleUsbState,
        own: AppleUsbState,
        listed: usize,
        missed: usize,
    ) {
        self.usb_cabled_devices =
            windows.cabled_devices.saturating_sub(own.cabled_devices) + missed;
        self.usb_ipads = windows.ipads.max(own.ipads) + listed + missed;
        // An iPhone that charges beside them is none of these.
        self.usb_ipads_missed = windows.ipads.saturating_sub(own.ipads) + missed;
    }

    /// The iPads on a cable that the PC reaches.
    pub fn reached_ipads(&self) -> usize {
        if self.usb_service_reachable {
            self.usb_ipads.saturating_sub(self.usb_ipads_missed)
        } else {
            0
        }
    }

    pub fn new() -> Self {
        Self {
            listen_addr: String::new(),
            audio: crate::audio::AudioStats::default(),

            capture_fps: 0.0,
            capture_resolution: (0, 0),
            capture_frame_count: 0,
            gpu_name: String::new(),
            capture_display: String::new(),
            capture_timestamps: VecDeque::with_capacity(128),

            encode_fps: 0.0,
            encode_time_us: 0,
            capture_to_packet_us: 0,
            convert_time_us: 0,
            encode_frame_count: 0,
            nal_bytes_last: 0,
            bitrate_bps: 0,
            codec_name: String::new(),
            encoder_override: String::new(),
            active_encoder: String::new(),
            using_software_fallback: false,
            keyframe_resubmits: 0,
            nvidia_driver_outdated: false,
            nvidia_driver_notice: None,
            gpu_detection_stalled: false,
            driver_update_vendors: Vec::new(),
            encode_timestamps: VecDeque::with_capacity(128),

            transport_fps: 0.0,
            transport_bytes_sent: 0,
            transport_packets_sent: 0,
            transport_fragments_sent: 0,
            transport_retransmits: 0,
            pointer_states_sent: 0,
            pointer_shapes_sent: 0,
            usb_service_reachable: false,
            usb_devices: 0,
            usb_link_state: "Checking Apple device service".into(),
            usb_cabled_devices: 0,
            usb_ipads: 0,
            usb_ipads_missed: 0,
            usb_looks: 0,
            cable: Default::default(),
            usb_frames_dropped: 0,
            target_addr: String::new(),
            latency_ms: 0.0,
            transport_timestamps: VecDeque::with_capacity(128),

            bandwidth_samples: VecDeque::with_capacity(256),
            bandwidth_bps: 0.0,
            bandwidth_mbps: 0.0,

            encode_time_history: VecDeque::with_capacity(HISTORY_LEN),

            pipeline_running: false,
            stream_status: None,
            stream_start_attempt: 0,
            start_time: None,

            mdns_active: false,
        }
    }

    /// Returns the audio stats it replaced, for their final log line.
    pub fn reset_for_restart(&mut self) -> crate::audio::AudioStats {
        let previous = std::mem::take(self);
        self.gpu_name = previous.gpu_name;
        self.capture_display = previous.capture_display;
        self.listen_addr = previous.listen_addr;
        self.target_addr = previous.target_addr;
        self.bitrate_bps = previous.bitrate_bps;
        self.codec_name = previous.codec_name;
        self.using_software_fallback = previous.using_software_fallback;
        self.nvidia_driver_outdated = previous.nvidia_driver_outdated;
        self.nvidia_driver_notice = previous.nvidia_driver_notice;
        self.gpu_detection_stalled = previous.gpu_detection_stalled;
        self.driver_update_vendors = previous.driver_update_vendors;
        self.mdns_active = previous.mdns_active;
        self.usb_looks = previous.usb_looks;
        self.cable = previous.cable;
        // Until the new stream looks: an iPad that connects first would hear
        // that the cable can't work here.
        self.usb_service_reachable = previous.usb_service_reachable;
        self.stream_status = previous.stream_status;
        self.stream_start_attempt = previous.stream_start_attempt;
        previous.audio
    }

    /// Clear transport counters and the bandwidth window without touching uptime,
    /// gpu_name, or the encode-time history. Called when an iPad re-handshakes on
    /// the same target so the GUI shows fresh session stats.
    pub fn reset_connection_stats(&mut self) {
        self.transport_fps = 0.0;
        self.transport_bytes_sent = 0;
        self.transport_packets_sent = 0;
        self.transport_fragments_sent = 0;
        self.transport_retransmits = 0;
        self.pointer_states_sent = 0;
        self.pointer_shapes_sent = 0;
        self.keyframe_resubmits = 0;
        self.transport_timestamps.clear();
        self.bandwidth_samples.clear();
        self.bandwidth_bps = 0.0;
        self.bandwidth_mbps = 0.0;
        self.latency_ms = 0.0;
    }

    pub(crate) fn nvidia_driver_update(&self) -> Option<crate::encoder::NvidiaDriverUpdate> {
        self.nvidia_driver_notice.or(self
            .nvidia_driver_outdated
            .then_some(crate::encoder::NvidiaDriverUpdate::Unknown))
    }

    pub fn mark_pipeline_started(&mut self) {
        self.pipeline_running = true;
        self.start_time = Some(Instant::now());
    }

    pub fn mark_pipeline_stopped(&mut self) {
        self.pipeline_running = false;
        self.active_encoder.clear();
        self.using_software_fallback = false;
    }

    /// Records an encoder open and returns whether the pipeline still runs.
    pub fn note_encoder_opened(&mut self, encoder_name: &str) -> bool {
        if !self.pipeline_running {
            return false;
        }
        self.active_encoder = encoder_name.to_string();
        self.capture_to_packet_us = 0;
        true
    }

    pub fn set_gpu_name(&mut self, gpu_name: String) {
        self.gpu_name = gpu_name;
    }

    pub fn set_capture_display(&mut self, capture_display: String) {
        self.capture_display = capture_display;
    }

    pub fn set_target_addr(&mut self, target_addr: String) {
        self.target_addr = target_addr;
    }

    pub fn set_listen_addr(&mut self, listen_addr: String) {
        #[cfg(all(windows, not(test)))]
        if !self.listen_addr.is_empty() && self.listen_addr != listen_addr {
            crate::discovery::address_changed();
        }
        self.listen_addr = listen_addr;
    }

    pub fn set_bitrate(&mut self, bitrate_bps: u32) {
        self.bitrate_bps = bitrate_bps;
    }

    pub fn set_codec_name(&mut self, codec_name: impl Into<String>) {
        self.codec_name = codec_name.into();
    }

    pub fn set_software_fallback(&mut self, using_software_fallback: bool) {
        self.using_software_fallback = using_software_fallback;
    }

    pub fn record_capture(&mut self, width: u32, height: u32) {
        let now = Instant::now();
        self.capture_frame_count += 1;
        self.capture_resolution = crate::encoder::encoded_size(width, height);
        self.capture_timestamps.push_back(now);
        self.capture_fps = Self::calc_fps(&mut self.capture_timestamps, now);
    }

    pub fn record_convert(&mut self, convert_us: u128) {
        self.convert_time_us = convert_us;
    }

    pub fn record_encode(
        &mut self,
        encode_us: u128,
        capture_to_packet: Duration,
        nal_bytes: usize,
        bitrate_bps: u32,
    ) {
        let now = Instant::now();
        self.encode_frame_count += 1;
        self.encode_time_us = encode_us;
        self.capture_to_packet_us = capture_to_packet.as_micros();
        self.nal_bytes_last = nal_bytes;
        self.bitrate_bps = bitrate_bps;
        self.encode_timestamps.push_back(now);
        self.encode_fps = Self::calc_fps(&mut self.encode_timestamps, now);

        self.encode_time_history
            .push_back(encode_us as f64 / 1000.0);
        if self.encode_time_history.len() > HISTORY_LEN {
            self.encode_time_history.pop_front();
        }
    }

    pub fn record_transport(
        &mut self,
        bytes: u64,
        fragments: u64,
        latency_ms: f64,
        target_addr: String,
    ) {
        let now = Instant::now();
        self.transport_packets_sent += 1;
        self.transport_fragments_sent += fragments;
        self.transport_bytes_sent += bytes;
        self.transport_timestamps.push_back(now);
        self.transport_fps = Self::calc_fps(&mut self.transport_timestamps, now);
        self.latency_ms = latency_ms;
        self.target_addr = target_addr;

        self.bandwidth_samples.push_back((now, bytes));
        let cutoff = now - std::time::Duration::from_secs(1);
        while self
            .bandwidth_samples
            .front()
            .is_some_and(|(t, _)| *t < cutoff)
        {
            self.bandwidth_samples.pop_front();
        }
        let total: u64 = self.bandwidth_samples.iter().map(|(_, b)| b).sum();
        self.bandwidth_bps = total as f64 * 8.0;
        self.bandwidth_mbps = self.bandwidth_bps / 1_000_000.0;
    }

    pub fn uptime_secs(&self) -> f64 {
        self.start_time
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    /// Numbers only for the optional local dashboard. A stalled or stopped
    /// stream must not leave the last send rate looking live.
    #[cfg(feature = "hardware-dashboard")]
    pub(crate) fn dashboard_stream(&self, now: Instant) -> Option<(f64, f64, Option<f64>)> {
        let recent = |at: &Instant| {
            self.start_time.is_some_and(|started| *at >= started)
                && now.saturating_duration_since(*at) <= Duration::from_secs(2)
        };
        if !self.pipeline_running
            || self.transport_timestamps.len() < 2
            || !self.transport_timestamps.back().is_some_and(recent)
        {
            return None;
        }
        let encode = self
            .encode_timestamps
            .back()
            .filter(|at| recent(at))
            .map(|_| self.encode_time_us as f64 / 1000.0);
        Some((self.transport_fps, self.bandwidth_mbps, encode))
    }

    fn calc_fps(timestamps: &mut VecDeque<Instant>, now: Instant) -> f64 {
        let cutoff = now - std::time::Duration::from_secs_f64(FPS_WINDOW_SECS);
        while timestamps.front().is_some_and(|t| *t < cutoff) {
            timestamps.pop_front();
        }
        if timestamps.len() >= 2 {
            let window = timestamps
                .back()
                .unwrap()
                .duration_since(*timestamps.front().unwrap());
            let secs = window.as_secs_f64();
            if secs > 0.0 {
                (timestamps.len() - 1) as f64 / secs
            } else {
                0.0
            }
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AppleUsbState, PipelineStats};
    use std::time::Duration;

    /// Windows sees an iPad and an iPhone. The iPad is ours, so it is
    /// reached, and nobody waits for the iPhone.
    #[test]
    fn an_iphone_beside_the_ipad_takes_nothing_away() {
        let windows = |cabled_devices, ipads| AppleUsbState {
            cabled_devices,
            ipads,
        };
        let all_ipads = |own| windows(own, own);
        let count = |windows, own, listed, missed| {
            let mut stats = PipelineStats {
                usb_service_reachable: own > 0 || listed > 0,
                ..PipelineStats::default()
            };
            stats.count_cables(windows, all_ipads(own), listed, missed);
            (stats.usb_ipads, stats.reached_ipads())
        };
        assert_eq!(count(windows(2, 1), 1, 0, 0), (1, 1));
        assert_eq!(count(windows(3, 2), 1, 0, 0), (2, 1));
        assert_eq!(count(windows(2, 1), 0, 0, 0), (1, 0));
        // Our way is tried on the iPhone, and the iPad isn't reached.
        let mut stats = PipelineStats {
            usb_service_reachable: true,
            ..PipelineStats::default()
        };
        stats.count_cables(windows(2, 1), windows(1, 0), 0, 0);
        assert_eq!((stats.usb_ipads, stats.reached_ipads()), (1, 0));
        // Through Apple's service, which doesn't see one of them.
        assert_eq!(count(windows(0, 0), 0, 1, 1), (2, 1));
        assert_eq!(count(windows(0, 0), 1, 1, 0), (2, 2));
    }

    #[test]
    fn a_new_viewer_starts_counting_pictures_given_again_from_zero() {
        let mut stats = PipelineStats {
            keyframe_resubmits: 3,
            ..PipelineStats::default()
        };
        stats.reset_connection_stats();
        assert_eq!(stats.keyframe_resubmits, 0);
    }

    #[test]
    fn reset_for_restart_preserves_runtime_configuration() {
        let mut stats = PipelineStats::new();
        stats.gpu_name = "GPU".to_string();
        stats.listen_addr = "192.168.1.10:9876".to_string();
        stats.target_addr = "10.0.0.1:9876".to_string();
        stats.bitrate_bps = 15_000_000;
        stats.codec_name = "H.264".to_string();
        stats.using_software_fallback = true;
        stats.mdns_active = true;
        stats.usb_service_reachable = true;
        stats.capture_frame_count = 10;
        stats.encode_frame_count = 8;
        stats.transport_packets_sent = 5;
        stats.encode_time_history.push_back(3.2);

        stats.reset_for_restart();

        assert_eq!(stats.gpu_name, "GPU");
        assert_eq!(stats.listen_addr, "192.168.1.10:9876");
        assert_eq!(stats.target_addr, "10.0.0.1:9876");
        assert_eq!(stats.bitrate_bps, 15_000_000);
        assert_eq!(stats.codec_name, "H.264");
        assert!(stats.using_software_fallback);
        assert!(stats.mdns_active);
        assert!(stats.usb_service_reachable);
        assert_eq!(stats.capture_frame_count, 0);
        assert_eq!(stats.encode_frame_count, 0);
        assert_eq!(stats.transport_packets_sent, 0);
        assert!(stats.encode_time_history.is_empty());
    }

    #[test]
    fn a_queued_picture_reports_its_age_separately_from_the_encode_call() {
        let mut stats = PipelineStats::default();
        stats.mark_pipeline_started();
        stats.note_encoder_opened("h264_amf");
        stats.record_encode(900, Duration::from_millis(18), 100, 8_000_000);
        assert_eq!(stats.capture_to_packet_us, 18_000);
        assert_eq!(stats.encode_time_us, 900);
        stats.note_encoder_opened("h264_qsv");
        assert_eq!(stats.capture_to_packet_us, 0);
    }

    /// The NVIDIA driver notice names the card that encodes: none once the
    /// stream stops or restarts.
    #[test]
    fn the_open_encoder_is_forgotten_on_stop_and_restart() {
        let mut stats = PipelineStats {
            active_encoder: "h264_qsv".into(),
            ..PipelineStats::default()
        };
        stats.mark_pipeline_stopped();
        assert_eq!(stats.active_encoder, "");
        stats.active_encoder = "h264_qsv".into();
        stats.reset_for_restart();
        assert_eq!(stats.active_encoder, "");
    }

    /// The notice that the processor stands in goes with the stream.
    #[test]
    fn nothing_stands_in_for_the_graphics_card_after_stop() {
        let mut stats = PipelineStats::default();
        stats.mark_pipeline_started();
        stats.note_encoder_opened("libx264");
        stats.set_software_fallback(true);
        stats.mark_pipeline_stopped();
        assert!(!stats.using_software_fallback);
        stats.reset_for_restart();
        assert!(!stats.using_software_fallback);
    }

    /// Stop leaves an encoder thread opening Quick Sync in the background:
    /// when the open returns, the stopped stream does not take it.
    #[test]
    fn an_encoder_open_that_returns_after_stop_is_not_noted() {
        let mut stats = PipelineStats::default();
        stats.mark_pipeline_started();
        stats.note_encoder_opened("h264_qsv");
        assert_eq!(stats.active_encoder, "h264_qsv");
        stats.mark_pipeline_stopped();
        stats.note_encoder_opened("h264_qsv");
        assert_eq!(stats.active_encoder, "", "opened after Stop");
        stats.reset_for_restart();
        stats.mark_pipeline_started();
        stats.note_encoder_opened("h264_amf");
        assert_eq!(stats.active_encoder, "h264_amf");
    }
}
