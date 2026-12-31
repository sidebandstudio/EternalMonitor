//! Sample the current screen and camera counters without starting capture.
//! Only the user can copy a report. Do not include names or addresses.
use super::{
    friendly_codec,
    icons::Icon,
    theme::*,
    widgets::{self, Tone},
    AnalyzerApp, ClientSnapshot, Copied, ReceiverReport, StatsSnapshot, StreamState,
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
    live_loss: LiveLoss,
    running: Option<Scan>,
    report: Option<Report>,
}

const SCAN_TIME: Duration = Duration::from_secs(2);

struct Scan {
    start: Instant,
    baseline: Option<ReceiverReport>,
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

impl Dashboard {
    pub(super) fn leave(&mut self) {
        self.running = None;
        self.live_loss = LiveLoss::default();
    }

    fn refresh(&mut self, now: Instant, session: Option<u32>) {
        if self.session != session {
            self.leave();
            self.session = session;
            self.report = None;
        }
        // A suspended window can miss the end of a scan even on this page.
        // Allow scheduling jitter, never fold a long pause into two seconds.
        if self.running.as_ref().is_some_and(|scan| {
            now.duration_since(scan.start) > SCAN_TIME + Duration::from_millis(500)
        }) {
            self.running = None;
        }
    }
}

#[derive(Default)]
struct LiveLoss {
    previous: Option<(Instant, ReceiverReport)>,
    percent: Option<f64>,
}

impl LiveLoss {
    fn sample(&mut self, now: Instant, report: Option<ReceiverReport>) -> Option<f64> {
        let Some(report) = report else {
            *self = Self::default();
            return None;
        };
        if let Some((at, previous)) = self.previous {
            if now.duration_since(at) > SCAN_TIME {
                self.percent = None;
            } else if previous == report {
                // Several repaints can observe the same receiver report.
                return self.percent;
            } else {
                self.percent = interval_loss(Some(previous), Some(report));
            }
        }
        self.previous = Some((now, report));
        self.percent
    }
}

// Receiver counters accumulate only within one stream epoch. A reset or
// an interval without fragments gives no measurement, not zero loss.
fn interval_loss(start: Option<ReceiverReport>, end: Option<ReceiverReport>) -> Option<f64> {
    let (start, end) = (start?, end?);
    if start.stream_epoch != end.stream_epoch {
        return None;
    }
    loss(
        end.frags_received.checked_sub(start.frags_received)?,
        end.frags_repaired.checked_sub(start.frags_repaired)?,
        end.frags_lost.checked_sub(start.frags_lost)?,
    )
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
        #[cfg(target_os = "linux")]
        Some(Problem::PipeWire) => {
            return Feed::state(
                tr("Unavailable"),
                tr("PipeWire could not start the camera. Check that PipeWire is running. EternalMonitor will retry."),
                true,
            )
        }
        #[cfg(windows)]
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
/// The portal's instructions use the same transport as a real desktop.
/// Do not attribute those frames or a previous desktop to an active screen.
#[cfg(target_os = "linux")]
fn pending_screen(notice: u8, failed: bool, first_frame: bool) -> Option<Feed> {
    use eternal_wire::v2::control::{NOTICE_LINUX_APPROVAL, NOTICE_LINUX_STOPPED};
    if failed || notice == NOTICE_LINUX_STOPPED {
        Some(Feed::state(
            tr("Screen sharing stopped"),
            tr("Check connection"),
            true,
        ))
    } else if notice == NOTICE_LINUX_APPROVAL {
        Some(Feed::state(
            tr("Waiting"),
            tr("Approve the request on your Linux desktop."),
            false,
        ))
    } else if !first_frame {
        Some(Feed::state(
            tr("Waiting for frames"),
            tr("No picture"),
            false,
        ))
    } else {
        None
    }
}

fn link_issue(rtt: Option<f64>, lost: Option<f64>) -> bool {
    rtt.is_some_and(|ms| ms >= 80.0) || lost.is_some_and(|p| p >= 1.0)
}

fn network_report(live: bool, usb: bool, rtt: Option<f64>, lost: Option<f64>) -> (String, bool) {
    if !live {
        return (tr("Not connected").into(), false);
    }
    if rtt.is_none() && lost.is_none() {
        return (tr("Waiting").into(), false);
    }
    // A quiet screen can have a current round-trip time but no new fragments.
    // Report the measurements we have without implying zero packet loss.
    let mut text = String::from(if usb { "USB" } else { "Wi-Fi" });
    if let Some(ms) = rtt {
        text.push_str(&format!(" · {} {ms:.1} ms", tr("Round-trip time")));
    }
    if let Some(percent) = lost {
        text.push_str(&format!(" · {} {percent:.2}%", tr("Unrecovered loss")));
    }
    let warn = link_issue(rtt, lost);
    if warn && !usb {
        text.push_str(" · ");
        text.push_str(tr(
            "Move closer to your Wi-Fi router, or plug the iPad in with a cable.",
        ));
    }
    (text, warn)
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
    fn screen_feed(&self, snap: &StatsSnapshot) -> Feed {
        let route = (*self.control.shared.display_monitor.lock())
            .filter(|&(generation, _, _)| crate::supervisor::generation_is_current(generation))
            .map(|(_, second, nits)| mode(second, nits));
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.control.shared.linux {
            if let Some(feed) = pending_screen(
                host.notice.load(std::sync::atomic::Ordering::Relaxed),
                host.problem.lock().is_some(),
                route.is_some(),
            ) {
                return feed;
            }
        }
        let (w, h) = snap.capture_resolution;
        if w == 0 || h == 0 {
            return Feed::state(tr("Waiting for frames"), tr("No picture"), false);
        }
        Feed::live(format!(
            "{} · {w} × {h} · {}",
            route.unwrap_or_else(|| tr("Screen").into()),
            friendly_codec(&snap.codec_name)
        ))
    }

    pub(super) fn monitor_panel(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let now = Instant::now();
        self.monitor.refresh(now, client.session_id);
        let state = StreamState::of(snap, client);
        let live =
            state == StreamState::Streaming && client.viewer().is_some() && !self.tablet_mode();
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
            _ => self.screen_feed(snap),
        };
        let cam = camera(self);
        let r = client.report.as_ref().filter(|_| live);
        let rtt = r
            .filter(|v| v.rtt_ms_x10 > 0)
            .map(|v| f64::from(v.rtt_ms_x10) / 10.0);
        let loss = self.monitor.live_loss.sample(now, r.copied());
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
                    if screen.active {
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
                (tr("Round-trip time"), delay, "ms"),
                (tr("Unrecovered loss"), percent, "%"),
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
                baseline: r.copied(),
                frames: snap.encode_frame_count,
                camera_seen: cam.active,
            });
            self.monitor.report = None;
        }
        if let Some(run) = &mut self.monitor.running {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            run.camera_seen |= cam.active;
            if now.duration_since(run.start) >= SCAN_TIME {
                let mut rows = Vec::new();
                let stalled = screen.active && snap.encode_frame_count == run.frames;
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
                let scan_loss = interval_loss(run.baseline, r.copied());
                let (network, issue) = network_report(live, client.on_usb(), rtt, scan_loss);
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
    #[cfg(target_os = "linux")]
    #[test]
    fn a_permission_card_or_a_stopped_screen_is_never_a_live_desktop() {
        use eternal_wire::v2::control::{NOTICE_LINUX_APPROVAL, NOTICE_LINUX_STOPPED};
        for first_frame in [true, false] {
            let waiting = pending_screen(NOTICE_LINUX_APPROVAL, false, first_frame).unwrap();
            assert!(!waiting.active && !waiting.warn);
            assert_eq!(waiting.hint, "Approve the request on your Linux desktop.");
            for (code, failed) in [(NOTICE_LINUX_STOPPED, false), (0, true)] {
                let stopped = pending_screen(code, failed, first_frame).unwrap();
                assert!(!stopped.active && stopped.warn);
                assert_eq!(stopped.label, "Screen sharing stopped");
            }
        }
        assert!(!pending_screen(0, false, false).unwrap().active);
        assert!(pending_screen(0, false, true).is_none());
    }

    fn counters(received: u32, lost: u32) -> ReceiverReport {
        ReceiverReport {
            stream_epoch: 4,
            frags_received: received,
            frags_lost: lost,
            ..Default::default()
        }
    }

    #[test]
    fn scan_reports_delay_even_without_fragments() {
        let (delay, warn) = network_report(true, false, Some(80.0), None);
        assert!(warn);
        assert!(delay.contains("80.0 ms"));
        assert!(!delay.contains('%'));
        assert!(!network_report(true, false, Some(79.9), None).1);
        let (usb, warn) = network_report(true, true, None, Some(1.0));
        assert!(warn);
        assert!(usb.contains("1.00%"));
        assert!(!usb.contains("Wi-Fi"));
        assert!(!network_report(true, false, None, None).1);
        assert!(!network_report(false, false, Some(100.0), Some(10.0)).1);
    }

    #[test]
    fn live_and_scan_have_different_baselines() {
        let mut live = LiveLoss::default();
        let now = Instant::now();
        let start = Some(counters(99_000, 0));
        let end = Some(counters(99_900, 100));
        assert_eq!(live.sample(now, start), None);
        assert_eq!(live.sample(now, Some(counters(99_500, 0))), Some(0.0));
        assert_eq!(live.sample(now, end), Some(20.0));
        assert_eq!(live.sample(now, end), Some(20.0));
        let scan = interval_loss(start, end);
        assert_eq!(scan, Some(10.0));
        assert!(link_issue(Some(5.0), scan));
        assert_eq!(live.sample(now + Duration::from_secs(3), end), None);
        assert_eq!(live.sample(now, None), None);
        assert_eq!(live.sample(now, end), None);
    }

    #[test]
    fn ignore_missing_stale_or_reset_counters() {
        let a = counters(10, 1);
        let b = ReceiverReport {
            frags_repaired: 1,
            ..counters(108, 2)
        };
        assert_eq!(interval_loss(Some(a), Some(b)), Some(1.0));
        for end in [
            None,
            Some(a),
            Some(counters(9, 2)),
            Some(counters(12, 0)),
            Some(ReceiverReport {
                stream_epoch: 5,
                ..b
            }),
        ] {
            assert_eq!(interval_loss(Some(a), end), None);
        }
        assert_eq!(interval_loss(None, Some(b)), None);
        assert_eq!(interval_loss(Some(b), Some(counters(109, 3))), None);
    }

    #[test]
    fn leaving_or_suspending_discards_unfinished_scans() {
        let now = Instant::now();
        let start = || Scan {
            start: now,
            baseline: None,
            frames: 0,
            camera_seen: false,
        };
        let mut panel = Dashboard {
            session: Some(7),
            running: Some(start()),
            ..Default::default()
        };
        panel.refresh(now + SCAN_TIME, Some(7));
        assert!(panel.running.is_some());
        panel.leave();
        assert!(panel.running.is_none());
        panel.running = Some(start());
        panel.refresh(now + Duration::from_secs(30), Some(7));
        assert!(panel.running.is_none());
        panel.running = Some(start());
        panel.refresh(now, Some(8));
        assert!(panel.running.is_none());
    }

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
