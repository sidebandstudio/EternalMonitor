//! Video format and Reset under Settings > Advanced reach the iPads that get no
//! HEVC of a large screen. In the window as the app draws it,
//! without comparing pictures.
#![cfg(target_os = "macos")]

use std::sync::atomic::Ordering;
use std::time::Instant;

use eframe::egui::{self, accesskit::Role};
use egui_kittest::{
    kittest::{by, Queryable},
    Harness,
};
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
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

fn press(window: &mut Harness<'_, AnalyzerApp>, button: &str) {
    let button = by().role(Role::Button).label(button);
    window.get(button.clone()).scroll_to_me();
    window.run_steps(4);
    window.get(button).click();
    window.run_steps(20);
}

/// Picks `format` where `now` is chosen.
fn pick_format(window: &mut Harness<'_, AnalyzerApp>, now: &str, format: &str) {
    let menu = by().role(Role::ComboBox).label("Video format").value(now);
    window.get(menu.clone()).scroll_to_me();
    window.run_steps(4);
    window.get(menu).click();
    window.run_steps(4);
    window.get_by_label(format).click();
    window.run_steps(4);
}

#[test]
fn the_video_format_and_reset_reach_the_large_screen_refusals() {
    let dir = std::env::temp_dir().join(format!("eternal-hevc-setting-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("ETERNAL_UPDATE_BASE", "http://127.0.0.1:9");
    std::env::remove_var("ETERNAL_HEVC");
    // As on a PC, where HEVC is the user's choice.
    SettingsFile {
        check_for_updates: false,
        hevc_enabled: false,
        ..Default::default()
    }
    .save()
    .unwrap();
    let shared = SharedControl::new(9876, 15_000_000);
    shared.pairing.lock().required = false;
    shared.hevc_enabled.store(false, Ordering::SeqCst);

    let (supervisor_tx, _supervisor_rx) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(egui::vec2(820.0, 640.0))
        .with_step_dt(1.0 / 4.0)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    window.run_steps(4);
    press(&mut window, "Settings");
    press(&mut window, "Advanced");
    let automatic = "Automatic (H.264)";

    assert!(connect(&shared, 1));
    pick_format(&mut window, automatic, "HEVC");
    assert!(shared.hevc_enabled.load(Ordering::SeqCst));
    assert!(!shared.session.lock().large_hevc_refused(WIDE));
    // Automatic takes HEVC from the iPad, and HEVC lets it try again.
    pick_format(&mut window, "HEVC", automatic);
    assert!(!shared.hevc_enabled.load(Ordering::SeqCst));
    assert!(shared.session.lock().large_hevc_refused(WIDE));
    assert!(!connect(&shared, 2));
    pick_format(&mut window, automatic, "HEVC");
    assert!(connect(&shared, 3));

    // Reset goes back to Automatic, which does the same.
    press(&mut window, "Reset");
    assert!(!shared.hevc_enabled.load(Ordering::SeqCst));
    assert!(shared.session.lock().large_hevc_refused(WIDE));
    assert!(!connect(&shared, 4));
    // At Automatic already, it lets every iPad try again.
    press(&mut window, "Reset");
    assert!(!shared.session.lock().large_hevc_refused(WIDE));
    assert!(connect(&shared, 5));

    drop(window);
    let _ = std::fs::remove_dir_all(&dir);
}
