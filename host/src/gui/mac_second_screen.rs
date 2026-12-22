//! The Mac host's Second screen switch and its status line, at the top of
//! Stream, and the permission macOS still wants, if any.

use eframe::egui::{RichText, Ui};
use tracing::{info, warn};

use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, ClientSnapshot, StatsSnapshot};
use crate::capture::recovery::CaptureBlock;
use crate::i18n::{tr, trf};
use crate::input::InputBlocked;
use crate::virtual_display::SecondScreenStatus;

/// A permission only the user can give, in System Settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Permission {
    ScreenRecording,
    Accessibility,
}

impl Permission {
    /// The one to ask for now. One at a time, and the picture first:
    /// without it there is nothing to control.
    pub fn missing(block: Option<CaptureBlock>, input: Option<InputBlocked>) -> Option<Self> {
        if block == Some(CaptureBlock::ScreenRecordingDenied) {
            Some(Self::ScreenRecording)
        } else if input == Some(InputBlocked::NoPermission) {
            Some(Self::Accessibility)
        } else {
            None
        }
    }

    pub fn sentence(self) -> &'static str {
        match self {
            Self::ScreenRecording => {
                "Turn on Screen Recording for EternalMonitor so your device can show this Mac's screen."
            }
            Self::Accessibility => {
                "Turn on Accessibility for EternalMonitor so your device can control this Mac."
            }
        }
    }

    /// Its page under Privacy & Security.
    fn pane(self) -> &'static str {
        match self {
            Self::ScreenRecording => "Privacy_ScreenCapture",
            Self::Accessibility => "Privacy_Accessibility",
        }
    }

    /// Opens its page in System Settings. Asking first puts EternalMonitor
    /// in the list there, so the user only switches it on; macOS shows its
    /// own prompt the first time.
    fn open_settings(self) {
        match self {
            Self::ScreenRecording => {
                objc2_core_graphics::CGRequestScreenCaptureAccess();
            }
            Self::Accessibility => crate::input::mac::cg::ask_for_accessibility(),
        }
        info!(permission = ?self, "Opening System Settings");
        let pane = self.pane();
        if let Err(error) = std::process::Command::new("/usr/bin/open")
            .arg(format!(
                "x-apple.systempreferences:com.apple.preference.security?{pane}"
            ))
            .spawn()
        {
            warn!(%error, "Could not open System Settings");
        }
    }
}

impl AnalyzerApp {
    pub(super) fn mac_second_screen_row(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let was_on = self.settings_mac_second_screen;
        let mut on = was_on;
        let status = self.control.shared.mac_second_screen.lock().clone();
        let line = status_line(
            on,
            &status,
            client.info.as_ref().map(|info| info.device_name.as_str()),
            snap.capture_resolution,
            snap.pipeline_running,
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            let label = tr(super::CAPTURE_VIRTUAL_LABEL);
            let response = ui.label(RichText::new(label).family(medium()).color(TEXT));
            widgets::automation_id(&response, label);
            widgets::toggle(ui, &mut on, "Second screen");
        });
        let blocked = *self.control.shared.input_blocked.lock();
        let missing = Permission::missing(client.capture_block, blocked);
        // Without Screen Recording no display is shown, so there is nothing
        // to say about which.
        if missing != Some(Permission::ScreenRecording) {
            ui.add_space(2.0);
            widgets::wrapped(ui, &line, |text| RichText::new(text).color(TEXT_MUTED));
        }
        if let Some(permission) = missing {
            ui.add_space(8.0);
            widgets::wrapped(ui, tr(permission.sentence()), |text| {
                RichText::new(text).color(WARNING)
            });
            ui.add_space(6.0);
            if widgets::button(ui, Tone::Secondary, None, tr("Open System Settings")).clicked() {
                permission.open_settings();
            }
        }
        if on != was_on {
            self.set_mac_second_screen(on, snap.pipeline_running);
        }
    }
}

/// The header's word for what the device shows.
pub(super) fn mode_label(on: bool, status: &SecondScreenStatus) -> &'static str {
    match status {
        _ if !on => tr("Mirroring"),
        SecondScreenStatus::Active(_) => tr(super::CAPTURE_VIRTUAL_LABEL),
        SecondScreenStatus::Off => tr("Starting"),
        _ => tr("Mirroring"),
    }
}

/// The line under the switch.
pub(super) fn status_line(
    on: bool,
    status: &SecondScreenStatus,
    device: Option<&str>,
    (width, height): (u32, u32),
    running: bool,
) -> String {
    if !on {
        return tr("Off. Your device shows this Mac's main display.").into();
    }
    if !running {
        return tr("On. It starts when you start streaming.").into();
    }
    match (status, device) {
        (SecondScreenStatus::Active(_), Some(device)) if width > 0 && height > 0 => {
            let size = format!("{width}×{height}");
            trf(
                "Second screen: on the {device} ({size})",
                &[("device", device), ("size", &size)],
            )
        }
        (SecondScreenStatus::Active(_), Some(device)) => {
            trf("Second screen: on the {device}", &[("device", device)])
        }
        (SecondScreenStatus::Active(_), None) => {
            tr("Second screen: kept for your device until it reconnects").into()
        }
        (SecondScreenStatus::Mirroring, _) => {
            tr("Mirroring your main display (no device connected)").into()
        }
        (SecondScreenStatus::NotCapturable(_), _) => {
            tr("Mirroring: macOS didn't list the new display yet").into()
        }
        (SecondScreenStatus::Unavailable(_), _) => {
            tr("Mirroring: macOS couldn't add the second screen").into()
        }
        (SecondScreenStatus::Off, _) => tr("Starting the second screen").into(),
    }
}
