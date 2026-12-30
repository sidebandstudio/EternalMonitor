//! A paired reference iPad sends a tone over a private screen connection.
//! A separate recording client checks the real virtual source. Only run this
//! on a private PipeWire graph with a dummy input.
use super::{from_mic, wifi, Pc, PeerId};
use crate::{
    mic_output::linux::NAME,
    microphone::{follow, Device, Status},
    pipewire_loop::tests::nodes,
};
use eframe::egui::{self, accesskit::Role};
use egui_kittest::{kittest::Queryable, Harness};
use eternal_wire::microphone as wire;
use gstreamer_app::{gst, prelude::*, AppSink};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn pulse(args: &[&str]) -> String {
    let output = std::process::Command::new("pactl")
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn until(what: &str, mut reached: impl FnMut() -> bool) {
    let stop = Instant::now() + Duration::from_secs(5);
    while !reached() {
        assert!(Instant::now() < stop, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Reader {
    pipeline: gst::Pipeline,
    sink: AppSink,
}

impl Reader {
    fn new() -> Self {
        gst::init().unwrap();
        let pipeline = gst::parse::launch(
            "pulsesrc name=input buffer-time=40000 latency-time=10000 ! audioconvert ! audioresample ! audio/x-raw,format=F32LE,layout=interleaved,channels=1,rate=44100 ! appsink name=pcm max-buffers=4 drop=true sync=false"
        ).unwrap().downcast::<gst::Pipeline>().unwrap();
        let source = pipeline.by_name("input").unwrap();
        source.set_property("device", NAME);
        source.set_property(
            "stream-properties",
            gst::Structure::builder("properties")
                .field("node.dont-reconnect", "true")
                .field("node.dont-fallback", "true")
                .build(),
        );
        let sink = pipeline
            .by_name("pcm")
            .unwrap()
            .downcast::<AppSink>()
            .unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        Self { pipeline, sink }
    }

    fn hears(&self, tone: bool, step: &str) {
        let mut good = 0;
        let mut blocks = 0;
        let mut peak = 0.0_f32;
        let deadline = Instant::now() + Duration::from_secs(4);
        while good < 8 {
            assert!(
                Instant::now() < deadline,
                "{step}: {blocks} blocks, last peak {peak}"
            );
            if let Some(message) = self
                .pipeline
                .bus()
                .unwrap()
                .pop_filtered(&[gst::MessageType::Error, gst::MessageType::Eos])
            {
                panic!("{step}: {message:?}");
            }
            let Some(sample) = self.sink.try_pull_sample(gst::ClockTime::from_mseconds(50)) else {
                continue;
            };
            let data = sample.buffer().unwrap().map_readable().unwrap();
            assert!(data.len() >= 4);
            blocks += 1;
            peak = data
                .as_slice()
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| f32::from_le_bytes(*v).abs())
                .fold(0.0, f32::max);
            let matches = if tone { peak > 0.01 } else { peak < 0.0001 };
            good = if matches { good + 1 } else { 0 };
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.pipeline.set_state(gst::State::Null).unwrap();
    }
}

type Window = Harness<'static, crate::gui::AnalyzerApp>;

/// Exercise the same window a person uses, in the media script's private home.
/// The session, microphone source and recording client are all live.
fn window(pc: &Pc) -> Window {
    use crate::gui::{AnalyzerApp, Platform};
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    let work = home.join("mic-window");
    assert_eq!(std::env::var_os("APPDATA").unwrap(), work.as_os_str());
    std::fs::create_dir(&work).unwrap();
    crate::settings::SettingsFile {
        language: Some("en".into()),
        check_for_updates: false,
        linux_access: Some(Default::default()),
        ..Default::default()
    }
    .save()
    .unwrap();
    let control = crate::control::GuiControl {
        shared: pc.shared.clone(),
        supervisor_tx: std::sync::mpsc::channel().0,
    };
    let mut app = Harness::builder()
        .with_size(egui::vec2(760., 3600.))
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Linux));
    app.run_steps(6);
    app
}

fn press(app: &mut Window, label: &str) {
    app.run_steps(3);
    app.get_by_role_and_label(Role::Button, label).click();
    app.run_steps(6);
}

fn published() -> Option<String> {
    pulse(&["list", "short", "sources"])
        .lines()
        .find_map(|line| {
            let (id, rest) = line.split_once('\t')?;
            (rest.split('\t').next() == Some(NAME)).then(|| id.to_owned())
        })
}

#[test]
#[ignore = "scripts/test-linux-media.sh provides a private PipeWire session"]
fn pipewire_microphone_needs_fresh_audio_and_stays_silent_after_stop() {
    assert_eq!(std::env::var("ETERNAL_TEST_AUDIO").as_deref(), Ok("mic"));
    assert_eq!(pulse(&["get-default-sink"]), "auto_null");
    let original = pulse(&["get-default-source"]);
    assert_eq!(original, "test_input");
    assert!(published().is_none());
    let pc = Pc::new("mic-linux");
    let key = pc.move_over(wifi(5), 77, 2);
    let mut pad = pc.connect(5, 50_000, 77, &key).unwrap();
    let peer = PeerId::udp(pad.addr);
    let receiver = &pc.shared.microphone;
    let mut app = window(&pc);
    follow(&pc.shared);
    assert!(receiver.status().is_none());
    assert!(published().is_none());
    let can = from_mic(&mut pad, wire::CAPABLE, &[wire::OFFER_VERSION]);
    pc.say(peer, &can);
    follow(&pc.shared);
    until("PipeWire did not register a microphone", || {
        receiver.status() == Some(Status::Ready) && published().is_some()
    });
    follow(&pc.shared);
    assert_eq!(
        pc.camera_says(&mut pad),
        Some((wire::OFFER, wire::offer(true, 0).to_vec()))
    );
    let node = published().unwrap();
    assert_eq!(pulse(&["get-default-source"]), original);
    let reader = Reader::new();
    reader.hears(false, "before consent");
    let sending = AtomicBool::new(true);
    std::thread::scope(|scope| {
        let send = scope.spawn(|| {
            let mut body = vec![0; 4 + 2 * wire::SAMPLES];
            for (i, value) in body[4..].as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let sample = (std::f32::consts::TAU * 7.0 * i as f32 / wire::SAMPLES as f32).sin();
                *value = ((sample * 8000.0) as i16).to_le_bytes();
            }
            let mut count = 0_u32;
            let deadline = Instant::now() + Duration::from_secs(25);
            while sending.load(Ordering::Relaxed) && Instant::now() < deadline {
                count += 1;
                body[..4].copy_from_slice(&count.to_le_bytes());
                let packet = from_mic(&mut pad, wire::PCM, &body);
                pc.say(peer, &packet);
                follow(&pc.shared);
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        reader.hears(true, "shared");
        until("no microphone level", || {
            let view = receiver.view();
            view.status == Some(Status::Live) && view.meter.is_some_and(|m| m.peak > 0.01)
        });
        pulse(&["set-source-mute", NAME, "1"]);
        reader.hears(false, "muted on the desktop");
        until("the microphone still looks unmuted", || {
            receiver.view().device == Some(Device::Muted)
        });
        pulse(&["set-source-mute", NAME, "0"]);
        reader.hears(true, "unmuted on the desktop");
        until("the microphone still looks muted", || {
            receiver.view().device == Some(Device::Ready)
        });
        press(&mut app, "Mute on PC");
        reader.hears(false, "muted from Home");
        press(&mut app, "Unmute on PC");
        reader.hears(true, "unmuted from Home");
        for muted in [true, false] {
            app.key_press_modifiers(
                egui::Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                },
                egui::Key::M,
            );
            app.run_steps(4);
            assert_eq!(receiver.status() == Some(Status::Muted), muted);
            reader.hears(!muted, "Ctrl+Shift+M");
        }
        // The call app can leave or choose the input only after the
        // share starts. This must not trip the output watchdog.
        drop(reader);
        std::thread::sleep(Duration::from_millis(3500));
        assert_eq!(receiver.status(), Some(Status::Live));
        let reader = Reader::new();
        reader.hears(true, "call app reopened");
        press(&mut app, "Stop");
        reader.hears(false, "packets arriving after Stop");
        assert_eq!(published().as_ref(), Some(&node));
        sending.store(false, Ordering::Relaxed);
        send.join().unwrap();
    });
    let stop = from_mic(&mut pad, wire::STOP, &[1]);
    pc.say(peer, &stop);
    follow(&pc.shared);
    assert!(!receiver.view().on_home);
    assert_eq!(pulse(&["get-default-source"]), original);
    // A lost node cannot make old packets audible on a replacement.
    let before = nodes(NAME, None);
    assert_eq!(before.len(), 1);
    assert!(nodes(NAME, Some(before[0])).is_empty());
    until("removed microphone still listed", || published().is_none());
    until("playback worker did not stop", || receiver.view().can_check);
    press(&mut app, "Settings");
    press(&mut app, "Advanced");
    press(&mut app, "Performance");
    press(&mut app, "Check microphone");
    until("microphone was not offered again", || {
        receiver.status() == Some(Status::Ready) && published().is_some()
    });
    let reader = Reader::new();
    reader.hears(false, "recreated after Stop");
    press(&mut app, "Pause microphone");
    assert_eq!(receiver.status(), Some(Status::Paused));
    press(&mut app, "Continue");
    assert_eq!(receiver.status(), Some(Status::Ready));
    reader.hears(false, "Continue does not start a share");
    assert_eq!(pulse(&["get-default-source"]), original);
    assert_eq!(pc.shared.session.lock().peer(), Some(peer));
    drop(app);
    drop(reader);
    drop(pc);
    until("microphone survived its host", || published().is_none());
}
