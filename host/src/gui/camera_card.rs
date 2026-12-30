//! The camera on the home page: that a program wants it, whose it is while it
//! runs, and Stop. There is nothing here while no program wants it.

use eframe::egui::Ui;

use super::home::{about, about_this, problem_card, raised_card, split};
use super::theme::{muted, strong, TEXT_MUTED};
#[cfg(windows)]
use super::tray::menu::{label, label_with};
use super::widgets::{self, Tone};
use super::{open_windows_page, AnalyzerApp};
use crate::camera::pc_camera::Problem;
use crate::camera::wishes::Status;
use crate::camera::{Camera, Program, Shown};
use crate::i18n::{self, tr, trf};

#[derive(Clone, Copy)]
enum Button {
    Stop,
    AskAgain,
    WindowsSettings,
}

/// The program the card asks about: the one that wants the camera, or while it
/// runs another one that takes its pictures too.
fn asks(shown: &Shown) -> Option<&Program> {
    match &shown.other {
        Some(other) => Some(&other.program),
        None => shown.program.as_ref(),
    }
}

/// Which program, when the camera backend can identify it.
fn wants(shown: &Shown) -> String {
    match asks(shown).and_then(|program| program.name.as_deref()) {
        Some(program) => {
            let program = i18n::name_in_text(program);
            trf("“{program}” wants the camera", &[("program", &program)])
        }
        None => tr("A program wants the camera").to_string(),
    }
}

/// What helps when no program sees a camera that is on: another one got a no.
fn hidden_by(program: &Program) -> String {
    match &program.name {
        Some(program) => {
            let program = i18n::name_in_text(program);
            trf(
                "No program sees it until you close “{program}”.",
                &[("program", &program)],
            )
        }
        None => tr("No program sees it until you close the other one.").into(),
    }
}

/// Title, body and the button, when there is something to say.
fn card(shown: &Shown) -> Option<(String, String, Option<Button>)> {
    if shown.problem == Some(Problem::AccessOff) {
        return Some((
            tr("Programs can't use your iPad's camera").into(),
            tr("Camera access is turned off in Windows.").into(),
            Some(Button::WindowsSettings),
        ));
    }
    let wants = || wants(shown);
    let (title, body, button) = match &shown.status {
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
                || tr("Your iPad can't use its camera"),
            ),
            about_this(device, || {
                tr("Allow the camera for EternalMonitor in the iPad's Settings, then ask again.")
            }),
            Some(Button::AskAgain),
        ),
        Status::SwitchedOff { device } => (
            about(
                device,
                |device| trf("The camera of {device} is switched off", device),
                || tr("Your iPad's camera is switched off"),
            ),
            tr("Switch on Camera for video calls in the app's settings there."),
            None,
        ),
        Status::NoPicture { device } => (
            about(
                device,
                |device| trf("No picture from {device}", device),
                || tr("No picture from your iPad"),
            ),
            tr("Its camera was turned off."),
            Some(Button::AskAgain),
        ),
        Status::On { device, .. }
            if shown.other.as_ref().is_some_and(|other| !other.is_refused) =>
        {
            (
                wants(),
                about_this(device, || {
                    tr("Answer on your iPad. No program sees the camera until then.")
                }),
                Some(Button::Stop),
            )
        }
        Status::On { device, .. } => {
            let title = about(
                device,
                |device| trf("The camera of {device} is on", device),
                || tr("Your iPad's camera is on"),
            );
            if let Some(other) = &shown.other {
                return Some((title, hidden_by(&other.program), Some(Button::Stop)));
            }
            (
                title,
                tr("Programs on this PC see it as EternalMonitor."),
                Some(Button::Stop),
            )
        }
    };
    Some((title, body.into(), button))
}

/// Whether the person is asked something now, or could be if a device were
/// there.
fn is_question(shown: &Shown) -> bool {
    match shown.status {
        Status::NoDevice | Status::Asking => true,
        _ => shown.other.as_ref().is_some_and(|other| !other.is_refused),
    }
}

/// A generic reminder on the desktop. The reader ID only distinguishes
/// changes of question in memory. No reader name goes to the notification bus.
#[cfg(target_os = "linux")]
pub(super) fn camera_request(shown: &Shown) -> Option<(&str, &'static str)> {
    if shown.problem.is_some() || !is_question(shown) {
        return None;
    }
    let body = match &shown.status {
        Status::NoDevice => tr("Open EternalMonitor on your iPad and choose a camera there."),
        Status::Asking => tr("Choose a camera on your iPad. It stays off until then."),
        Status::On { device, .. } => about_this(device, || {
            tr("Answer on your iPad. No program sees the camera until then.")
        }),
        _ => return None,
    };
    Some((asks(shown)?.id.as_str(), body))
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
            problem_card(ui, &title, &body, |ui| draw_button(ui, &mut pressed));
        } else {
            let width = label.map_or(0.0, |label| widgets::button_width(ui, None, label));
            raised_card(ui, "camera", |ui| {
                split(
                    ui,
                    width,
                    |ui| {
                        widgets::wrapped(ui, &title, strong);
                        // A program can make up its name, but not so easily
                        // that of its file.
                        let program = asks(&shown).filter(|program| program.name.is_some());
                        let file = program.and_then(|program| program.file.as_deref());
                        if let Some(file) = file.filter(|_| is_question(&shown)) {
                            widgets::wrapped(ui, &i18n::name_in_text(file), muted);
                        }
                        widgets::wrapped(ui, &body, muted);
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

    /// The switch in Settings, or that programs on this PC can never have a
    /// device's camera.
    pub(super) fn camera_row(&mut self, ui: &mut Ui) {
        let Some(camera) = self.control.shared.camera.get().cloned() else {
            return;
        };
        match camera.shown().problem {
            Some(Problem::NotHere) => {}
            Some(Problem::Arm) => {
                let note = tr("Programs on this PC can't use your iPad's camera. That needs a PC with an Intel or AMD processor.");
                widgets::rule(ui);
                ui.add_space(11.0);
                widgets::row_note(ui, note, TEXT_MUTED);
            }
            _ => {
                let mut on = self.settings_camera;
                widgets::rule(ui);
                widgets::setting_row(
                    ui,
                    tr("Camera for video calls"),
                    tr("Programs on this PC can use your iPad's camera. It asks you there first."),
                    64.0,
                    |ui| {
                        widgets::toggle(ui, &mut on, "Camera for video calls");
                    },
                );
                #[cfg(target_os = "linux")]
                if camera.shown().problem == Some(Problem::PipeWire) {
                    widgets::row_note(ui, tr("PipeWire could not start the camera. Check that PipeWire is running. EternalMonitor will retry."), TEXT_MUTED);
                }
                if on != self.settings_camera {
                    self.settings_camera = on;
                    self.persist_settings();
                    camera.switch(on);
                }
            }
        }
    }

    /// The device whose camera is on.
    #[cfg(any(windows, target_os = "linux"))]
    pub(super) fn camera_on(&self) -> Option<String> {
        match self.control.shared.camera.get()?.shown().status {
            Status::On { device, .. } => Some(device),
            _ => None,
        }
    }

    /// Says next to the clock that a program wants the camera, once for each
    /// time: the window may be hidden, and what to do is on the iPad.
    #[cfg(windows)]
    pub(super) fn camera_note(&mut self) {
        let shown = self.control.shared.camera.get().map(Camera::shown);
        let shown = shown.filter(is_question);
        let noted = std::mem::replace(&mut self.camera_noted, shown.is_some());
        let Some(shown) = shown.filter(|_| !noted) else {
            return;
        };
        let name = asks(&shown).and_then(|program| program.name.as_deref());
        let title = match name {
            Some(program) => label_with("“{program}” wants the camera", ("program", program)),
            None => label(tr("A program wants the camera")).into(),
        };
        if let Some((_, body, _)) = card(&shown) {
            self.tray
                .note(&title, i18n::logical(&body).unwrap_or(&body));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eternal_wire::camera::wire::Side;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_desktop_reminder_never_names_a_reader_or_an_active_camera() {
        let mut shown = Shown {
            status: Status::Asking,
            program: Some(Program {
                id: "pw-3-8".into(),
                name: Some("<b>My meeting title</b>".into()),
                file: None,
            }),
            ..Shown::default()
        };
        assert_eq!(
            camera_request(&shown),
            Some((
                "pw-3-8",
                "Choose a camera on your iPad. It stays off until then."
            ))
        );
        shown.status = Status::NoDevice;
        assert_eq!(
            camera_request(&shown).unwrap().1,
            "Open EternalMonitor on your iPad and choose a camera there."
        );
        shown.problem = Some(Problem::PipeWire);
        assert_eq!(camera_request(&shown), None);
        shown.problem = None;
        for status in [
            Status::Idle,
            Status::Off,
            Status::On {
                device: "Sam's iPhone".into(),
                side: Side::Front,
            },
        ] {
            shown.status = status;
            assert_eq!(camera_request(&shown), None);
        }
    }

    #[test]
    fn a_device_without_a_name_of_its_own_is_yours() {
        let says = |status: Status| {
            let shown = Shown {
                status,
                ..Shown::default()
            };
            card(&shown).unwrap().0
        };
        let device = || "iPad".to_string();
        for (status, title) in [
            (
                Status::NotAllowed { device: device() },
                "Your iPad can't use its camera",
            ),
            (
                Status::SwitchedOff { device: device() },
                "Your iPad's camera is switched off",
            ),
            (
                Status::NoPicture { device: device() },
                "No picture from your iPad",
            ),
            (
                Status::On {
                    device: device(),
                    side: Side::Front,
                },
                "Your iPad's camera is on",
            ),
        ] {
            assert_eq!(says(status), title);
        }
        for (status, title) in [
            (
                Status::NotAllowed {
                    device: "iPhone".into(),
                },
                "Your iPhone can't use its camera",
            ),
            (
                Status::NoPicture {
                    device: "iPhone".into(),
                },
                "No picture from your iPhone",
            ),
            (
                Status::On {
                    device: "iPhone".into(),
                    side: Side::Front,
                },
                "Your iPhone's camera is on",
            ),
        ] {
            assert_eq!(says(status), title);
        }
        let device = "Sam's iPad".into();
        assert_eq!(
            says(Status::NoPicture { device }),
            "No picture from Sam's iPad"
        );
    }
}
