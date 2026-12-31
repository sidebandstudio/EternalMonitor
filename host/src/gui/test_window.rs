//! The window with nothing on the screen, for `scripts/e2e_every_role.sh`:
//! debug builds with `test-hooks` only. The window's own code answers the
//! devices and changes the mode, as it does while minimised, and what a person
//! would click comes from a file. A made-up display driver stands in for the
//! real one ([`FakeDisplay`]), unless `ETERNAL_E2E_REAL_DISPLAY=1`.
//!
//! `$ETERNAL_E2E_DIR/click.json` is `{"number": 3, "at": "home", "choose":
//! "second"}`: `at` is `home` (a card of the home page), `tray` (the menu by
//! the clock) or `device` (a switch on the page of the device's settings).
//! `now.json` beside it says how things are.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use eframe::egui;
use eternal_wire::v2::control::{
    DEVICE_DRAWING_MODE, DEVICE_TOUCH, MODE_MIRROR, MODE_SECOND_SCREEN, MODE_TABLET,
};
use serde_json::json;

use super::home::Way;
use super::{AnalyzerApp, Platform, ScreenMode};
use crate::capture::second_screen::fake::FakeDisplay;
use crate::control::{GuiControl, Presence};
use crate::transport::link::LinkId;

impl ScreenMode {
    /// Every mode, one after the other. A new one doesn't compile until it is
    /// here, and then `proto/testdata/every_role.json` needs its rows.
    fn next(before: Option<Self>) -> Option<Self> {
        match before {
            None => Some(Self::Mirror),
            Some(Self::Mirror) => Some(Self::Second),
            Some(Self::Second) => Some(Self::Tablet),
            Some(Self::Tablet) => None,
        }
    }

    /// Its name in that table, and its number on the wire.
    fn known_as(self) -> (&'static str, u8) {
        match self {
            Self::Mirror => ("mirror", MODE_MIRROR),
            Self::Second => ("second", MODE_SECOND_SCREEN),
            Self::Tablet => ("tablet", MODE_TABLET),
        }
    }
}

/// Every mode's name in the table, and its number on the wire.
pub fn modes() -> Vec<(&'static str, u8)> {
    std::iter::successors(ScreenMode::next(None), |mode| ScreenMode::next(Some(*mode)))
        .map(ScreenMode::known_as)
        .collect()
}

enum MonitorSource {
    Fake(FakeDisplay),
    Windows,
    /// The connectors present before the iPad joined this private desktop.
    Linux(Vec<String>),
}

pub struct TestWindow {
    app: AnalyzerApp,
    ctx: egui::Context,
    frame: eframe::Frame,
    dir: PathBuf,
    display: MonitorSource,
    /// Whether the extra monitor is on, and how often that changed.
    monitor: (bool, usize),
    /// The device's last count of the pictures that arrived whole, and all of
    /// them together: it counts anew with every stream.
    pictures: (u64, u64),
    clicked: u64,
}

impl TestWindow {
    /// If the environment asks for one. Before the stream starts, which finds
    /// the display driver there.
    pub fn from_the_environment(control: &GuiControl) -> Option<Self> {
        let dir = std::env::var_os("ETERNAL_E2E_DIR")?;
        let real = std::env::var("ETERNAL_E2E_REAL_DISPLAY").is_ok_and(|v| v == "1");
        Some(Self::new(control.clone(), dir.into(), real))
    }

    pub fn new(control: GuiControl, dir: PathBuf, real_display: bool) -> Self {
        let (platform, display) = if control.shared.linux_desktop() {
            assert!(
                real_display,
                "Use a private Linux desktop and opt into real display changes"
            );
            let outputs = crate::capture::listing::outputs(&control.shared);
            assert!(!outputs.is_empty(), "No initial Linux display");
            let baseline = outputs.into_iter().map(|o| o.device_name).collect();
            (Platform::Linux, MonitorSource::Linux(baseline))
        } else if real_display {
            (Platform::Windows, MonitorSource::Windows)
        } else {
            let (after, limit) = (Duration::from_millis(500), Duration::from_secs(10));
            let display = FakeDisplay::new(Some(after), limit);
            display.install(&control.shared, &dir, SystemTime::now());
            (Platform::Windows, MonitorSource::Fake(display))
        };
        control.shared.screen_controls.expect_window();
        control.shared.pairing.lock().has_window();
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        Self {
            app: AnalyzerApp::for_platform(&cc, control, platform),
            ctx,
            frame: eframe::Frame::_new_kittest(),
            dir,
            display,
            monitor: (false, 0),
            pictures: (0, 0),
            clicked: 0,
        }
    }

    /// What the window does several times a second.
    pub fn pass(&mut self) {
        let Self {
            app, ctx, frame, ..
        } = self;
        let output = ctx.run_ui(egui::RawInput::default(), |ui| {
            eframe::App::logic(app, ui.ctx(), frame);
        });
        output.drop_without_applying_deltas();
        self.click();
        self.look_at_the_monitor();
        self.count_the_pictures();
        self.say();
    }

    fn click(&mut self) {
        let file = std::fs::read(self.dir.join("click.json")).unwrap_or_default();
        let Ok(click) = serde_json::from_slice::<serde_json::Value>(&file) else {
            return;
        };
        let number = click["number"].as_u64().unwrap_or(0);
        if number <= self.clicked {
            return;
        }
        self.clicked = number;
        let (at, choose) = (click["at"].as_str(), click["choose"].as_str());
        let running = crate::stats::PIPELINE_STATS.lock().pipeline_running;
        let mode =
            std::iter::successors(ScreenMode::next(None), |mode| ScreenMode::next(Some(*mode)))
                .find(|mode| Some(mode.known_as().0) == choose);
        match (at, choose, mode) {
            (Some("home"), _, Some(mode)) => self.app.choose_way(Way::Mode(mode), running),
            (Some("home"), Some("deck"), _) => self.app.choose_way(Way::Deck, running),
            (Some("tray"), _, Some(mode)) => self.app.set_screen_mode(mode, running),
            (Some("device"), Some(switch), _) => {
                let (kind, on) = match switch {
                    "touch on" => (DEVICE_TOUCH, 1),
                    "touch off" => (DEVICE_TOUCH, 0),
                    "drawing on" => (DEVICE_DRAWING_MODE, 1),
                    "drawing off" => (DEVICE_DRAWING_MODE, 0),
                    _ => panic!("No such switch: {click}"),
                };
                let settings = &self.app.control.shared.device_settings;
                settings.choose(kind, vec![on]);
            }
            _ => panic!("Nothing to click there: {click}"),
        }
        tracing::info!(%click, "E2E_CLICK");
    }

    /// Check the desktop itself, independent of what mode the app requested.
    fn look_at_the_monitor(&mut self) {
        let on = match &self.display {
            MonitorSource::Fake(display) => {
                let switches = display.toggles();
                self.monitor = (switches.last().is_some_and(|(_, on)| *on), switches.len());
                return;
            }
            MonitorSource::Windows => {
                crate::vdd_device::query() == crate::vdd_device::DeviceState::Ready
            }
            MonitorSource::Linux(baseline) => {
                let outputs = crate::capture::listing::outputs(&self.app.control.shared);
                assert!(
                    baseline
                        .iter()
                        .all(|name| outputs.iter().any(|o| &o.device_name == name)),
                    "A Linux display disappeared during the role test"
                );
                assert!(
                    outputs.len() <= baseline.len() + 1,
                    "Duplicate second screen"
                );
                outputs.len() > baseline.len()
            }
        };
        self.monitor = (on, self.monitor.1 + usize::from(on != self.monitor.0));
    }

    fn count_the_pictures(&mut self) {
        let session = self.app.control.shared.session.lock();
        let count = session
            .last_report()
            .map_or(0, |r| r.frames_complete.into());
        let (last, all) = self.pictures;
        let new = if count < last { count } else { count - last };
        self.pictures = (count, all + new);
    }

    fn say(&self) {
        let shared = &self.app.control.shared;
        let (running, address) = {
            let stats = crate::stats::PIPELINE_STATS.lock();
            (stats.pipeline_running, stats.listen_addr.clone())
        };
        let link = crate::transport::v3::qr_link(shared, &address, None);
        let session = shared.session.lock();
        // The click can be ignored on a device without Pencil support. Only
        // count the setting the device has reported for this session.
        let drawing = session
            .session_id()
            .and_then(|id| shared.device_settings.said(id))
            .and_then(|said| {
                crate::device_settings::value_of(&said.settings, DEVICE_DRAWING_MODE)
                    .map(|value| value.as_slice() == [1])
            });
        let now = json!({
            "drawing": drawing,
            "clicked": self.clicked,
            "mode": self.app.screen_mode().known_as().0,
            "running": running,
            "who": match session.presence() {
                Presence::Nobody => "nobody",
                Presence::Buttons => "buttons",
                Presence::Watching { heard: true } => "watching",
                Presence::Watching { heard: false } => "silent",
            },
            "session": session.session_id(),
            // A paired client can reconnect over Wi-Fi even in a cable test.
            // Report the link that actually owns the session.
            "transport": session.peer().map(|peer| match peer.link {
                LinkId::Udp => "wifi",
                LinkId::Usb { .. } => "cable",
                LinkId::Browser { .. } => "browser",
            }),
            "buttons": session.deck_session().is_some(),
            "pictures": self.pictures.1,
            "extra_monitor": self.monitor.0,
            "monitor_switches": self.monitor.1,
            // It pairs a device, so the script keeps this folder to itself.
            "link": link.as_deref(),
        });
        drop(session);
        // Whoever reads it never finds half of it.
        let half = self.dir.join("now.half");
        let written = std::fs::write(&half, now.to_string())
            .and_then(|()| std::fs::rename(&half, self.dir.join("now.json")));
        if let Err(error) = written {
            tracing::warn!(%error, "The test hears nothing");
        }
    }
}
