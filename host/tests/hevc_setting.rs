//! The HEVC switch and Reset under Settings > Troubleshooting reach the iPads
//! that get no HEVC of a large screen. In the window as the app draws it,
//! without comparing pictures.
#![cfg(target_os = "macos")]

use std::sync::atomic::Ordering;
use std::time::Instant;

use eframe::egui;
use egui_kittest::{kittest::Queryable, Harness};
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::AnalyzerApp;
use eternal_host::settings::SettingsFile;
use eternal_host::transport::link::PeerId;
use eternal_host::transport::session::ConfigSource;
use eternal_wire::v2::control::{ControlMessage, Hello2, StreamConfig};

const WIDE: (u32, u32) = (5120, 1440);

struct Pc;

impl ConfigSource for Pc {
    fn host_name(&self) -> String {
        "test".into()
    }

    fn stream_config(&self) -> StreamConfig {
        StreamConfig {
            stream_epoch: 1,
            width: WIDE.0 as u16,
            height: WIDE.1 as u16,
            fps: 60,
            codec: 1,
            flags: 0,
            bitrate_bps: 15_000_000,
        }
    }
}

/// An iPad connects, and the large screen goes out to it as HEVC unless that
/// is refused. True if it does.
fn connect(shared: &SharedControl, nonce: u32) -> bool {
    let hello = ControlMessage::Hello2(Hello2 {
        proto_min: 2,
        proto_max: 2,
        client_nonce: nonce,
        listen_port: 9877,
        decoder_caps: 3,
        feature_caps: 0,
        screen_px_w: 2420,
        screen_px_h: 1668,
        screen_pt_w: 1210,
        screen_pt_h: 834,
        refresh_hz: 120,
        device_name: "Test iPad".into(),
        device_id: 7,
        preferred_fps: 60,
        auth_token: [0; 16],
        pairing_code: 0,
    });
    let now = Instant::now();
    let mut session = shared.session.lock();
    session.handle_control(PeerId::usb(7), 0, hello, &Pc, now);
    let id = session.session_id().unwrap();
    let hevc = !session.large_hevc_refused(WIDE);
    session.note_keyframe_sent(id, (1, 0), hevc.then_some(WIDE), now);
    hevc
}

fn click(window: &mut Harness<'_, AnalyzerApp>, label: &str) {
    window.get_by_label(label).scroll_to_me();
    window.run_steps(4);
    window.get_by_label(label).click();
    window.run_steps(4);
}

#[test]
fn the_hevc_switch_and_reset_reach_the_large_screen_refusals() {
    let dir = std::env::temp_dir().join(format!("eternal-hevc-setting-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("ETERNAL_UPDATE_BASE", "http://127.0.0.1:9");
    std::env::remove_var("ETERNAL_HEVC");
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
    .save()
    .unwrap();
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().required = false;

    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(egui::vec2(1040.0, 900.0))
        .wgpu()
        .build_eframe(move |cc| AnalyzerApp::new(cc, control));
    window.run_steps(4);
    click(&mut window, "Settings");
    click(&mut window, "Show options");
    let switch = "Prefer HEVC (H.265) when the iPad supports it";

    assert!(connect(&shared, 1));
    click(&mut window, switch);
    assert!(shared.hevc_enabled.load(Ordering::SeqCst));
    assert!(!shared.session.lock().large_hevc_refused(WIDE));
    // Off takes HEVC from the iPad, and on lets it try again.
    click(&mut window, switch);
    assert!(!shared.hevc_enabled.load(Ordering::SeqCst));
    assert!(shared.session.lock().large_hevc_refused(WIDE));
    assert!(!connect(&shared, 2));
    click(&mut window, switch);
    assert!(connect(&shared, 3));

    // Reset turns the switch off, which does the same.
    click(&mut window, "Reset");
    assert!(!shared.hevc_enabled.load(Ordering::SeqCst));
    assert!(shared.session.lock().large_hevc_refused(WIDE));
    assert!(!connect(&shared, 4));
    // With the switch off already, it lets every iPad try again.
    click(&mut window, "Reset");
    assert!(!shared.session.lock().large_hevc_refused(WIDE));
    assert!(connect(&shared, 5));

    drop(window);
    let _ = std::fs::remove_dir_all(&dir);
}
