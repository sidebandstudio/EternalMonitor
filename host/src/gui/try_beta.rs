//! "Try the Beta" in Settings: both halves of it in one place, this
//! computer's and the iPhone's or iPad's.

use eframe::egui::{self, Ui};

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

    /// Turning it on looks for the newest Beta, which is then offered like
    /// any update. Turning it off, only finished versions are.
    pub(super) fn get_betas(&mut self, on: bool) {
        // Both, so that the choice stays the same when a Beta replaces a
        // finished version, and the other way round.
        self.settings_beta_updates = on;
        self.settings_try_beta = on;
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
                self.beta_note(ui);
            }
        }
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

    /// What looking for one came to.
    fn beta_note(&self, ui: &mut Ui) {
        let found = self.updates.available_version();
        let text = match (self.updates.check_status(), &found) {
            (CheckStatus::Checking, _) => tr("Checking").to_string(),
            (_, Some(version)) => trf("Version {version} is ready.", &[("version", version)]),
            (CheckStatus::UpToDate, None) => tr("You have the latest version.").to_string(),
            (CheckStatus::Failed, None) => {
                tr("Can't check for updates. Is this PC online?").to_string()
            }
            _ => return,
        };
        widgets::row_note(ui, &text, TEXT_MUTED);
    }
}
