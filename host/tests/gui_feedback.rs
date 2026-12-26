#![cfg(target_os = "macos")]
//! What somebody types into Send feedback stays until it is sent, however the
//! dialog closes. Driven through AccessKit, with the words of both computers.

use eframe::egui::{self, accesskit::Role, pos2, vec2, Key};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::settings::SettingsFile;

type Window = Harness<'static, AnalyzerApp>;
type Closes = fn(&mut Window);

const TYPED: &str = "The picture stops when I plug in my headphones.";
/// Each closes the dialog without sending anything.
const WAYS: [(&str, Closes); 3] = [
    ("a click beside it", |window| {
        for pressed in [true, false] {
            window.event(egui::Event::PointerButton {
                pos: pos2(30.0, 320.0),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            window.run_steps(1);
        }
    }),
    ("Escape", |window| window.key_press(Key::Escape)),
    ("Close", |window| press(window, "Close")),
];

fn window(platform: Platform) -> Window {
    SettingsFile {
        check_for_updates: false,
        feedback_ask_done: true,
        ..Default::default()
    }
    .save()
    .unwrap();
    let (supervisor_tx, commands) = std::sync::mpsc::channel();
    std::mem::forget(commands);
    let shared = SharedControl::new(0, 15_000_000);
    let control = GuiControl {
        shared,
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(vec2(820.0, 640.0))
        .with_step_dt(1.0 / 4.0)
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, platform));
    window.run_steps(4);
    window
}

fn press(window: &mut Window, button: &str) {
    window.get_by_role_and_label(Role::Button, button).click();
    window.run_steps(4);
}

fn open(window: &mut Window) {
    press(window, "Help");
    press(window, "Send feedback");
}

fn write(window: &mut Window, text: &str) {
    window.get_by_role(Role::MultilineTextInput).click();
    window.run_steps(2);
    window.get_by_role(Role::MultilineTextInput).type_text(text);
    window.run_steps(2);
}

fn message(window: &Window) -> Option<String> {
    let field = window.query_by_role(Role::MultilineTextInput)?;
    Some(field.accesskit_node().value().unwrap_or_default())
}

#[test]
fn a_typed_message_stays_until_it_is_sent() {
    let dir = std::env::temp_dir().join(format!("eternal-gui-feedback-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    // This test never touches the user's real settings.
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("HOME", &dir);

    let mut lost = Vec::new();
    for platform in [Platform::Windows, Platform::Mac] {
        for (way, close) in WAYS {
            let mut window = window(platform);
            open(&mut window);
            assert_eq!(message(&window).as_deref(), Some(""));
            write(&mut window, TYPED);
            assert_eq!(message(&window).as_deref(), Some(TYPED));
            close(&mut window);
            window.run_steps(4);
            assert_eq!(message(&window), None, "{way} closes it");
            open(&mut window);
            if message(&window).as_deref() != Some(TYPED) {
                lost.push((platform == Platform::Mac, way));
            }
        }
    }
    assert!(lost.is_empty(), "gone (on a Mac, after): {lost:?}");

    // Handed over and closed: the next one starts empty. A click beside the
    // dialog, as to come back to the window, is no answer to that.
    for (way, close) in WAYS {
        let mut window = window(Platform::Windows);
        open(&mut window);
        write(&mut window, TYPED);
        press(&mut window, "Copy message");
        close(&mut window);
        window.run_steps(4);
        open(&mut window);
        let left = if way == "Close" { "" } else { TYPED };
        assert_eq!(message(&window).as_deref(), Some(left), "{way}");
    }

    // What the check found is no message of the user's, and joins one.
    let mut window = window(Platform::Windows);
    let get_help = |window: &mut Window| {
        press(window, "Help");
        press(window, "Check connection");
        press(window, "Get help");
        message(window).unwrap()
    };
    let found = get_help(&mut window);
    assert!(!found.is_empty());
    press(&mut window, "Close");
    open(&mut window);
    assert_eq!(message(&window).as_deref(), Some(""));
    write(&mut window, TYPED);
    press(&mut window, "Close");
    let both = get_help(&mut window);
    assert!(
        both.starts_with(TYPED) && both.len() > TYPED.len(),
        "{both}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
