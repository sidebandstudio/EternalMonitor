//! "Try the Beta" in Settings: both halves of it in one place, this
//! computer's and the iPhone's or iPad's.

use eframe::egui::{self, vec2, Align2, Sense, Ui};

use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, Platform};
use crate::i18n::{tr, trf};
use crate::updates::{CheckStatus, WEBSITE_BETA};

const VERSION: &str = env!("CARGO_PKG_VERSION");

impl AnalyzerApp {
    /// Whether this copy is offered Betas.
    pub(super) fn gets_betas(&self) -> bool {
        if crate::updates::is_beta(VERSION) {
            self.settings_beta_updates
        } else {
            self.settings_try_beta
        }
    }

    /// Whether this copy isn't a Beta and can become one by itself. The Mac app
    /// doesn't update itself yet.
    pub(super) fn can_get_the_beta(&self) -> bool {
        self.platform == Platform::Windows && !crate::updates::is_beta(VERSION)
    }

    /// Turning it on looks for the newest Beta, which is then offered like
    /// any update. Turning it off, only finished versions are.
    pub(super) fn get_betas(&mut self, on: bool) {
        // Both, so that the choice stays the same when a Beta replaces a
        // finished version, and the other way round.
        self.settings_beta_updates = on;
        self.settings_try_beta = on;
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            self.linux_releases.change_channel(on);
        }
        self.updates.set_beta(on);
        self.persist_settings();
    }

    pub(super) fn beta_rows(&mut self, ui: &mut Ui) {
        let what = tr("New things first. It can still have bugs.");
        if self.platform == Platform::Mac {
            // The Mac app doesn't update itself yet.
            let open = tr("Download");
            let mut clicked = false;
            widgets::setting_row(
                ui,
                tr("On this Mac"),
                what,
                widgets::button_width(ui, None, open),
                |ui| clicked = widgets::button(ui, Tone::Secondary, None, open).clicked(),
            );
            if clicked {
                ui.ctx().open_url(egui::OpenUrl::new_tab(WEBSITE_BETA));
            }
        } else {
            let on = self.gets_betas();
            let mut wanted = on;
            widgets::setting_row(ui, tr("Get Beta updates"), what, 64.0, |ui| {
                widgets::toggle(ui, &mut wanted, "Get Beta updates");
            });
            if wanted != on {
                self.get_betas(wanted);
            }
            if wanted {
                if let Some(says) = self.beta_says() {
                    widgets::row_note(ui, &says, TEXT_MUTED);
                }
            }
        }
        widgets::rule(ui);
        let (title, opens) = (
            tr("On your iPhone or iPad"),
            tr("Opens TestFlight, Apple's free app for trying Betas."),
        );
        if widgets::fold_row(ui, title, opens, self.beta_code.0).clicked() {
            self.beta_code.0 ^= true;
        }
        self.load_logo(ui.ctx());
        widgets::fold(ui, "beta-code", self.beta_code.0, |ui| self.app_code(ui));
        widgets::rule(ui);
        let write = tr("Write to us");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr("Tell us what you find"),
            tr("A real person reads it."),
            widgets::button_width(ui, None, write),
            |ui| clicked = widgets::button(ui, Tone::Secondary, None, write).clicked(),
        );
        if clicked {
            self.open_feedback();
        }
    }

    /// The code on an iPad, and what to do with it beside it.
    fn app_code(&self, ui: &mut Ui) {
        const IPAD: egui::Vec2 = vec2(214.0, 246.0);
        ui.horizontal(|ui| {
            let (ipad, _) = ui.allocate_exact_size(IPAD, Sense::hover());
            let logo = |painter: &egui::Painter, at| self.paint_logo(painter, at);
            self.beta_code.1.paint(ui, ipad, 1.0, logo);
            ui.add_space(24.0);
            let room = ui.available_rect_before_wrap();
            let says = tr("Point its camera at the code.");
            let text = widgets::wrapped_galley(ui, says, room.width(), strong);
            let at = Align2::LEFT_CENTER
                .align_size_within_rect(text.size(), room)
                .min;
            let place = egui::Rect::from_min_size(at, text.size());
            ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| {
                widgets::wrapped(ui, says, strong);
            });
        });
        ui.add_space(14.0);
    }

    /// What looking for one came to.
    pub(super) fn beta_says(&self) -> Option<String> {
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            return self.linux_release_note();
        }
        let found = self.updates.available_version();
        Some(match (self.updates.check_status(), &found) {
            (CheckStatus::Checking, _) => tr("Checking").to_string(),
            (_, Some(version)) => trf("Version {version} is ready.", &[("version", version)]),
            (CheckStatus::UpToDate, None) => tr("You have the latest version.").to_string(),
            (CheckStatus::Failed, None) => {
                tr("Can't check for updates. Is this PC online?").to_string()
            }
            _ => return None,
        })
    }
}
