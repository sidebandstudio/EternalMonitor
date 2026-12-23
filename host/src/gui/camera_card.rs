//! The camera on the home page: that a program wants it, whose it is while it
//! runs, and Stop. There is nothing here while no program wants it.

use eframe::egui::Ui;

use super::home::{about, problem_card, raised_card, split};
use super::theme::{muted, strong};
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
            about(
                device,
                |device| trf("{device} can't use its camera", device),
                tr("Your iPad can't use its camera"),
            ),
            tr("Allow the camera for EternalMonitor in the iPad's Settings, then ask again."),
            Some(Button::AskAgain),
        ),
        Status::On { device, .. } => (
            about(
                device,
                |device| trf("The camera of {device} is on", device),
                tr("Your iPad's camera is on"),
            ),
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
        if shown.problem.is_some() || matches!(shown.status, Status::NotAllowed { .. }) {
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
