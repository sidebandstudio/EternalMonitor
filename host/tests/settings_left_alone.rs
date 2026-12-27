//! A start whose settings file can't be read, and one whose file is damaged:
//! what the window says, and what is in the folder afterwards. In a process of
//! its own: it sets the settings folder.
#![cfg(target_os = "macos")]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use eframe::egui::{self, accesskit::Role, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use eternal_host::control::{GuiControl, SharedControl};
use eternal_host::gui::{AnalyzerApp, Platform};
use eternal_host::settings::SettingsFile;

const SAYS: &str = "EternalMonitor can't read its settings file, so it didn't change it.";

/// The app as it starts, with a window or without one.
fn starts() -> (SharedControl, [u8; 16]) {
    let mut saved = SettingsFile::load();
    let token = saved.ensure_auth_token().unwrap();
    let shared = SharedControl::new(9876, 15_000_000);
    shared
        .pairing
        .lock()
        .configure(saved.require_pairing, token);
    shared.computer.restore(saved.computer_name.as_deref());
    (shared, token)
}

fn window(shared: &SharedControl) -> Harness<'static, AnalyzerApp> {
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx: std::sync::mpsc::channel().0,
    };
    let mut window = Harness::builder()
        .with_size(vec2(820.0, 640.0))
        .with_step_dt(0.25)
        .with_theme(egui::Theme::Dark)
        .wgpu()
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Windows));
    window.run_steps(8);
    window
}

/// Changes a setting, as a click in the window does.
fn change(window: &mut Harness<'_, AnalyzerApp>, shared: &SharedControl) {
    shared.pairing.lock().renew_token().unwrap();
    window.run_steps(4);
    assert!(!shared.pairing.lock().take_unsaved(), "the window saved");
}

fn names(folder: &Path) -> Vec<String> {
    let files = std::fs::read_dir(folder).unwrap();
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = names.filter(|name| name.contains("settings")).collect();
    names.sort();
    names
}

#[test]
fn a_settings_file_is_never_lost() {
    let dir = std::env::temp_dir().join(format!("eternal-left-alone-{}", std::process::id()));
    // One folder for each start: what one start knows of its file stays.
    let folder = |name: &str| {
        let folder = dir.join(name).join("EternalMonitor");
        std::fs::create_dir_all(&folder).unwrap();
        std::env::set_var("APPDATA", dir.join(name));
        folder
    };
    std::env::set_var("COMPUTERNAME", "DESK-PC");
    // Nothing answers there: this test asks nobody about updates.
    std::env::set_var("ETERNAL_UPDATE_BASE", "http://127.0.0.1:9");
    let mine = SettingsFile {
        check_for_updates: false,
        computer_name: Some("Studio".into()),
        auth_token_hex: "0123456789abcdef0123456789abcdef".into(),
        ..Default::default()
    };
    let text = serde_json::to_string(&mine).unwrap();

    let here = folder("unreadable");
    let file = here.join("settings.json");
    std::fs::write(&file, &text).unwrap();
    let allow = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&file, mode).unwrap();
    };
    allow(0o000);
    let (shared, _) = starts();
    let mut home = window(&shared);
    home.get_by_label(SAYS);
    home.get_by_role_and_label(Role::Button, "Restart EternalMonitor");
    if let Some(pictures) = std::env::var_os("EM_PICTURES") {
        let picture = home.render().unwrap();
        picture
            .save(Path::new(&pictures).join("settings-left-alone.png"))
            .unwrap();
    }
    allow(0o600);
    change(&mut home, &shared);
    drop(home);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert_eq!(names(&here), ["settings.json"]);

    let here = folder("damaged");
    let file = here.join("settings.json");
    let damaged = text.replace("target_fps", "target_fbs");
    std::fs::write(&file, &damaged).unwrap();
    let (shared, token) = starts();
    let mut home = window(&shared);
    assert!(home.query_by_label(SAYS).is_none());
    change(&mut home, &shared);
    drop(home);
    let kept = std::fs::read_to_string(here.join("settings.damaged-1.json"));
    assert_eq!(kept.unwrap(), damaged);
    assert_eq!(names(&here), ["settings.damaged-1.json", "settings.json"]);
    let saved = SettingsFile::read(&file).unwrap();
    assert_ne!(
        saved.auth_token_hex,
        eternal_host::pairing::token_hex(&token)
    );

    // A new install, and the next start of it.
    let here = folder("new");
    let (shared, token) = starts();
    let home = window(&shared);
    assert!(home.query_by_label(SAYS).is_none());
    drop(home);
    assert_eq!(starts().1, token, "the same pairing at the next start");
    assert_eq!(names(&here), ["settings.json"]);
    std::fs::remove_dir_all(dir).unwrap();
}
