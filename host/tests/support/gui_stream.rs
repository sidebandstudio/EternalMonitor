//! An attached iPad for the desktop layout tests.
use eternal_host::{
    control::SharedControl, pairing::Pairing, stats::PIPELINE_STATS,
    transport::session::ConfigSource,
};
use eternal_wire::v2::control::{ControlMessage, Hello2, StreamConfig, FEATURE_CHECKS_UPDATES};

/// The pairing key. The one in the QR code is another.
pub const TOKEN: [u8; 16] = [0x22; 16];

pub struct Pc<'a>(pub &'a SharedControl);
impl ConfigSource for Pc<'_> {
    fn host_name(&self) -> String {
        "Reference PC".into()
    }
    fn stream_config(&self) -> StreamConfig {
        StreamConfig {
            stream_epoch: 1,
            width: 1920,
            height: 1080,
            fps: 60,
            codec: 1,
            flags: 0,
            bitrate_bps: 15_000_000,
        }
    }
    fn pairing(&self) -> Option<&parking_lot::Mutex<Pairing>> {
        Some(&self.0.pairing)
    }
}

pub fn hello(client_nonce: u32, auth_token: [u8; 16]) -> ControlMessage {
    ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce,
        listen_port: 9877,
        decoder_caps: 3,
        feature_caps: 3 | FEATURE_CHECKS_UPDATES,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: "Test iPad Pro".into(),
        device_id: 7,
        preferred_fps: 60,
        auth_token,
        pairing_code: 0,
    })
}

/// An iPad streaming over USB, with a receiver report for the metrics.
pub fn stream_to_an_ipad(shared: &SharedControl) {
    use eternal_host::transport::link::PeerId;
    use eternal_wire::v2::control::ReceiverReport;

    {
        let mut stats = PIPELINE_STATS.lock();
        stats.capture_fps = 60.0;
        stats.capture_resolution = (1920, 1080);
        stats.usb_service_reachable = true;
        stats.usb_devices = 1;
        stats.usb_ipads = 1;
        stats.usb_link_state = "Connected".into();
    }
    let peer = PeerId::usb(7);
    let now = std::time::Instant::now();
    {
        let mut session = shared.session.lock();
        session.handle_control(peer, 0, hello(12, TOKEN), &Pc(shared), now);
        let session_id = session.session_id().unwrap();
        session.handle_control(
            peer,
            session_id,
            ControlMessage::ReceiverReport(ReceiverReport {
                stream_epoch: 1,
                frames_complete: 40,
                frags_received: 970,
                frags_lost: 10,
                frags_repaired: 20,
                decode_fps_x10: 599,
                e2e_latency_ms_x10: 184,
                rtt_ms_x10: 32,
                audio_buffer_ms: 60,
                ..Default::default()
            }),
            &Pc(shared),
            now,
        );
    }
}
