#![cfg(target_os = "macos")]
//! The app's header as the window's bar: as large as the system would have
//! it whatever the page's zoom, and on a Mac it moves the window with a
//! question open too, which it never closes.

use eframe::egui::{self, accesskit::Role, pos2, vec2, Pos2, Rect, Vec2, ViewportCommand};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::settings::SettingsFile;

type Window = Harness<'static, AnalyzerApp>;

const OPENS: Vec2 = vec2(820.0, 640.0);
const TYPED: &str = "Could the clock be larger?";

fn window(platform: Platform, size: Vec2) -> Window {
    SettingsFile {
        check_for_updates: false,
        feedback_ask_done: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    let (supervisor_tx, commands) = std::sync::mpsc::channel();
    std::mem::forget(commands);
    let control = GuiControl {
        shared: SharedControl::new(0, 15_000_000),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(size)
        .with_step_dt(1.0 / 10.0)
        .build_eframe(|cc| {
            AnalyzerApp::for_platform(cc, control, platform).with_its_own_bar(false)
        });
    window.run_steps(6);
    window
}

fn press(window: &mut Window, button: &str) {
    window.get_by_role_and_label(Role::Button, button).click();
    window.run_steps(6);
}

/// Where something is on the screen, in pixels.
fn pixels(window: &Window, button: &str) -> Rect {
    let rect = window.get_by_role_and_label(Role::Button, button).rect();
    rect * window.ctx.pixels_per_point()
}

fn the_bar_keeps_its_size_whatever_the_zoom() {
    let of_windows = ["Minimize", "Maximize", "Close", "Help", "Settings"];
    let of_a_mac = ["Help", "Settings"];
    for (platform, buttons) in [
        (Platform::Windows, &of_windows[..]),
        (Platform::Mac, &of_a_mac[..]),
    ] {
        let mut window = window(platform, OPENS);
        let places = |window: &Window| -> Vec<Rect> {
            buttons.iter().map(|name| pixels(window, name)).collect()
        };
        let before = places(&window);
        for zoom in [0.2, 0.5, 1.5, 3.0, 5.0] {
            window.ctx.set_zoom_factor(zoom);
            window.set_size(OPENS / zoom);
            window.run_steps(6);
            assert_eq!(window.ctx.pixels_per_point(), zoom);
            for (name, (now, before)) in buttons.iter().zip(places(&window).iter().zip(&before)) {
                let off = [now.min - before.min, now.max - before.max];
                assert!(
                    off.iter().all(|off| off.length() < 3.0),
                    "{name} at {zoom}: {now:?}, was {before:?}"
                );
            }
        }
    }
}

/// One step for each event; whether the window was told to move.
fn does(window: &mut Window, events: impl IntoIterator<Item = egui::Event>) -> bool {
    let mut moves = false;
    for event in events {
        window.event(event);
        window.run_steps(1);
        let output = &window.output().viewport_output[&egui::ViewportId::ROOT];
        moves |= output.commands.contains(&ViewportCommand::StartDrag);
    }
    moves
}

fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    }
}

fn drag(from: Pos2) -> [egui::Event; 4] {
    let to = from + vec2(30.0, 16.0);
    [
        egui::Event::PointerMoved(from),
        button(from, true),
        egui::Event::PointerMoved(to),
        button(to, false),
    ]
}

fn click(at: Pos2) -> [egui::Event; 3] {
    [
        egui::Event::PointerMoved(at),
        button(at, true),
        button(at, false),
    ]
}

fn typed(window: &Window) -> Option<String> {
    let field = window.query_by_role(Role::MultilineTextInput)?;
    Some(field.accesskit_node().value().unwrap_or_default())
}

/// As it opens, and so low that the dialog reaches into the header.
fn a_mac_moves_with_a_dialog_open() {
    for size in [OPENS, vec2(760.0, 480.0)] {
        let mut window = window(Platform::Mac, size);
        let free = pos2(400.0, 22.0);
        assert!(does(&mut window, drag(free)), "without a dialog");
        press(&mut window, "Help");
        press(&mut window, "Send feedback");
        window.get_by_role(Role::MultilineTextInput).click();
        window.run_steps(2);
        window
            .get_by_role(Role::MultilineTextInput)
            .type_text(TYPED);
        window.run_steps(2);
        let dialog = window.ctx.memory(|memory| {
            let layer = memory.top_modal_layer().expect("the dialog");
            memory.area_rect(layer.id).expect("its place")
        });
        let beside = [pos2(110.0, 22.0), pos2(size.x - 60.0, 22.0)];
        let above = pos2(400.0, dialog.top().min(44.0) / 2.0);
        let above = (dialog.top() > 4.0).then_some(above);
        for at in beside.into_iter().chain(above) {
            assert!(does(&mut window, drag(at)), "{size}: at {at}");
            does(&mut window, click(at).into_iter().chain(click(at)));
            window.run_steps(6);
            assert_eq!(typed(&window).as_deref(), Some(TYPED), "{size}: at {at}");
        }
        // The dialog itself still takes the mouse.
        assert!(!does(
            &mut window,
            drag(dialog.center_top() + vec2(0.0, 8.0))
        ));
        press(&mut window, "Idea");
        assert_eq!(typed(&window).as_deref(), Some(TYPED));
        press(&mut window, "Close");
        assert_eq!(typed(&window), None);
        assert!(does(&mut window, drag(free)), "closed again");
    }
}

/// The switch in Settings is there on both systems, off at first, and what it
/// says is saved beside everything else.
fn settings_have_the_normal_bar() {
    for platform in [Platform::Windows, Platform::Mac] {
        // So high that every row shows without scrolling.
        let mut window = window(platform, vec2(820.0, 2600.0));
        press(&mut window, "Settings");
        press(&mut window, "Advanced");
        window.run_steps(14);
        for on in [true, false] {
            let before = SettingsFile::load();
            assert_eq!(before.normal_title_bar, !on);
            window
                .get_by_role_and_label(Role::CheckBox, "Use the normal window bar")
                .click_accesskit();
            window.run_steps(20);
            let now = SettingsFile::load();
            assert_eq!(now.normal_title_bar, on);
            assert!(now.feedback_ask_done && !now.check_for_updates);
        }
    }
}

#[test]
fn the_header_is_the_windows_bar() {
    let dir = std::env::temp_dir().join(format!("eternal-gui-bar-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("HOME", &dir);
    the_bar_keeps_its_size_whatever_the_zoom();
    a_mac_moves_with_a_dialog_open();
    settings_have_the_normal_bar();
    let _ = std::fs::remove_dir_all(&dir);
}
