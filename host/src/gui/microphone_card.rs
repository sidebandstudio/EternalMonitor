//! The Windows host can stop receiving, but only the device can start sharing.
use eframe::egui::Ui;

use super::home::{raised_card, split};
use super::theme::{muted, strong};
use super::widgets::{self, Tone};
use super::AnalyzerApp;
use crate::i18n::tr;
use crate::mic_output::Problem;
use crate::microphone::Status;

impl AnalyzerApp {
    pub(super) fn microphone_card(&self, ui: &mut Ui) {
        let mic = &self.control.shared.microphone;
        let Some(status) = mic.status() else { return };
        let (state, button, pause) = match status {
            Status::Ready => (tr("Ready"), tr("Pause"), true),
            Status::Live => (tr("On"), tr("Stop"), true),
            Status::Paused => (tr("Paused"), tr("Continue"), false),
            Status::Failed(_) => (tr("Unavailable"), tr("Try again"), false),
        };
        let detail = match status {
            Status::Failed(Problem::Recording) => {
                tr("Enable Steam Streaming Microphone under Recording in Windows Sound settings.")
            }
            Status::Failed(Problem::Playback) => {
                tr("Enable Steam Streaming Microphone under Playback in Windows Sound settings.")
            }
            Status::Failed(Problem::Driver) => {
                tr("Check PortAudio and enable both Steam Streaming Microphone devices.")
            }
            _ => "Steam Streaming Microphone",
        };
        let title = format!("{} · {state}", tr("Microphone"));
        let mut pressed = false;
        raised_card(ui, "microphone", |ui| {
            split(
                ui,
                widgets::button_width(ui, None, button),
                |ui| {
                    widgets::wrapped(ui, &title, strong);
                    widgets::wrapped(ui, detail, muted);
                },
                |ui| {
                    pressed = widgets::button(ui, Tone::Secondary, None, button).clicked();
                },
            );
        });
        ui.add_space(12.0);
        if pressed {
            mic.set_paused(pause);
        }
    }
}
