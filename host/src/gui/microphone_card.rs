//! The Windows host can stop receiving, but only the device can start sharing.
use super::theme::{ACCENT, BORDER_STRONG, DANGER, WARNING};
use crate::mic_output::Meter;
use eframe::egui::{self, vec2, Event, Key, Ui};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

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
        let (state, mute) = match mic.sharing() {
            Some(Status::Live) => (tr("On"), tr("Mute on PC")),
            Some(Status::Muted) => (tr("Muted"), tr("Unmute on PC")),
            _ => return,
        };
        let title = format!("{} · {state}", tr("Microphone"));
        let button = tr("Stop");
        let mut pressed = false;
        raised_card(ui, "microphone", |ui| {
            split(
                ui,
                widgets::button_width(ui, None, button)
                    + widgets::button_width(ui, None, mute)
                    + 7.0,
                |ui| {
                    widgets::wrapped(ui, &title, strong);
                    widgets::wrapped(ui, "Steam Streaming Microphone", muted);
                },
                |ui| {
                    pressed = widgets::button(ui, Tone::Secondary, None, button)
                        .on_hover_text(format!(
                            "{} → {} → {} → {}",
                            tr("Settings"),
                            tr("Advanced"),
                            tr("Performance"),
                            tr("Continue")
                        ))
                        .clicked();
                    if widgets::button(ui, Tone::Secondary, None, mute)
                        .on_hover_text("Ctrl+Shift+M")
                        .clicked()
                    {
                        mic.toggle_mute();
                    }
                },
            );
        });
        ui.add_space(12.0);
        if pressed {
            mic.set_paused(true);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Driver {
    MissingDll,
    MissingInput,
    Muted,
    Ready,
    Unknown,
}
impl Driver {
    fn read() -> Self {
        if !std::env::current_exe()
            .is_ok_and(|exe| exe.with_file_name("libportaudio64bit.dll").is_file())
        {
            return Self::MissingDll;
        }
        let Some(endpoint) =
            crate::audio::wasapi::CaptureLevel::find(crate::mic_output::PortAudio::is_steam_output)
        else {
            return Self::MissingInput;
        };
        match endpoint.muted() {
            Some(true) => Self::Muted,
            Some(false) if endpoint.db().is_some() => Self::Ready,
            _ => Self::Unknown,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::MissingDll => "libportaudio64bit.dll",
            Self::MissingInput => tr("No microphone"),
            Self::Muted => tr("Muted"),
            Self::Ready => tr("Ready"),
            Self::Unknown => tr("Unavailable"),
        }
    }
}

#[derive(Default)]
pub(super) struct InputCheck {
    pending: Option<Receiver<Driver>>,
    result: Option<Driver>,
}

impl AnalyzerApp {
    pub(super) fn microphone_performance(&mut self, ui: &mut Ui) {
        let receiver = &self.control.shared.microphone;
        let check = &mut self.input_check;
        if let Some(rx) = &check.pending {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(100))
                }
                result => {
                    check.result = Some(result.unwrap_or(Driver::Unknown));
                    check.pending = None;
                }
            }
        }
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::card_header(ui, tr("Microphone"), |ui| {
                let idle = check.pending.is_none();
                let label = if idle {
                    tr("Check now")
                } else {
                    tr("Checking")
                };
                if widgets::button_ex(ui, Tone::Secondary, None, label, idle, 0.0).clicked() {
                    let (tx, rx) = mpsc::channel();
                    check.result = None;
                    check.pending = Some(rx);
                    let _ = std::thread::Builder::new()
                        .name("check-steam-input".into())
                        .spawn(move || {
                            let _ = tx.send(Driver::read());
                        });
                    ui.ctx().request_repaint();
                }
            });
            if let Some(driver) = check.result {
                let detail = if driver == Driver::MissingDll {
                    format!("{} · {}", tr("Unavailable"), driver.label())
                } else {
                    driver.label().to_owned()
                };
                widgets::stat_line(ui, "Steam Streaming Microphone", &detail);
            }
            if let Some(status) = receiver.status() {
                let action = match status {
                    Status::Paused => Some((tr("Continue"), false)),
                    Status::Failed => Some((tr("Try again"), false)),
                    Status::Ready => Some((tr("Pause"), true)),
                    _ => None,
                };
                if let Some((label, pause)) = action {
                    if widgets::button(ui, Tone::Secondary, None, label).clicked() {
                        receiver.set_paused(pause);
                    }
                }
                let meter = receiver.meter();
                mic_level(ui, status, meter);
                if let (Status::Live, Some(m)) = (status, meter) {
                    widgets::stat_line(ui, "AGC", &format!("{:+.1} dB", db(m.gain)));
                    widgets::stat_line(
                        ui,
                        tr("Peak reduction"),
                        &format!("{:.1} dB", -db(m.limiter)),
                    );
                }
            } else {
                widgets::stat_line(ui, tr("Microphone"), tr("Not connected"));
            }
        });
        ui.add_space(widgets::GAP - 10.0);
    }
}

fn db(x: f32) -> f32 {
    20.0 * x.max(0.000001).log10()
}
fn peak_label(p: f32) -> String {
    if p < 0.0001 {
        "< −80 dBFS".into()
    } else {
        format!("{:.1} dBFS", db(p))
    }
}

// The dashboard reports the Windows output peak after processing.
// A state change takes precedence over any last sample from the audio worker.
fn level_reading(status: Status, meter: Option<Meter>) -> (&'static str, String, f32) {
    let idle = match status {
        Status::Live => {
            if let Some(m) = meter {
                let label = if m.endpoint_db.is_some() {
                    tr("Estimated Steam peak")
                } else {
                    tr("Unknown input gain")
                };
                return (label, peak_label(m.peak), m.peak);
            }
            tr("Waiting")
        }
        Status::Muted => tr("Muted"),
        Status::Ready => tr("Ready"),
        Status::Paused => tr("Paused"),
        Status::Failed => tr("Unavailable"),
    };
    (tr("Microphone"), idle.into(), 0.0)
}

fn mic_level(ui: &mut Ui, status: Status, meter: Option<Meter>) {
    let (label, value, peak) = level_reading(status, meter);
    widgets::stat_line(ui, label, &value);
    bar(ui, peak);
    if matches!(status, Status::Live) && meter.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }
}

fn bar(ui: &mut Ui, p: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), egui::Sense::hover());
    let n = 48;
    let fill = ((db(p) + 60.0) / 60.0).clamp(0.0, 1.0);
    let width = (rect.width() + 2.0) / n as f32;
    for i in 0..n {
        let level = i as f32 / n as f32;
        let color = if level >= fill {
            BORDER_STRONG
        } else if level >= 0.95 {
            DANGER
        } else if level >= 0.85 {
            WARNING
        } else {
            ACCENT
        };
        let tile = egui::Rect::from_min_size(
            rect.min + vec2(i as f32 * width, 0.0),
            vec2((width - 2.0).max(1.0), 7.0),
        );
        ui.painter().rect_filled(tile, 1.5, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mic_level_distinguishes_silence_from_missing_audio() {
        let mut m = Meter {
            endpoint_db: Some(0.0),
            ..Meter::default()
        };
        assert_eq!(
            level_reading(Status::Live, Some(m)),
            (tr("Estimated Steam peak"), "< −80 dBFS".into(), 0.0)
        );
        m.peak = 0.5;
        assert_eq!(
            level_reading(Status::Live, Some(m)),
            (tr("Estimated Steam peak"), "-6.0 dBFS".into(), 0.5)
        );
        m.endpoint_db = None;
        assert_eq!(
            level_reading(Status::Live, Some(m)).0,
            tr("Unknown input gain")
        );
        assert_eq!(
            level_reading(Status::Live, None),
            (tr("Microphone"), tr("Waiting").into(), 0.0)
        );
    }

    #[test]
    fn inactive_mic_clears_the_last_peak() {
        let previous = Meter {
            peak: 0.89,
            ..Meter::default()
        };
        for (status, message) in [
            (Status::Ready, tr("Ready")),
            (Status::Muted, tr("Muted")),
            (Status::Paused, tr("Paused")),
            (Status::Failed, tr("Unavailable")),
        ] {
            let (_, value, peak) = level_reading(status, Some(previous));
            assert_eq!(value, message);
            assert_eq!(peak, 0.0);
        }
    }
}
