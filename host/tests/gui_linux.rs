#![cfg(target_os = "linux")]
//! Drive the real Linux window through its accessibility tree. No screenshot
//! references, display server, live settings or paired tablet are needed.

use eframe::egui::{self, accesskit::Role};
use egui_kittest::{
    kittest::{By, NodeT, Queryable},
    Harness,
};
use eternal_host::{
    capture::linux::{self, Access},
    control::{GuiControl, SharedControl},
    gui::{AnalyzerApp, Platform, ScreenMode},
    i18n::Lang,
    settings::SettingsFile,
    stats::{PipelineStats, PIPELINE_STATS},
};

#[path = "support/gui_stream.rs"]
mod gui_stream;
#[path = "support/window.rs"]
mod window;
use window::{name_of, nothing_is_covered};

const WIDTH: f32 = 760.;
type Window = Harness<'static, AnalyzerApp>;

fn show(settings: SettingsFile, height: f32) -> Window {
    let connected = settings.capture_display.is_some();
    settings.save().unwrap();
    let mut shared = SharedControl::new(9876, 15_000_000);
    linux::install(&mut shared, None, &settings).unwrap();
    if connected {
        shared.pairing.lock().configure(true, gui_stream::TOKEN);
        *shared.capture_target.lock() = eternal_host::control::CaptureTarget::VirtualExtended;
        gui_stream::stream_to_an_ipad(&shared);
        *shared.vdd_status.lock() = eternal_host::control::VddStatus::Active;
    } else {
        let credentials = std::path::PathBuf::from(std::env::var_os("HOME").unwrap())
            .join(format!("keys-{:x}", getrandom::u64().unwrap()));
        eternal_host::transport::v3::enable_in(
            &shared,
            &credentials,
            eternal_credstore::keyring::MemKeyring::flushing(),
        );
    }
    let (supervisor_tx, _) = std::sync::mpsc::channel();
    let control = GuiControl {
        shared,
        supervisor_tx,
    };
    let mut window = Harness::builder()
        .with_size(egui::vec2(WIDTH, height))
        .with_pixels_per_point(1.)
        .with_theme(egui::Theme::Dark)
        .build_eframe(|cc| AnalyzerApp::for_platform(cc, control, Platform::Linux));
    window.run_steps(6);
    window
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
    std::fs::remove_dir_all(work).unwrap();
}

fn reset_stats() {
    let mut stats = PipelineStats::new();
    stats.listen_addr = "192.0.2.10:9876".into();
    stats.pipeline_running = true;
    *PIPELINE_STATS.lock() = stats;
}
