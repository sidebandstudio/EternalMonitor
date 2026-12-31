//! The device's microphone, on the home page while it is shared and under
//! Performance with the optional runtime. The host can stop receiving, but only the
//! device can start sharing.
//!
//! Three things look alike and aren't: Mute silences this PC while the device
//! goes on sharing, Stop ends what is shared now, and Pause lets no device
//! share until Continue.
use std::time::Duration;

use eframe::egui::{self, vec2, Event, Key, Ui};

use super::home::{raised_card, split};
use super::theme::{muted, strong, ACCENT, BORDER_STRONG, DANGER, WARNING};
use super::widgets::{self, Tone};
use super::AnalyzerApp;
use crate::i18n::tr;
use crate::mic_output::{Meter, MicOutput, Problem};
use crate::microphone::{Device, Status, View};

#[cfg(windows)]
const DEVICE: &str = "Steam Streaming Microphone";
#[cfg(target_os = "linux")]
use crate::mic_output::LINUX_DEVICE as DEVICE;
const MUTE_KEYS: &str = "Ctrl+Shift+M";

/// Whether [`MUTE_KEYS`] were pressed in the window, once for each press.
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

fn state(status: Status) -> &'static str {
    match status {
        Status::Ready => tr("Ready"),
        Status::Starting => tr("Starting"),
        Status::Live => tr("On"),
        Status::Muted => tr("Muted"),
        Status::Paused => tr("Paused"),
        Status::Failed(_) => tr("Unavailable"),
    }
}

/// How to repair it.
#[cfg(windows)]
fn advice(problem: Problem) -> &'static str {
    match problem {
        Problem::Recording => {
            tr("Enable Steam Streaming Microphone under Recording in Windows Sound settings.")
        }
        Problem::Playback => {
            tr("Enable Steam Streaming Microphone under Playback in Windows Sound settings.")
        }
        Problem::Driver => {
            tr("Check PortAudio and enable both Steam Streaming Microphone devices.")
        }
    }
}

#[cfg(target_os = "linux")]
fn advice(_: Problem) -> &'static str {
    tr("Check that PipeWire is running, then try the microphone again.")
}

fn desktop_muted() -> &'static str {
    #[cfg(windows)]
    return tr("Steam Streaming Microphone is muted in Windows Sound settings.");
    #[cfg(target_os = "linux")]
    tr("The microphone is muted in your desktop’s sound settings.")
}

fn peak_label(meter: Meter) -> &'static str {
    #[cfg(target_os = "linux")]
    {
        let _ = meter;
        tr("Microphone peak")
    }
    #[cfg(windows)]
    if meter.endpoint_db.is_some() {
        tr("Estimated Steam peak")
    } else {
        tr("Unknown input gain")
    }
}

/// What someone has to know who wonders why nobody hears them.
fn hint(view: &View) -> Option<&'static str> {
    if view.stalled {
        return Some(tr(
            "The microphone driver stopped responding. Restart EternalMonitor on this PC.",
        ));
    }
    match (view.status, view.device) {
        (Some(Status::Failed(problem)), _) | (_, Some(Device::Missing(problem))) => {
            Some(advice(problem))
        }
        (Some(Status::Paused), _) => Some(tr("No device can share until you choose Continue.")),
        (Some(Status::Muted), _) if view.on_home => {
            Some(tr("Sound still arrives here. Choose Stop to end sharing."))
        }
        (_, Some(Device::Muted)) => Some(desktop_muted()),
        _ => None,
    }
}

/// Stock installations have no microphone add-on. Once the worker has
/// checked it, prefer that result over the initial file check.
fn show_setup(device: Option<Device>, installed: impl FnOnce() -> bool) -> bool {
    match device {
        None => installed(),
        Some(Device::NotInstalled) => false,
        Some(_) => true,
    }
}

fn mute_label(status: Status) -> &'static str {
    if status == Status::Muted {
        tr("Unmute on PC")
    } else {
        tr("Mute on PC")
    }
}

impl AnalyzerApp {
    pub(super) fn microphone_card(&self, ui: &mut Ui) {
        let mic = &self.control.shared.microphone;
        let view = mic.view();
        let Some(status) = view.status.filter(|_| view.on_home) else {
            return;
        };
        let title = format!("{} · {}", tr("Microphone"), state(status));
        let detail = hint(&view).unwrap_or(DEVICE);
        let failed = matches!(status, Status::Failed(_));
        let (stop, mute) = (tr("Stop"), mute_label(status));
        let again = tr("Try again");
        let labels: &[&str] = if failed { &[again] } else { &[stop, mute] };
        let width = widgets::buttons_width(ui, labels);
        let text = |ui: &mut Ui| {
            widgets::wrapped(ui, &title, strong);
            widgets::wrapped(ui, detail, muted);
        };
        let controls = |ui: &mut Ui| {
            if failed {
                if widgets::button_ex(ui, Tone::Secondary, None, again, view.can_check, 0.0)
                    .clicked()
                {
                    mic.try_again();
                }
                return;
            }
            if widgets::button(ui, Tone::Secondary, None, stop).clicked() {
                mic.stop_sharing();
            }
            if widgets::button(ui, Tone::Secondary, None, mute)
                .on_hover_text(MUTE_KEYS)
                .clicked()
            {
                mic.toggle_mute();
            }
        };
        raised_card(ui, "microphone", |ui| {
            split(ui, width, text, controls);
        });
        ui.add_space(12.0);
    }

    pub(super) fn microphone_performance(&self, ui: &mut Ui) {
        let mic = &self.control.shared.microphone;
        let view = mic.view();
        if !show_setup(view.device, MicOutput::runtime_installed) {
            return;
        }
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::card_header(ui, tr("Microphone"), |ui| {
                let label = if view.checking {
                    tr("Checking")
                } else if matches!(view.device, Some(Device::Missing(_))) {
                    tr("Try again")
                } else {
                    tr("Check microphone")
                };
                if widgets::button_ex(ui, Tone::Secondary, None, label, view.can_check, 0.0)
                    .clicked()
                {
                    mic.check_now();
                }
            });
            if let Some(device) = view.device {
                widgets::stat_line(ui, DEVICE, device_state(device));
            }
            match view.status {
                // The line above says so already, and the hint says why.
                Some(Status::Failed(_)) => {}
                Some(status) => levels(ui, status, view.meter),
                None => widgets::stat_line(ui, tr("Microphone"), tr("Not connected")),
            }
            if let Some(hint) = hint(&view) {
                widgets::wrapped(ui, hint, muted);
            }
            if let Some(status) = view.status.filter(|s| !matches!(s, Status::Failed(_))) {
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let button =
                        |ui: &mut Ui, label| widgets::button(ui, Tone::Secondary, None, label);
                    if status == Status::Paused {
                        if button(ui, tr("Continue")).clicked() {
                            mic.set_paused(false);
                        }
                    } else if button(ui, tr("Pause microphone")).clicked() {
                        mic.set_paused(true);
                    }
                    if matches!(status, Status::Starting | Status::Live | Status::Muted)
                        && button(ui, mute_label(status))
                            .on_hover_text(MUTE_KEYS)
                            .clicked()
                    {
                        mic.toggle_mute();
                    }
                    if view.on_home && button(ui, tr("Stop")).clicked() {
                        mic.stop_sharing();
                    }
                });
            }
        });
        ui.add_space(widgets::GAP - 10.0);
        if view.checking || view.stalled {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
    }
}

fn device_state(device: Device) -> &'static str {
    match device {
        Device::NotInstalled | Device::Missing(_) => tr("Unavailable"),
        Device::Muted => tr("Muted"),
        Device::Ready => tr("Ready"),
    }
}

fn db(level: f32) -> f32 {
    20.0 * level.max(0.000_001).log10()
}

/// The output's peak after processing. What the microphone does now comes
/// before a level that was measured earlier.
fn reading(status: Status, meter: Option<Meter>) -> (&'static str, String, f32) {
    let Some(meter) = meter.filter(|_| status == Status::Live) else {
        return (tr("Microphone"), state(status).into(), 0.0);
    };
    let label = peak_label(meter);
    let shown = if meter.peak < 0.0001 {
        "< −80 dBFS".into()
    } else {
        format!("{:.1} dBFS", db(meter.peak))
    };
    (label, shown, meter.peak)
}

fn levels(ui: &mut Ui, status: Status, meter: Option<Meter>) {
    let (label, value, peak) = reading(status, meter);
    widgets::stat_line(ui, label, &value);
    if status != Status::Live {
        return;
    }
    bar(ui, peak);
    if let Some(meter) = meter {
        widgets::stat_line(ui, "AGC", &format!("{:+.1} dB", db(meter.gain)));
        let reduction = -db(meter.limiter);
        widgets::stat_line(ui, tr("Peak reduction"), &format!("{reduction:.1} dB"));
    }
    ui.ctx().request_repaint_after(Duration::from_millis(80));
}

/// From -60 dBFS to full scale.
fn bar(ui: &mut Ui, peak: f32) {
    const TILES: usize = 48;
    let size = vec2(ui.available_width(), 7.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let fill = ((db(peak) + 60.0) / 60.0).clamp(0.0, 1.0);
    let step = (rect.width() + 2.0) / TILES as f32;
    for i in 0..TILES {
        let level = i as f32 / TILES as f32;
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
            rect.min + vec2(i as f32 * step, 0.0),
            vec2((step - 2.0).max(1.0), rect.height()),
        );
        ui.painter().rect_filled(tile, 1.5, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: View = View {
        status: None,
        on_home: false,
        device: Some(Device::Ready),
        checking: false,
        stalled: false,
        can_check: true,
        meter: None,
    };

    #[test]
    fn setup_only_appears_with_the_optional_runtime() {
        assert!(!show_setup(None, || false));
        assert!(show_setup(None, || true));
        assert!(!show_setup(Some(Device::NotInstalled), || true));
        for device in [
            Device::Ready,
            Device::Muted,
            Device::Missing(Problem::Driver),
        ] {
            assert!(show_setup(Some(device), || panic!("already checked")));
        }
        assert_eq!(
            hint(&View {
                stalled: true,
                ..VIEW
            }),
            Some("The microphone driver stopped responding. Restart EternalMonitor on this PC.")
        );
    }

    #[test]
    fn a_level_is_silence_only_while_sound_arrives() {
        let mut meter = Meter {
            endpoint_db: Some(0.0),
            ..Meter::default()
        };
        let live = |meter| reading(Status::Live, meter);
        #[cfg(windows)]
        let label = tr("Estimated Steam peak");
        #[cfg(target_os = "linux")]
        let label = tr("Microphone peak");
        assert_eq!(live(Some(meter)), (label, "< −80 dBFS".into(), 0.0));
        meter.peak = 0.5;
        assert_eq!(live(Some(meter)), (label, "-6.0 dBFS".into(), 0.5));
        meter.endpoint_db = None;
        #[cfg(windows)]
        assert_eq!(live(Some(meter)).0, tr("Unknown input gain"));
        #[cfg(target_os = "linux")]
        assert_eq!(live(Some(meter)).0, label);
        assert_eq!(live(None), (tr("Microphone"), tr("On").into(), 0.0));
        for status in [
            Status::Ready,
            Status::Starting,
            Status::Muted,
            Status::Paused,
            Status::Failed(Problem::Driver),
        ] {
            let shown = reading(status, Some(meter));
            assert_eq!(shown, (tr("Microphone"), state(status).into(), 0.0));
        }
    }

    #[test]
    fn the_hint_says_why_nobody_hears_it() {
        let live = View {
            status: Some(Status::Live),
            on_home: true,
            ..VIEW
        };
        assert_eq!(hint(&live), None);
        let muted_on_host = View {
            device: Some(Device::Muted),
            ..live
        };
        #[cfg(windows)]
        assert_eq!(
            hint(&muted_on_host),
            Some("Steam Streaming Microphone is muted in Windows Sound settings.")
        );
        #[cfg(target_os = "linux")]
        assert_eq!(
            hint(&muted_on_host),
            Some("The microphone is muted in your desktop’s sound settings.")
        );
        // Muted here comes first, and only while something is shared.
        let muted_here = View {
            status: Some(Status::Muted),
            ..live
        };
        assert_eq!(
            hint(&muted_here),
            Some("Sound still arrives here. Choose Stop to end sharing.")
        );
        let not_shared = View {
            on_home: false,
            ..muted_here
        };
        assert_eq!(hint(&not_shared), None);
        // A check without a device names the problem too.
        let missing = View {
            device: Some(Device::Missing(Problem::Playback)),
            ..VIEW
        };
        assert_eq!(hint(&missing), Some(advice(Problem::Playback)));
    }
}
