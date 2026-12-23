//! The camera on the home page: that a program wants it, whose it is while it
//! runs, and Stop. There is nothing here while no program wants it.

use eframe::egui::Ui;

use super::home::{problem_card, raised_card, split};
use super::theme::{muted, strong, TEXT_MUTED};
use super::widgets::{self, Tone};
use super::{open_windows_page, AnalyzerApp};
use crate::camera::pc_camera::Problem;
use crate::camera::wishes::Status;
use crate::camera::{Camera, Shown};
use crate::i18n::{tr, trf};

#[derive(Clone, Copy)]
enum Button {
    Stop,
    AskAgain,
    WindowsSettings,
}

/// Title, body and the button, when there is something to say.
fn card(shown: &Shown) -> Option<(String, &'static str, Option<Button>)> {
    if shown.problem == Some(Problem::AccessOff) {
        return Some((
            tr("Programs can't use your iPad's camera").into(),
            tr("Camera access is turned off in Windows."),
            Some(Button::WindowsSettings),
        ));
    }
    let wants = || tr("A program wants the camera").to_string();
    Some(match &shown.status {
        Status::Idle => return None,
        Status::NoDevice => (
            wants(),
            tr("Open EternalMonitor on your iPad and choose a camera there."),
            None,
        ),
        Status::Asking => (
            wants(),
            tr("Choose a camera on your iPad. It stays off until then."),
            None,
        ),
        Status::Off => (
            tr("The camera is off").into(),
            tr("A program would still like to use it."),
            Some(Button::AskAgain),
        ),
        Status::NotAllowed { device } => (
            trf("{device} can't use its camera", &[("device", device)]),
            tr("Allow the camera for EternalMonitor in the iPad's Settings, then ask again."),
            Some(Button::AskAgain),
        ),
        Status::NoPicture { device } => (
            trf("No picture from {device}", &[("device", device)]),
            tr("Its camera was turned off."),
            Some(Button::AskAgain),
        ),
        Status::On { device, .. } => (
            trf("The camera of {device} is on", &[("device", device)]),
            tr("Programs on this PC see it as EternalMonitor. No sound is sent."),
            Some(Button::Stop),
        ),
    })
}

fn press(camera: &Camera, button: Button) {
    match button {
        Button::Stop => camera.stop(),
        Button::AskAgain => camera.ask_again(),
        Button::WindowsSettings => open_windows_page("ms-settings:privacy-webcam"),
    }
}

impl AnalyzerApp {
    pub(super) fn camera_card(&self, ui: &mut Ui) {
        let Some(camera) = self.control.shared.camera.get() else {
            return;
        };
        let shown = camera.shown();
        let Some((title, body, button)) = card(&shown) else {
            return;
        };
        let mut pressed = false;
        let label = button.map(|button| match button {
            Button::Stop => tr("Stop the camera"),
            Button::AskAgain => tr("Ask again"),
            Button::WindowsSettings => tr("Open Windows Settings"),
        });
        let draw_button = |ui: &mut Ui, pressed: &mut bool| {
            if let Some(label) = label {
                *pressed = widgets::button(ui, Tone::Primary, None, label).clicked();
            }
        };
        let failed = matches!(
            shown.status,
            Status::NotAllowed { .. } | Status::NoPicture { .. }
        );
        if shown.problem.is_some() || failed {
            problem_card(ui, &title, body, |ui| draw_button(ui, &mut pressed));
        } else {
            let width = label.map_or(0.0, |label| widgets::button_width(ui, None, label));
            raised_card(ui, "camera", |ui| {
                split(
                    ui,
                    width,
                    |ui| {
                        widgets::wrapped(ui, &title, strong);
                        widgets::wrapped(ui, body, muted);
                    },
                    |ui| draw_button(ui, &mut pressed),
                );
            });
        }
        ui.add_space(12.0);
        if let Some(button) = button.filter(|_| pressed) {
            press(camera, button);
        }
    }

    /// Says that programs on this PC can never have a device's camera.
    pub(super) fn no_camera_note(&self, ui: &mut Ui) {
        let camera = self.control.shared.camera.get();
        if camera.is_some_and(|camera| camera.shown().problem == Some(Problem::Arm)) {
            let note = tr("Programs on this PC can't use your iPad's camera. That needs a PC with an Intel or AMD processor.");
            widgets::rule(ui);
            ui.add_space(11.0);
            widgets::row_note(ui, note, TEXT_MUTED);
        }
    }

    /// The device whose camera is on.
    #[cfg(windows)]
    pub(super) fn camera_on(&self) -> Option<String> {
        match self.control.shared.camera.get()?.shown().status {
            Status::On { device, .. } => Some(device),
            _ => None,
        }
    }

    /// Says next to the clock that a program wants the camera, once for each
    /// time: the window may be hidden, and the question is on the iPad.
    #[cfg(windows)]
    pub(super) fn camera_note(&mut self) {
        let camera = self.control.shared.camera.get();
        let asks = camera.is_some_and(|camera| camera.shown().status == Status::Asking);
        if asks && !self.camera_noted {
            self.tray.note(
                tr("A program wants the camera"),
                tr("Choose a camera on your iPad. It stays off until then."),
            );
        }
        self.camera_noted = asks;
    }
}
