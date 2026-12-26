#![cfg(target_os = "macos")]
//! What the window asks when somebody quits while a button of the deck keeps
//! the microphone off. Nothing here is a real microphone.

use std::sync::Arc;

use eframe::egui::{self, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::{Harness, SnapshotResults};
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::deck::Deck;
use eternal_host::gui::AnalyzerApp;
use eternal_host::settings::SettingsFile;
use eternal_host::stats::{PipelineStats, PIPELINE_STATS};

type Window = Harness<'static, AnalyzerApp>;

fn window(shared: &SharedControl) -> Window {
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx: std::sync::mpsc::channel().0,
    };
    let mut window = Harness::builder()
        .with_size(vec2(820.0, 640.0))
        .with_step_dt(1.0 / 4.0)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::new(cc, control));
    window.run_steps(4);
    window
}

fn pc(deck: Deck) -> SharedControl {
    let mut shared = SharedControl::new(9876, 15_000_000);
    shared.deck = Arc::new(deck);
    shared.pairing.lock().configure(true, [7; 16]);
    // The same QR code in every picture.
    shared.pairing.lock().set_test_qr_key([7; 16]);
    shared
}

/// The next pass hears that the window is to close.
fn close(window: &mut Window) {
    let viewports = &mut window.input_mut().viewports;
    let root = viewports.entry(egui::ViewportId::ROOT).or_default();
    root.events.push(egui::ViewportEvent::Close);
}

/// One pass, and what it told the window to do.
fn told(window: &mut Window) -> Vec<egui::ViewportCommand> {
    window.run_steps(1);
    window.output().viewport_output[&egui::ViewportId::ROOT]
        .commands
        .clone()
}

/// Presses `button` and lets go. What that told the window to do.
fn click(window: &mut Window, button: &str) -> Vec<egui::ViewportCommand> {
    let pos = window.get_by_label(button).rect().center();
    let mut commands = Vec::new();
    for pressed in [true, false] {
        let events = &mut window.input_mut().events;
        events.push(egui::Event::PointerMoved(pos));
        events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        commands.extend(told(window));
    }
    commands
}

const STILL_OFF: &str = "Your microphone is still off.";

/// Somebody quits while a button keeps the microphone off.
fn quit(shared: &SharedControl) -> Window {
    use egui::ViewportCommand::CancelClose;
    let mut window = window(shared);
    // The window can hear of the same close twice.
    for _ in 0..2 {
        close(&mut window);
        assert!(told(&mut window).contains(&CancelClose));
    }
    window.run_steps(4);
    assert!(window.query_all_by_label(STILL_OFF).count() > 0);
    window
}

#[test]
fn a_microphone_that_is_off_is_asked_about_once_before_the_end() {
    use egui::ViewportCommand::{CancelClose, Close};
    let dir = std::env::temp_dir().join(format!("eternal-gui-quit-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("COMPUTERNAME", "DESK-PC");
    SettingsFile {
        check_for_updates: false,
        ..Default::default()
    }
    .save()
    .unwrap();
    let mut stats = PipelineStats::new();
    stats.pipeline_running = true;
    stats.usb_service_reachable = true;
    stats.listen_addr = "192.0.2.10:9876".into();
    *PIPELINE_STATS.lock() = stats;
    let mut results = SnapshotResults::new();
    let microphone = |stuck| pc(Deck::sample_with_the_microphone_off(stuck));
    // It closes for good now.
    let ends = |window: &mut Window, commands: &[egui::ViewportCommand]| {
        assert!(commands.contains(&Close), "{commands:?}");
        close(window);
        assert!(!told(window).contains(&CancelClose));
    };

    let shared = microphone(false);
    let mut asked = quit(&shared);
    results.add(asked.try_snapshot("buttons-quit"));
    let commands = click(&mut asked, "Turn it on");
    ends(&mut asked, &commands);
    assert!(!shared.deck.keeps_a_microphone_off());

    let shared = microphone(false);
    let mut asked = quit(&shared);
    let commands = click(&mut asked, "Leave it off");
    ends(&mut asked, &commands);
    assert!(shared.deck.keeps_a_microphone_off());
    let mut asked = quit(&shared);
    asked.input_mut().events.push(egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    });
    let commands = told(&mut asked);
    ends(&mut asked, &commands);
    assert!(shared.deck.keeps_a_microphone_off());
    // Closed again instead of answered.
    let mut asked = quit(&shared);
    close(&mut asked);
    assert!(!told(&mut asked).contains(&CancelClose));
    assert!(shared.deck.keeps_a_microphone_off());

    let shared = microphone(true);
    let mut asked = quit(&shared);
    click(&mut asked, "Turn it on");
    asked.run_steps(4);
    let failed = "The computer didn't change the sound.";
    assert!(asked.query_by_label(failed).is_some());
    results.add(asked.try_snapshot("buttons-quit-stuck"));
    let commands = click(&mut asked, "Leave it off");
    ends(&mut asked, &commands);

    // Nobody is asked about a microphone that is on, or when the computer
    // shuts down.
    let mut on = window(&pc(Deck::sample()));
    close(&mut on);
    assert!(!told(&mut on).contains(&CancelClose));
    let mut off = window(&microphone(false));
    let told_to_end = &eternal_host::gui::CLOSE_REQUESTED;
    told_to_end.store(true, std::sync::atomic::Ordering::SeqCst);
    close(&mut off);
    assert!(!told(&mut off).contains(&CancelClose));
    told_to_end.store(false, std::sync::atomic::Ordering::SeqCst);
    std::fs::remove_dir_all(&dir).unwrap();
}
