//! Sample the current screen and camera counters without starting capture.
//! Only the user can copy a report. Do not include names or addresses.
use super::{
    friendly_codec,
    icons::Icon,
    theme::*,
    widgets::{self, Tone},
    AnalyzerApp, ClientSnapshot, Copied, StatsSnapshot, StreamState,
};
use crate::{
    camera::{pc_camera::Problem, wishes::Status as Cam},
    i18n::tr,
};
use eframe::egui::{self, Color32, RichText, Ui};
use eternal_wire::camera::wire::Side;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Dashboard {
    pub(super) from_home: bool,
    session: Option<u32>,
    running: Option<Scan>,
    report: Option<Report>,
}

struct Scan {
    start: Instant,
    frames: u64,
    camera_seen: bool,
}

struct Report {
    when: Instant,
    rows: Vec<(&'static str, String, bool)>,
}
impl Report {
    fn text(&self) -> String {
        let mut lines = vec![format!("EternalMonitor · {}", tr("Diagnostics"))];
        for (title, detail, warn) in &self.rows {
            lines.push(format!(
                "{} {} · {}",
                if *warn { "[!]" } else { "[i]" },
                title,
                detail
            ));
        }
        lines.join("\n")
    }
}

fn loss(received: u32, repaired: u32, lost: u32) -> Option<f64> {
    let total = f64::from(received) + f64::from(repaired) + f64::from(lost);
    (total > 0.0).then(|| 100.0 * f64::from(lost) / total)
}
struct Feed {
    label: String,
    hint: &'static str,
    warn: bool,
    active: bool,
}
impl Feed {
    fn state(label: &str, hint: &'static str, warn: bool) -> Self {
        Self {
            label: label.into(),
            hint,
            warn,
            active: false,
        }
    }
    fn live(label: String) -> Self {
        Self {
            label,
            hint: "",
            warn: false,
            active: true,
        }
    }
    fn color(&self) -> Color32 {
        if self.warn {
            WARNING
        } else if self.active {
            ACCENT
        } else {
            TEXT_MUTED
        }
    }
    fn message(&self) -> String {
        if self.hint.is_empty() {
            self.label.clone()
        } else {
            format!("{} · {}", self.label, self.hint)
        }
    }
}

fn camera(app: &AnalyzerApp) -> Feed {
    if !app.settings_camera {
        return Feed::state(tr("Off"), tr("Camera for video calls"), false);
    }
    let Some(camera) = app.control.shared.camera.get() else {
        return Feed::state(tr("Waiting"), tr("Waiting for an iPad"), false);
    };
    let shown = camera.shown();
    match shown.problem {
        Some(Problem::AccessOff) => {
            return Feed::state(
                tr("Unavailable"),
                tr("Camera access is turned off in Windows."),
                true,
            )
        }
        Some(_) => {
            return Feed::state(
                tr("Unavailable"),
                tr("Programs can't use your iPad's camera"),
                true,
            )
        }
        None => {}
    }
    if shown.other.is_some() {
        return Feed::state(tr("Waiting"), tr("A program wants the camera"), false);
    }
    match shown.status {
        Cam::Idle => Feed::state(tr("Ready"), tr("Camera for video calls"), false),
        Cam::Asking => Feed::state(
            tr("Waiting"),
            tr("Answer on your iPad. No program sees the camera until then."),
            false,
        ),
        Cam::NoDevice => Feed::state(tr("Waiting"), tr("Choose a camera on your iPad"), false),
        Cam::Off => Feed::state(tr("Stopped"), tr("Ask again"), false),
        Cam::SwitchedOff { .. } => Feed::state(
            tr("Off"),
            tr("The camera is switched off on your iPad"),
            false,
        ),
        Cam::NotAllowed { .. } => Feed::state(
            tr("Unavailable"),
            tr("Allow the camera for EternalMonitor in the iPad's Settings, then ask again."),
            true,
        ),
        Cam::NoPicture { .. } => Feed::state(
            tr("No picture"),
            tr("Open EternalMonitor on your iPad and choose a camera there."),
            true,
        ),
        Cam::On { side, .. } => {
            let name = if side == Side::Front {
                tr("Front camera")
            } else {
                tr("Rear camera")
            };
            match crate::camera::delivered() {
                Some((w, h, n)) => Feed::live(format!("{name} · {w} × {h} · {n} fps")),
                None => Feed::state(
                    tr("Waiting for frames"),
                    tr("No picture from your iPad"),
                    false,
                ),
            }
        }
    }
}
fn link_issue(rtt: Option<f64>, lost: Option<f64>) -> bool {
    rtt.is_some_and(|ms| ms >= 80.0) || lost.is_some_and(|p| p >= 1.0)
}
fn mode(virtual_screen: bool, nits: u32) -> String {
    if virtual_screen {
        tr("Second screen").into()
    } else if nits > 0 {
        format!("{} · HDR → SDR · {nits} cd/m²", tr("Mirror"))
    } else {
        tr("Mirror").into()
    }
}
fn line(ui: &mut Ui, name: &str, feed: &Feed) {
    ui.horizontal(|ui| {
        ui.label(muted(name));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(strong(&feed.label).color(feed.color()));
        });
    });
}
impl AnalyzerApp {
    pub(super) fn monitor_panel(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let now = Instant::now();
        if self.monitor.session != client.session_id {
            self.monitor.session = client.session_id;
            self.monitor.running = None;
            self.monitor.report = None;
        }
        let state = StreamState::of(snap, client);
        let live =
            state == StreamState::Streaming && client.viewer().is_some() && !self.tablet_mode();
        let (w, h) = snap.capture_resolution;
        let route = (*self.control.shared.display_monitor.lock())
            .filter(|&(generation, _, _)| crate::supervisor::generation_is_current(generation))
            .map(|(_, second, nits)| mode(second, nits));
        let screen = match state {
            StreamState::WaitingForPort => {
                Feed::state(tr("Unavailable"), tr("Check connection"), true)
            }
            StreamState::Paused => Feed::state(tr("Paused"), tr("The picture comes back by itself when you unlock it or switch back to your account."), true),
            StreamState::Recovering => {
                Feed::state(tr("Waiting for frames"), tr("Check connection"), true)
            }
            StreamState::Starting => Feed::state(tr("Starting"), tr("Waiting"), false),
            StreamState::Off | StreamState::ShuttingDown => {
                Feed::state(tr("Streaming is off"), tr("Streaming"), true)
            }
            _ if self.tablet_mode() => Feed::state(tr("Graphics tablet"), tr("Graphics tablet sends input only. Video and audio are off."), false),
            _ if !live => Feed::state(tr("Not connected"), tr("Waiting for an iPad"), false),
            _ if w == 0 || h == 0 => Feed::state(tr("Waiting for frames"), tr("No picture"), false),
            _ => Feed::live(format!(
                "{} · {w} × {h} · {}",
                route.unwrap_or_else(|| tr("Screen").into()),
                friendly_codec(&snap.codec_name)
            )),
        };
        let cam = camera(self);
        let r = client.report.as_ref().filter(|_| live);
        let rtt = r
            .filter(|v| v.rtt_ms_x10 > 0)
            .map(|v| f64::from(v.rtt_ms_x10) / 10.0);
        let loss = r.and_then(|v| loss(v.frags_received, v.frags_repaired, v.frags_lost));
        let link = if client.info.is_some() {
            client.link_name()
        } else {
            tr("Not connected")
        };
        let delay = rtt.map_or_else(|| "—".into(), |v| format!("{v:.1}"));
        let percent = loss.map_or_else(|| "—".into(), |v| format!("{v:.2}"));
        let issue = link_issue(rtt, loss);
        let mut start = false;
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let running = self.monitor.running.is_some();
            widgets::card_header(ui, tr("Connection"), |ui| {
                start = widgets::button_ex(
                    ui,
                    Tone::Primary,
                    Some(Icon::Scan),
                    if running {
                        tr("Checking")
                    } else {
                        tr("Run diagnostics")
                    },
                    !running,
                    0.0,
                )
                .on_hover_text(tr(
                    "Checks the stream for two seconds without starting the camera.",
                ))
                .clicked();
                widgets::badge(
                    ui,
                    link,
                    if issue {
                        WARNING
                    } else if live {
                        ACCENT
                    } else {
                        TEXT_MUTED
                    },
                );
            });
            let metrics = [
                (
                    tr("Frame rate"),
                    if live {
                        format!("{:.1}", snap.transport_fps)
                    } else {
                        "—".into()
                    },
                    "fps",
                ),
                (
                    tr("Bandwidth"),
                    if live {
                        format!("{:.1}", snap.bandwidth_mbps)
                    } else {
                        "—".into()
                    },
                    "Mbps",
                ),
                (tr("Round-trip time"), delay.clone(), "ms"),
                (tr("Unrecovered loss"), percent.clone(), "%"),
            ];
            let n = if ui.available_width() >= 530.0 { 4 } else { 2 };
            for group in metrics.chunks(n) {
                ui.columns(n, |cols| {
                    for (col, (name, value, unit)) in cols.iter_mut().zip(group) {
                        widgets::metric(col, name, value, unit, 21.0);
                    }
                });
            }
            widgets::divider(ui);
            line(ui, tr("Screen"), &screen);
            line(ui, tr("Camera"), &cam);
        });
        if start {
            self.monitor.running = Some(Scan {
                start: now,
                frames: snap.encode_frame_count,
                camera_seen: cam.active,
            });
            self.monitor.report = None;
        }
        if let Some(run) = &mut self.monitor.running {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            run.camera_seen |= cam.active;
            if run.start.elapsed() >= Duration::from_secs(2) {
                let mut rows = Vec::new();
                let stalled = live && snap.encode_frame_count == run.frames;
                let screen_text = if stalled {
                    format!(
                        "{} · {}",
                        screen.label,
                        tr("No new frames. Move a window and check again.")
                    )
                } else if screen.active {
                    format!("{} · {:.1} fps", screen.label, snap.transport_fps)
                } else {
                    screen.message()
                };
                rows.push((tr("Screen"), screen_text, screen.warn || stalled));
                let network = if !live {
                    tr("Not connected").to_string()
                } else if r.is_none() {
                    tr("Waiting").into()
                } else {
                    format!(
                        "{link} · RTT {delay} ms · {} {percent}% {}",
                        tr("Unrecovered loss"),
                        if issue {
                            tr("Move closer to your Wi-Fi router, or plug the iPad in with a cable.")
                        } else {
                            ""
                        }
                    )
                };
                rows.push((tr("Network"), network, issue));
                rows.push((
                    tr("Camera"),
                    cam.message(),
                    cam.warn || (run.camera_seen && !cam.active),
                ));
                if snap.using_software_fallback && live {
                    rows.push((
                        tr("Encoder"),
                        tr("Software encoding in use. Check your graphics driver.").into(),
                        true,
                    ));
                }
                self.monitor.report = Some(Report { when: now, rows });
                self.monitor.running = None;
            } else {
                ui.label(muted(tr(
                    "Checks the stream for two seconds without starting the camera.",
                )));
            }
        }
        if let Some(report) = &self.monitor.report {
            let mut copy = false;
            let mut check = false;
            let mut dismiss = false;
            let count = report.rows.iter().filter(|(_, _, warn)| *warn).count();
            let summary = if count == 0 {
                tr("Diagnostics").to_string()
            } else {
                format!("{} · ⚠ {count}", tr("Diagnostics"))
            };
            widgets::card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                widgets::card_header(ui, &summary, |ui| {
                    dismiss = widgets::icon_button(ui, Icon::Cross, tr("Close")).clicked();
                    copy = widgets::button(
                        ui,
                        Tone::Secondary,
                        Some(Icon::Copy),
                        if self.recently_copied(Copied::Diagnostics) {
                            tr("Copied")
                        } else {
                            tr("Copy")
                        },
                    )
                    .clicked();
                });
                for (name, detail, warn) in &report.rows {
                    ui.horizontal_top(|ui| {
                        ui.add_sized(
                            [72.0, 19.0],
                            egui::Label::new(strong(*name).color(if *warn {
                                WARNING
                            } else {
                                TEXT_MUTED
                            })),
                        );
                        widgets::wrapped(ui, detail, |s| RichText::new(s).size(BODY).color(TEXT));
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    check = widgets::button(
                        ui,
                        Tone::Secondary,
                        Some(Icon::Plug),
                        tr("Check connection"),
                    )
                    .clicked();
                    ui.label(faint(format!(
                        "{} s · {}",
                        report.when.elapsed().as_secs(),
                        tr("No device names, addresses or pairing codes.")
                    )));
                });
            });
            if copy {
                self.copy(ui.ctx(), Copied::Diagnostics, report.text());
            }
            if check {
                self.check_connection(snap);
            }
            if dismiss {
                self.monitor.report = None;
            }
        }
        ui.add_space(4.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn empty_reports_are_not_zero_loss() {
        assert_eq!(loss(0, 0, 0), None);
        assert_eq!(loss(98, 1, 1), Some(1.0));
        assert!(link_issue(None, Some(1.0)));
        assert!(link_issue(Some(80.0), None));
        assert!(!link_issue(Some(7.5), Some(0.0)));
        assert!(!link_issue(None, None));
    }
    #[test]
    fn hdr_requires_conversion() {
        assert!(!mode(true, 180).contains("HDR"));
        assert!(!mode(false, 0).contains("HDR"));
        assert!(mode(false, 180).contains("180"));
    }
}
