//! The window that `scripts/e2e_every_role.sh` clicks in without a screen: a
//! click changes the real window's mode, and `now.json` says so. In its own
//! process, because the settings folder comes from the environment.
#![cfg(all(debug_assertions, feature = "test-hooks"))]

use std::sync::mpsc;

use eternal_host::control::{GuiControl, SharedControl, SupervisorCommand};
use eternal_host::gui::test_window::{modes, TestWindow};
use serde_json::Value;

#[test]
fn a_click_in_the_file_is_one_in_the_window() {
    let dir = std::env::temp_dir().join(format!("eternal-test-window-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("EternalMonitor")).unwrap();
    std::env::set_var("APPDATA", &dir);
    std::env::set_var("HOME", &dir);
    let (supervisor_tx, commands) = mpsc::channel();
    let shared = SharedControl::new(0, 10_000_000);
    let control = GuiControl {
        shared,
        supervisor_tx,
    };
    let mut window = TestWindow::new(control, dir.clone(), false);
    let now = || -> Value {
        serde_json::from_slice(&std::fs::read(dir.join("now.json")).unwrap()).unwrap()
    };
    window.pass();
    let first = now();
    assert_eq!(
        (&first["clicked"], &first["who"]),
        (&0.into(), &"nobody".into())
    );
    assert_eq!(first["mode"], "mirror");
    while commands.try_recv().is_ok() {}

    let names = modes().into_iter().map(|(name, _)| name);
    let clicks = names.clone().skip(1).map(|name| ("tray", name));
    for (n, (at, choose)) in clicks.chain(names.map(|name| ("home", name))).enumerate() {
        let click = serde_json::json!({ "number": n + 1, "at": at, "choose": choose });
        std::fs::write(dir.join("click.json"), click.to_string()).unwrap();
        window.pass();
        let after = now();
        assert_eq!(after["clicked"], n + 1);
        assert_eq!(after["mode"], choose, "{at}");
        let told: Vec<_> = commands.try_iter().collect();
        assert!(
            told.contains(&SupervisorCommand::RestartIfOn),
            "{at} {choose}: {told:?}"
        );
        window.pass();
        assert!(commands.try_recv().is_err(), "clicked once");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
