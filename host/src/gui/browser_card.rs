//! The browser setting and its short-lived invitation. The code belongs to
//! the invitation service. Closing the card withdraws it.

use eframe::egui::{vec2, Color32, RichText, Sense, Ui};
use qrcode::QrCode;

use super::theme::{mono_medium, muted, strong, TEXT, TEXT_MUTED, WARNING};
use super::widgets::{self, Tone};
use super::{desk, AnalyzerApp};
use crate::i18n::{tr, trf};
use crate::transport::browser::{BrowserAction as Action, BrowserState as State};

#[derive(Default)]
pub(super) struct Card {
    open: bool,
    qr: Option<(String, QrCode)>,
}

impl AnalyzerApp {
    pub(super) fn close_browser_invitation(&mut self) {
        if self.browser_card.open {
            if let Some(control) = self.control.shared.browsers.controls.get() {
                control(Action::Close);
            }
            self.browser_card = Card::default();
        }
    }

    pub(super) fn browser_row(&mut self, ui: &mut Ui) {
        let browsers = self.control.shared.browsers.clone();
        let control = browsers.controls.get();
        let enabled = self.settings_browser_viewer;
        let state = control
            .filter(|_| enabled)
            .map_or(State::Unavailable, |read| read(Action::Read));
        let occupied = self.control.shared.session.lock().is_active();
        if let Some(action) = self
            .browser_card
            .draw(ui, self.platform, enabled, occupied, state)
        {
            if let Some(control) = control {
                control(action);
            }
            if let Action::Enable(on) = action {
                self.settings_browser_viewer = on;
                self.persist_settings();
            }
        }
    }
}

impl Card {
    fn draw(
        &mut self,
        ui: &mut Ui,
        platform: super::Platform,
        enabled: bool,
        occupied: bool,
        state: State,
    ) -> Option<Action> {
        let mut on = enabled;
        let title = tr("Use a browser as a screen");
        widgets::setting_row(ui, title, tr("Connect one device at a time."), 64.0, |ui| {
            widgets::toggle(ui, &mut on, title);
        });
        if on != enabled {
            *self = Self::default();
            return Some(Action::Enable(on));
        }
        if !on {
            return None;
        }
        if !matches!(state, State::Invite { .. }) {
            self.qr = None;
        }
        if occupied && !matches!(state, State::Connected(_)) {
            widgets::row_note(ui, tr("Disconnect the other device first."), TEXT_MUTED);
            return None;
        }
        let mut action = None;
        match state {
            State::Unavailable => widgets::row_note(
                ui,
                tr("This version has no address for the browser page."),
                WARNING,
            ),
            State::PairingOff => widgets::row_note(
                ui,
                &trf(
                    "{setting} is off. Turn it on to add a browser.",
                    &[("setting", tr("Ask new iPads for a code"))],
                ),
                WARNING,
            ),
            State::Connected(name) => {
                let end = tr("Disconnect");
                widgets::setting_row(
                    ui,
                    &name,
                    tr("Connected"),
                    widgets::button_width(ui, None, end),
                    |ui| {
                        if widgets::button(ui, Tone::Secondary, None, end).clicked() {
                            action = Some(Action::Disconnect);
                        }
                    },
                );
            }
            State::Ready if !self.open => {
                if widgets::button(ui, Tone::Primary, None, tr("Add a browser")).clicked() {
                    action = Some(Action::Begin);
                }
                ui.add_space(12.0);
            }
            invitation => {
                if let State::Invite {
                    address,
                    code,
                    qr,
                    remaining,
                    control,
                } = invitation
                {
                    widgets::row_note(
                        ui,
                        tr("Keep this card open and use the same network as your PC. Scan the QR code or enter the full address and the six digits."),
                        TEXT_MUTED,
                    );
                    if self.qr.as_ref().is_none_or(|(url, _)| *url != qr) {
                        self.qr = QrCode::new(qr.as_bytes()).ok().map(|image| (qr, image));
                    }
                    let seconds = remaining.as_secs_f32().ceil() as u64;
                    let time = format!("{}:{:02}", seconds / 60, seconds % 60);
                    let expires = trf("Expires in {time}", &[("time", &time)]);
                    let details = |ui: &mut Ui| {
                        ui.label(strong(address));
                        ui.add_space(6.0);
                        let digits = match code.split_at_checked(3) {
                            Some((first, last)) => format!("{first} {last}"),
                            None => code,
                        };
                        ui.label(
                            RichText::new(digits)
                                .family(mono_medium())
                                .size(27.0)
                                .color(TEXT),
                        );
                        ui.label(muted(expires));
                    };
                    let qr = |ui: &mut Ui| {
                        if let Some((_, image)) = self.qr.as_ref() {
                            let (tile, response) =
                                ui.allocate_exact_size(vec2(144.0, 144.0), Sense::hover());
                            ui.painter().rect_filled(tile, 8.0, Color32::WHITE);
                            desk::paint_code(ui, ui.painter(), tile, image, 1.0);
                            widgets::automation_id(&response, tr("QR code"));
                        }
                    };
                    if ui.available_width() >= 440.0 {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width() - 160.0);
                                details(ui);
                            });
                            qr(ui);
                        });
                    } else {
                        details(ui);
                        ui.add_space(8.0);
                        qr(ui);
                    }
                    ui.add_space(12.0);
                    let mut on = control;
                    let title = platform.says(
                        tr("Let this browser control this PC"),
                        tr("Let this browser control this Mac"),
                    );
                    widgets::setting_row(ui, title, "", 64.0, |ui| {
                        widgets::toggle(ui, &mut on, title);
                    });
                    if on != control {
                        action = Some(Action::Control(on));
                    }
                } else {
                    widgets::row_note(ui, tr("This code has expired."), TEXT_MUTED);
                }
                ui.horizontal_wrapped(|ui| {
                    if widgets::button(ui, Tone::Secondary, None, tr("Get a new code")).clicked() {
                        action = Some(Action::Begin);
                    }
                    if widgets::button(ui, Tone::Ghost, None, tr("Cancel")).clicked() {
                        action = Some(Action::Cancel);
                    }
                });
                ui.add_space(12.0);
            }
        }
        match action {
            Some(Action::Begin) => self.open = true,
            Some(Action::Cancel) => *self = Self::default(),
            _ => {}
        }
        action
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use crate::i18n::{activate, Lang};
    use egui_kittest::{kittest::Queryable, Harness};

    #[test]
    fn only_an_available_pc_can_offer_a_code_and_cancel_withdraws_it() {
        activate(Lang::En);
        let mut window = Harness::builder()
            .with_size(vec2(540.0, 500.0))
            .build_ui_state(
                |ui, (card, occupied, actions): &mut (Card, bool, Vec<Action>)| {
                    if ui.ctx().cumulative_frame_nr() == 0 {
                        super::super::theme::install(ui.ctx(), Lang::En);
                        return;
                    }
                    let state = if card.open {
                        State::Invite {
                            address: "https://example.invalid/#12345678".to_owned(),
                            code: "001234".to_owned(),
                            qr: "https://example.invalid/#12345678.001234".to_owned(),
                            remaining: std::time::Duration::from_secs(90),
                            control: matches!(actions.last(), Some(Action::Control(true))),
                        }
                    } else {
                        State::Ready
                    };
                    if let Some(action) = card.draw(
                        ui,
                        super::super::Platform::current(),
                        true,
                        *occupied,
                        state,
                    ) {
                        actions.push(action);
                    }
                },
                (Card::default(), true, Vec::new()),
            );
        window.run_steps(3);
        assert!(window.query_by_label("Add a browser").is_none());
        window.state_mut().1 = false;
        window.run_steps(3);
        window.get_by_label("Add a browser").click();
        window.run_steps(3);
        window.get_by_label("001 234");
        let permission = super::super::Platform::current().says(
            "Let this browser control this PC",
            "Let this browser control this Mac",
        );
        for grant in [true, false] {
            window
                .get_by_role_and_label(eframe::egui::accesskit::Role::CheckBox, permission)
                .click();
            window.run_steps(3);
            assert!(window.state().2.last() == Some(&Action::Control(grant)));
        }
        window.get_by_label("Cancel").click();
        window.run_steps(3);
        assert!(window.query_by_label("001 234").is_none());
        assert!(window.state().0.qr.is_none());
        assert!(
            window.state().2
                == [
                    Action::Begin,
                    Action::Control(true),
                    Action::Control(false),
                    Action::Cancel
                ]
        );
    }
}
