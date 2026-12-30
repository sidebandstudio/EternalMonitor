#![cfg(target_os = "linux")]
//! Drive the real Linux window through its accessibility tree. No screenshot
//! references, display server, live settings or paired tablet are needed.

use eframe::egui::{self, accesskit::Role};
use egui_kittest::{
    kittest::{By, NodeT, Queryable},
    Harness,
};
use eternal_host::{
    arrangement::{MonitorName, Screen},
    capture::linux::{self, Access},
    control::{
        CaptureTarget, GuiControl, SharedControl, SupervisorCommand, VddStatus,
        CAPTURE_VIRTUAL_SENTINEL,
    },
    gui::{AnalyzerApp, Platform, ScreenMode},
    i18n::Lang,
    settings::SettingsFile,
    stats::{PipelineStats, PIPELINE_STATS},
};

#[path = "support/gui_stream.rs"]
mod gui_stream;
#[cfg(feature = "browser-viewer")]
#[path = "support/tapper.rs"]
mod tapper;
#[path = "support/window.rs"]
mod window;
use window::{name_of, nothing_is_covered};

const WIDTH: f32 = 760.;
type Window = Harness<'static, AnalyzerApp>;

fn show(settings: SettingsFile, height: f32) -> Window {
    window_with_control(settings, height).0
}

fn window_with_control(
    settings: SettingsFile,
    height: f32,
) -> (
    Window,
    SharedControl,
    std::sync::mpsc::Receiver<SupervisorCommand>,
) {
    let connected = settings.capture_display.is_some();
    settings.save().unwrap();
    let mut shared = SharedControl::new(9876, 15_000_000);
    linux::install(&mut shared, None, &settings).unwrap();
    *shared.listen_on.lock() = settings.listen_on.clone();
    if connected {
        shared.pairing.lock().configure(true, gui_stream::TOKEN);
        if settings.capture_display.as_deref() == Some(CAPTURE_VIRTUAL_SENTINEL) {
            *shared.capture_target.lock() = CaptureTarget::VirtualExtended;
            *shared.vdd_status.lock() = VddStatus::Active;
        }
        gui_stream::stream_to_an_ipad(&shared);
    } else {
        let credentials = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join(format!("keys-{:x}", getrandom::u64().unwrap()));
        eternal_host::transport::v3::enable_in(
            &shared,
            &credentials,
            eternal_credstore::keyring::MemKeyring::flushing(),
        );
    }
    let (supervisor_tx, commands) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared: shared.clone(),
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(egui::vec2(WIDTH, height))
        .with_pixels_per_point(1.)
        .with_theme(egui::Theme::Dark)
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Linux));
    window.run_steps(6);
    (window, shared, commands)
}

fn id(name: &str) -> By<'_> {
    By::new().predicate(move |node| match node.author_id() {
        Some(id) => id == name,
        None => name_of(node).as_deref() == Some(name),
    })
}

fn click(h: &mut Window, name: &str, role: Role) {
    h.get(id(name).role(role)).scroll_to_me();
    h.run_steps(6);
    h.get(id(name).role(role)).click();
    h.run_steps(8);
}

fn settings(language: &str, access: Option<Access>) -> SettingsFile {
    SettingsFile {
        check_for_updates: false,
        language: Some(language.to_owned()),
        linux_access: access,
        ..Default::default()
    }
}

#[test]
fn permissions_and_full_settings_fit_the_linux_window_in_every_language() {
    let work = std::env::temp_dir().join(format!("em-linux-tests-{:x}", getrandom::u64().unwrap()));
    std::fs::create_dir(&work).unwrap();
    // Include the PipeWire microphone setup without contacting a desktop.
    let runtime = work.join("runtime");
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&runtime)
        .unwrap();
    std::env::set_var("XDG_RUNTIME_DIR", &runtime);
    std::env::set_var("PIPEWIRE_RUNTIME_DIR", &runtime);
    std::env::remove_var("PIPEWIRE_REMOTE");
    // A private test process. No desktop grants and no user's autostart file.
    for key in ["APPDATA", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "HOME"] {
        std::env::set_var(key, &work);
    }
    for key in [
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "WAYLAND_SOCKET",
        "DBUS_SESSION_BUS_ADDRESS",
        "ETERNAL_CAPTURE",
    ] {
        std::env::remove_var(key);
    }
    std::env::set_var("XDG_SESSION_TYPE", "x11");
    std::env::set_var("ETERNAL_UPDATE_BASE", "http://127.0.0.1:9");
    reset_stats();
    let access = Access {
        input: true,
        pen: false,
        deck: true,
        ease_crossing: false,
    };
    {
        let mut first = show(settings("en", None), 560.);
        assert!(SettingsFile::load().linux_access.is_none());
        click(&mut first, "Touch, mouse and keyboard", Role::CheckBox);
        click(&mut first, "Deck", Role::CheckBox);
        click(&mut first, "Continue", Role::Button);
        assert_eq!(SettingsFile::load().linux_access, Some(access));
        nothing_is_covered(&first, WIDTH, "Home");
    }
    exercise_linux_controls(access);
    exercise_monitor_choice(access);
    #[cfg(feature = "browser-viewer")]
    exercise_browser_controls(access);
    // An ordinary X11 pointer can be a tablet without native pressure.
    // Restoring the last mode must also respect a later withdrawal of access.
    for (granted, expected) in [
        (access, ScreenMode::Tablet),
        (Access::default(), ScreenMode::Mirror),
    ] {
        let mut app = show(
            SettingsFile {
                tablet_mode: true,
                ..settings("en", Some(granted))
            },
            720.,
        );
        assert_eq!(app.state().chosen_in_tray(), Some(expected));
        app.state_mut().choose_in_tray(ScreenMode::Mirror);
        app.state_mut().choose_in_tray(ScreenMode::Tablet);
        app.run_steps(4);
        assert_eq!(app.state().chosen_in_tray(), Some(expected));
    }
    for lang in Lang::ALL {
        let code = lang.code();
        // A saved card from a disconnected dock must be removable even if
        // Linux now has no render devices. This also exercises the widest row.
        let mut h = show(
            SettingsFile {
                linux_graphics_card: Some("10de:ffff@ffff:ff:ff.7".into()),
                ..settings(code, Some(access))
            },
            4500.,
        );
        let shown = eternal_host::i18n::active();
        if shown != lang && std::env::var_os("ETERNAL_TEST_ALL_FONTS").is_none() {
            // Without the system font the application falls back to English.
            // The desktop CI job installs all faces and requires each language.
            assert_eq!(shown, Lang::En);
            eprintln!("Skipping {code} layout because its font is missing");
            continue;
        }
        assert_eq!(shown, lang);
        eprintln!("Checking Linux UI in {}", shown.code());
        assert!(
            h.query(id("My iPad can't find this PC")).is_some(),
            "{code}: reach check"
        );
        click(&mut h, "Settings", Role::Button);
        click(&mut h, "Advanced", Role::Button);
        h.run_steps(20);
        nothing_is_covered(&h, WIDTH, &format!("{code} Settings"));
        for label in [
            "Desktop access",
            "Touch, mouse and keyboard",
            "Ease cursor crossing",
            "Open when I sign in",
            "Language",
            "Second screen size",
            "Orientation",
            "Frame rate limit",
            "Graphics card",
            "Video encoder",
            "Quality limit",
            "Address",
            "Performance",
            "PC audio",
            "Check now",
        ] {
            assert_ne!(h.query_all(id(label)).count(), 0, "{code}: {label}");
        }
        for other in [
            "Open when Windows starts",
            "Let Windows choose",
            "Windows Firewall",
            "Open Windows Security",
        ] {
            assert_eq!(h.query_all(id(other)).count(), 0, "{code}: {other}");
        }
        if code == "en" {
            click(&mut h, "Ease cursor crossing", Role::CheckBox);
            assert_eq!(
                SettingsFile::load().linux_access,
                Some(Access {
                    ease_crossing: true,
                    ..access
                })
            );
            click(&mut h, "Graphics card", Role::ComboBox);
            h.get(id("Automatic").role(Role::Button)).click();
            h.run_steps(10);
            assert_eq!(SettingsFile::load().linux_graphics_card, None);
            click(&mut h, "Second screen size", Role::ComboBox);
            for size in ["2360 × 1640", "2360 × 1240", "2732 × 2048"] {
                assert!(
                    h.root()
                        .children_recursive()
                        .any(|node| name_of(&node.accesskit_node())
                            .is_some_and(|text| text.contains(size))),
                    "missing {size}"
                );
            }
            h.get(id("2360 × 1240")).click();
            h.run_steps(10);
            assert_eq!(SettingsFile::load().linux_default_size, Some((2360, 1240)));
        }
        click(&mut h, "Performance", Role::Button);
        for button in ["Run diagnostics", "Copy logs", "Check microphone"] {
            assert!(
                h.query(id(button).role(Role::Button)).is_some(),
                "{code}: {button}"
            );
        }
        nothing_is_covered(&h, WIDTH, &format!("{code} Performance"));
        click(&mut h, "Back", Role::Button);
        assert!(
            h.query(id("Advanced").role(Role::Button)).is_some(),
            "{code}: back to Settings"
        );
        drop(h);
        let mut connected = show(
            SettingsFile {
                capture_display: Some(eternal_host::control::CAPTURE_VIRTUAL_SENTINEL.into()),
                ..settings(code, Some(access))
            },
            560.,
        );
        assert_eq!(eternal_host::i18n::active(), lang);
        assert!(
            connected.query(id("Disconnect")).is_some(),
            "{code}: Disconnect"
        );
        nothing_is_covered(&connected, WIDTH, &format!("{code} attached"));
        for label in ["Streaming", "Turn upright", "iPad settings"] {
            assert!(
                connected.query_all(id(label)).count() > 0,
                "{code}: {label}"
            );
        }
        click(&mut connected, "Live performance", Role::Button);
        assert!(connected.query(id("Run diagnostics")).is_some());
        if lang == Lang::En {
            check_diagnostics(&mut connected);
        }
        click(&mut connected, "Back", Role::Button);
        assert!(
            connected.query(id("Disconnect")).is_some(),
            "{code}: back to Home"
        );
        click(&mut connected, "iPad settings", Role::Button);
        assert!(
            connected.query_all(id("Picture")).count() > 0,
            "{code}: Picture"
        );
        nothing_is_covered(&connected, WIDTH, &format!("{code} iPad settings"));
        click(&mut connected, "Back", Role::Button);
        click(&mut connected, "Disconnect", Role::Button);
        assert_eq!(eternal_host::i18n::active(), lang);
        assert!(
            connected.query(id("Disconnect")).is_none(),
            "{code}: still connected"
        );
        reset_stats();
    }
    exercise_desktop_links(access, &work);
    std::fs::remove_dir_all(work).unwrap();
}

/// Run the actual two-second scan and inspect the copy action in egui.
/// The host is paired, but no desktop has delivered a picture yet.
fn check_diagnostics(h: &mut Window) {
    use std::time::{Duration, Instant};
    click(h, "Run diagnostics", Role::Button);
    let until = Instant::now() + Duration::from_secs(4);
    while h.query(id("Copy").role(Role::Button)).is_none() {
        assert!(Instant::now() < until, "diagnostics never finished");
        std::thread::sleep(Duration::from_millis(30));
        h.run_steps(1);
    }
    let copy = || id("Copy").role(Role::Button);
    h.get(copy()).scroll_to_me();
    h.run_steps(6);
    nothing_is_covered(h, WIDTH, "Diagnostics report");
    h.get(copy()).click();
    let mut copies = vec![];
    for _ in 0..6 {
        h.run_steps(1);
        for command in &h.output().platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                copies.push(text.clone());
            }
        }
    }
    assert_eq!(copies.len(), 1);
    let report = &copies[0];
    for field in [
        "Diagnostics",
        "Screen",
        "Waiting for frames",
        "Network",
        "USB",
        "3.2 ms",
        "Camera",
    ] {
        assert!(report.contains(field), "missing {field:?} in {report}");
    }
    for wrong in [
        "Test iPad Pro",
        "Reference PC",
        "192.0.2.10",
        "1920 × 1080",
        "0.00%",
        "Windows",
    ] {
        assert!(!report.contains(wrong), "unexpected {wrong:?} in {report}");
    }
    assert!(h.query(id("Check connection").role(Role::Button)).is_some());
}

/// Only the stand-ins are on PATH. The desktop buttons can never start a
/// real control center, including when the first choice is unavailable.
fn exercise_desktop_links(access: Access, work: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let bin = work.join("settings-programs");
    std::fs::create_dir(&bin).unwrap();
    for program in ["gnome-control-center", "systemsettings", "kcmshell6"] {
        let path = bin.join(program);
        std::fs::write(
            &path,
            r#"#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*" >> "$HOME/opened"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::env::set_var("PATH", &bin);
    let opened = work.join("opened");
    let check = |expected: &str| {
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            let calls = std::fs::read_to_string(&opened).unwrap_or_default();
            if calls.ends_with('\n') {
                assert_eq!(calls, format!("{expected}\n"));
                std::fs::remove_file(&opened).unwrap();
                return;
            }
            assert!(Instant::now() < until, "no request to open {expected}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    for (desktop, display, network) in [
        (
            "GNOME",
            "gnome-control-center display",
            "gnome-control-center network",
        ),
        (
            "Plasma:KDE",
            "systemsettings kcm_kscreen",
            "systemsettings kcm_networkmanagement",
        ),
        (
            "kde",
            "kcmshell6 kcm_kscreen",
            "kcmshell6 kcm_networkmanagement",
        ),
    ] {
        if desktop == "kde" {
            std::fs::remove_file(bin.join("systemsettings")).unwrap();
        }
        std::env::set_var("XDG_CURRENT_DESKTOP", desktop);
        reset_stats();
        PIPELINE_STATS.lock().listen_addr = "unknown:9876".into();
        // A selected adapter keeps the automatic address check from
        // replacing this offline state with the test machine's real IP.
        let mut offline = show(
            SettingsFile {
                listen_on: eternal_host::network::ListenOn::Adapter("Offline".into()),
                ..settings("en", Some(access))
            },
            900.,
        );
        click(&mut offline, "Open network settings", Role::Button);
        check(network);
        drop(offline);

        reset_stats();
        let (mut connected, shared, _commands) = window_with_control(
            SettingsFile {
                capture_display: Some(CAPTURE_VIRTUAL_SENTINEL.into()),
                ..settings("en", Some(access))
            },
            900.,
        );
        shared.desk.fail_for_test();
        connected.run_steps(5);
        click(
            &mut connected,
            "Arrange it in System Settings",
            Role::Button,
        );
        check(display);
    }
}

/// X11 can select a RandR output directly. Wayland has to send the
/// request back through the desktop's screen chooser.
fn exercise_monitor_choice(access: Access) {
    let main = Screen {
        id: (1, 1),
        ipad: false,
        left: 0,
        top: 0,
        width: 1920,
        height: 1080,
    };
    let second = Screen {
        id: (1, 2),
        left: 1920,
        width: 2560,
        height: 1440,
        ..main
    };
    let named = |screen: Screen, connector: &str| MonitorName {
        id: screen.id,
        device: connector.into(),
        name: connector.into(),
        built_in: false,
    };
    let connected = || {
        reset_stats();
        let (mut h, shared, commands) = window_with_control(
            SettingsFile {
                capture_display: Some(String::new()),
                ..settings("en", Some(access))
            },
            3800.,
        );
        shared.desk.seen(0, vec![main, second], None);
        shared
            .desk
            .named(vec![named(main, "DP-1"), named(second, "DP-2")]);
        h.run_steps(6);
        (h, shared, commands)
    };
    {
        let (mut h, shared, commands) = connected();
        let button = h.get_by_role_and_label(Role::RadioButton, "DP-2");
        assert_eq!(
            button.accesskit_node().data().description(),
            Some("2560 × 1440")
        );
        button.click();
        h.run_steps(6);
        assert_eq!(
            *shared.capture_target.lock(),
            CaptureTarget::Output("DP-2".into())
        );
        let saved = SettingsFile::load();
        assert_eq!(saved.capture_display.as_deref(), Some("DP-2"));
        assert_eq!(saved.mirror_display.as_deref(), Some("DP-2"));
        assert_eq!(saved.tablet_display, None);
        assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
        shared.desk.seen(0, vec![main], None);
        shared.desk.named(vec![named(main, "DP-1")]);
        h.run_steps(6);
        assert!(commands.try_recv().is_err());
        assert_eq!(SettingsFile::load().mirror_display.as_deref(), Some("DP-2"));
        click(&mut h, "Use the main monitor", Role::Button);
        assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);
        assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
        assert_eq!(SettingsFile::load().mirror_display, None);
    }
    std::env::set_var("XDG_SESSION_TYPE", "wayland");
    {
        let (mut h, shared, commands) = connected();
        assert!(h
            .query_by_role_and_label(Role::RadioButton, "DP-2")
            .is_none());
        click(&mut h, "Settings", Role::Button);
        click(&mut h, "Advanced", Role::Button);
        h.run_steps(12);
        h.get_by_label("Mirror this monitor");
        click(&mut h, "Choose…", Role::Button);
        assert_eq!(commands.try_recv(), Ok(SupervisorCommand::Restart));
        assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);
        assert_eq!(SettingsFile::load().mirror_display, None);
    }
    std::env::set_var("XDG_SESSION_TYPE", "x11");
    reset_stats();
}

/// From the real Home cards, change desktop access and inspect the saved
/// choices. The live portal and input devices are tested separately.
fn exercise_linux_controls(access: Access) {
    let mut blocked = show(
        SettingsFile {
            capture_display: Some(eternal_host::control::CAPTURE_VIRTUAL_SENTINEL.into()),
            ..settings("en", Some(Access::default()))
        },
        900.,
    );
    blocked.get_by_label("Graphics tablet").click();
    blocked.run_steps(12);
    blocked.get_by_label_contains("Turn on Touch, mouse and keyboard");
    assert_eq!(SettingsFile::load().linux_access, Some(Access::default()));
    click(&mut blocked, "Touch, mouse and keyboard", Role::CheckBox);
    assert!(SettingsFile::load().linux_access.unwrap().input);
    assert!(blocked
        .query_by_label_contains("Turn on Touch, mouse and keyboard")
        .is_none());
    drop(blocked);
    reset_stats();

    let mut h = show(settings("en", Some(access)), 3900.);
    click(&mut h, "Settings", Role::Button);
    h.run_steps(12);
    for on in [false, true] {
        click(
            &mut h,
            "Keep running when I close the window",
            Role::CheckBox,
        );
        assert_eq!(SettingsFile::load().keep_running_in_tray, on);
        click(&mut h, "Deck", Role::CheckBox);
        assert_eq!(SettingsFile::load().linux_access.unwrap().deck, on);
    }

    if h.query_by_label_contains("Linux couldn't open /dev/uinput")
        .is_some()
    {
        assert!(h.query(id("Show a ring where the Pencil is")).is_none());
        assert!(
            std::env::var_os("ETERNAL_TEST_LINUX_PEN").is_none(),
            "the test host needs access to /dev/uinput"
        );
    } else {
        click(&mut h, "Apple Pencil", Role::CheckBox);
        assert!(SettingsFile::load().linux_access.unwrap().pen);
        let before = SettingsFile::load().tablet_ring;
        click(&mut h, "Show a ring where the Pencil is", Role::CheckBox);
        assert_ne!(SettingsFile::load().tablet_ring, before);
        click(&mut h, "Apple Pencil", Role::CheckBox);
        assert_eq!(SettingsFile::load().linux_access, Some(access));
        assert!(h.query(id("Show a ring where the Pencil is")).is_none());
    }
    for lang in [Lang::Fr, Lang::En] {
        click(&mut h, "Language", Role::ComboBox);
        click(&mut h, lang.native_name(), Role::Button);
        h.run_steps(12);
        assert_eq!(SettingsFile::load().language.as_deref(), Some(lang.code()));
        assert_eq!(eternal_host::i18n::active(), lang);
    }
    click(&mut h, "Check connection", Role::Button);
    h.run_steps(20);
    click(&mut h, "Firewall on this PC", Role::Button);
    h.run_steps(20);
    h.get_by_label("sudo ufw status");
    copy_last_command(&mut h, "sudo ufw status");
    let address = id("linux-firewall-address").role(Role::TextInput);
    h.get(address).click();
    h.run_steps(2);
    h.get(id("linux-firewall-address").role(Role::TextInput))
        .type_text("192.168.100.100");
    h.run_steps(8);
    // No streaming listener in the harness. Undo must work even here.
    h.get_by_label_contains(
        "sudo ufw delete allow in proto udp from 192.168.100.100 to any port 9876",
    );
    assert!(h.query_by_label_contains("sudo ufw allow in").is_none());
    let port = || id("linux-firewall-original-port").role(Role::TextInput);
    h.get(port()).click();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.get(port()).type_text("19876");
    h.run_steps(8);
    let undo = "sudo ufw delete allow in proto udp from 192.168.100.100 to any port 19876";
    h.get_by_label(undo);
    copy_last_command(&mut h, undo);
    h.get(port()).click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.get(port()).type_text("/udp");
    h.run_steps(5);
    h.get_by_label_contains("Enter a port number from 1 to 65535");
    assert!(h.query_by_label_contains("sudo ufw delete allow").is_none());
    h.get(id("linux-firewall-address").role(Role::TextInput))
        .click();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.get(id("linux-firewall-address").role(Role::TextInput))
        .type_text("/24");
    h.run_steps(8);
    h.get_by_label_contains("Enter one private IPv4 address");
    assert!(h.query_by_label_contains("sudo ufw delete allow").is_none());
}

/// Exercise the displayed command and the button beside it. Inspect what
/// egui would put on the clipboard without touching the real clipboard.
fn copy_last_command(h: &mut Window, expected: &str) {
    let copy = || id("Copy command").role(Role::Button);
    h.get_all(copy()).last().unwrap().scroll_to_me();
    h.run_steps(6);
    h.get_all(copy()).last().unwrap().click();
    let mut copied = Vec::new();
    for _ in 0..6 {
        h.run_steps(1);
        for command in &h.output().platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                copied.push(text.clone());
            }
        }
    }
    assert_eq!(copied, [expected]);
    h.get(id("Copied").role(Role::Button));
}

/// A controller can borrow a display and turn it. An unrelated save
/// keeps the owner's settings. Even a direct wish from a read-only
/// session must do nothing.
#[cfg(feature = "browser-viewer")]
fn exercise_browser_controls(access: Access) {
    use eternal_host::{
        supervisor::CURRENT_GENERATION, transport::link::PeerId, vdd_settings::Orientation,
    };
    use eternal_wire::v2::control::{
        ControlMessage, FEATURE_SCREEN_CONTROLS, FEATURE_TABLET, FEATURE_WANTS_INPUT, MODE_MIRROR,
        MODE_SECOND_SCREEN, MODE_TABLET, SCREEN_MODE, SCREEN_TURN, TURN_UPRIGHT,
    };
    use std::{sync::atomic::Ordering, time::Instant};

    for (control, local_change) in [(false, false), (true, false), (true, true)] {
        reset_stats();
        let (mut app, shared, commands) = window_with_control(settings("en", Some(access)), 3400.);
        let peer = PeerId::browser(9);
        shared.pairing.lock().configure(true, gui_stream::TOKEN);
        let mut hello = gui_stream::hello(12, gui_stream::TOKEN);
        let ControlMessage::Hello2(info) = &mut hello else {
            unreachable!()
        };
        info.feature_caps = FEATURE_SCREEN_CONTROLS | FEATURE_TABLET;
        if control {
            info.feature_caps |= FEATURE_WANTS_INPUT;
        }
        let device = info.device_id;
        let start = shared.session.lock().handle_control(
            peer,
            0,
            hello,
            &gui_stream::Pc(&shared),
            Instant::now(),
        );
        assert_eq!(start.new_target, Some(peer));
        app.run_steps(5);
        let mut browser = tapper::Tapper::new(&shared, device);
        assert_eq!(browser.hears().mode, MODE_MIRROR);
        if local_change {
            // A local choice overrides even a pending tablet handshake.
            assert_ne!(browser.hears().modes & (1 << MODE_TABLET), 0);
            browser.tap(SCREEN_MODE, MODE_TABLET);
            app.run_steps(5);
            assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
            assert_eq!(browser.hears().mode, MODE_TABLET);
            assert!(!SettingsFile::load().tablet_mode);
            CURRENT_GENERATION.fetch_add(1, Ordering::SeqCst);
            app.state_mut().choose_in_tray(ScreenMode::Second);
            app.run_steps(5);
            assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
            shared.session.lock().link_lost(peer.link);
            app.run_steps(5);
            assert_eq!(app.state().chosen_in_tray(), Some(ScreenMode::Second));
            let saved = SettingsFile::load();
            assert!(!saved.tablet_mode);
            assert_eq!(
                saved.capture_display.as_deref(),
                Some(CAPTURE_VIRTUAL_SENTINEL)
            );
            assert!(commands.try_recv().is_err());
            continue;
        }
        browser.tap(SCREEN_MODE, MODE_SECOND_SCREEN);
        app.run_steps(5);
        if control {
            assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
            assert_eq!(
                *shared.capture_target.lock(),
                CaptureTarget::VirtualExtended
            );
            CURRENT_GENERATION.fetch_add(1, Ordering::SeqCst);
            *shared.vdd_status.lock() = VddStatus::Active;
            #[cfg(debug_assertions)]
            eternal_host::capture::second_screen::set_test_second_screen(&shared);
            shared.vdd_live.lock().size = Some((2420, 1668));
            app.run_steps(5);
            assert_eq!(browser.hears().mode, MODE_SECOND_SCREEN);
            browser.tap(SCREEN_TURN, TURN_UPRIGHT);
            app.run_steps(5);
            assert_eq!(*shared.vdd_orientation.lock(), Orientation::Portrait);
            click(&mut app, "Settings", Role::Button);
            click(&mut app, "Deck", Role::CheckBox);
            assert!(!SettingsFile::load().linux_access.unwrap().deck);
        } else {
            assert_eq!(browser.hears().mode, MODE_MIRROR);
            browser.tap(SCREEN_MODE, MODE_TABLET);
            app.run_steps(5);
            assert_eq!(browser.hears().mode, MODE_MIRROR);
            assert!(commands.try_recv().is_err());
        }
        let saved = SettingsFile::load();
        assert_eq!(saved.capture_display, None);
        assert!(!saved.tablet_mode);
        assert_eq!(saved.vdd_orientation, Orientation::Landscape);

        shared.session.lock().link_lost(peer.link);
        app.run_steps(5);
        assert_eq!(*shared.capture_target.lock(), CaptureTarget::PrimaryAuto);
        assert_eq!(*shared.vdd_orientation.lock(), Orientation::Landscape);
        assert_eq!(app.state().chosen_in_tray(), Some(ScreenMode::Mirror));
        if control {
            assert_eq!(commands.try_recv(), Ok(SupervisorCommand::RestartIfOn));
        }
        assert!(commands.try_recv().is_err());
    }
    reset_stats();
}

fn reset_stats() {
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.pipeline_running = true;
    *PIPELINE_STATS.lock() = stats;
}
