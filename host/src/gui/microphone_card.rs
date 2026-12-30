//! The Windows host can stop receiving, but only the device can start sharing.
use eframe::egui::{Event, Key, Ui};

use super::home::{raised_card, split};
use super::theme::{muted, strong};
use super::widgets::{self, Tone};
use super::AnalyzerApp;
use crate::i18n::tr;
use crate::microphone::Status;

pub(super) fn mute_requested(ui: &Ui) -> bool {
    fn shortcut(event: &Event) -> bool {
        matches!(
            event,
            Event::Key { key: Key::M, pressed: true, repeat: false, modifiers, .. }
                if modifiers.ctrl && modifiers.shift && !modifiers.alt && !modifiers.mac_cmd
        )
    }

    ui.ctx().current_pass_index() == 0
        && ui.input(|input| input.focused && input.events.iter().any(shortcut))
}

impl AnalyzerApp {
    pub(super) fn microphone_card(&self, ui: &mut Ui) {
        let mic = &self.control.shared.microphone;
        let Some(status) = mic.status() else { return };
        let (state, button, pause) = match status {
            Status::Ready => (tr("Ready"), tr("Pause"), true),
            Status::Muted => (tr("Muted"), tr("Stop"), true),
            Status::Live => (tr("On"), tr("Stop"), true),
            Status::Paused => (tr("Paused"), tr("Continue"), false),
            Status::Failed => (tr("Unavailable"), tr("Try again"), false),
        };
        let title = format!("{} · {state}", tr("Microphone"));
        let mute = match status {
            Status::Live => Some(tr("Mute on PC")),
            Status::Muted => Some(tr("Unmute on PC")),
            _ => None,
        };
        let mut pressed = false;
        raised_card(ui, "microphone", |ui| {
            split(
                ui,
                widgets::button_width(ui, None, button)
                    + mute.map_or(0.0, |label| widgets::button_width(ui, None, label) + 7.0),
                |ui| {
                    widgets::wrapped(ui, &title, strong);
                    widgets::wrapped(ui, "Steam Streaming Microphone", muted);
                },
                |ui| {
                    pressed = widgets::button(ui, Tone::Secondary, None, button).clicked();
                    if let Some(label) = mute {
                        if widgets::button(ui, Tone::Secondary, None, label)
                            .on_hover_text("Ctrl+Shift+M")
                            .clicked()
                        {
                            mic.toggle_mute();
                        }
                    }
                },
            );
        });
        ui.add_space(12.0);
        if pressed {
            mic.set_paused(pause);
        }
    }
}
