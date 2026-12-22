//! The notices at the top of the home page, and the words for what can go
//! wrong with the picture, the second screen and the connection.

use eframe::egui::{self, RichText, Ui};

#[cfg(target_os = "macos")]
use super::connection_check::Action;
use super::icons::Icon;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, Platform, StatsSnapshot, ENCODER_AUTO_LABEL};
use crate::capture::recovery::CaptureBlock;
use crate::control::VddStatus;
use crate::encoder::{NvidiaDriverUpdate, NVENC_MIN_DRIVER};
use crate::i18n::tr;
use crate::vdd::VddTaskHealth;
use crate::vdd_device::VddProblem;
#[cfg(target_os = "macos")]
use crate::virtual_display::SecondScreenStatus;

impl AnalyzerApp {
    /// Restart and fault notices, most urgent first. What keeps an iPad from
    /// connecting has its place on the home page itself (see `home.rs`).
    pub(super) fn notices(&mut self, ui: &mut Ui, snap: &StatsSnapshot) {
        let progress = crate::firewall_fix::progress();
        // Its own banner, whatever the firewall reads now: a fix that went
        // part of the way can leave no notice to show the failure in.
        if let Some(error) = firewall_fix_failure(progress) {
            widgets::banner(
                ui,
                WARNING,
                Icon::Warning,
                FIREWALL_FIX_FAILED_TITLE,
                error,
                220.0,
                |ui| {
                    if let Some(port) = crate::firewall_fix::last_port() {
                        if widgets::button(ui, Tone::Primary, None, tr("Try again")).clicked() {
                            crate::firewall_fix::start_for(port);
                        }
                    }
                    if widgets::button(ui, Tone::Secondary, None, tr("Dismiss")).clicked() {
                        crate::firewall_fix::dismiss();
                    }
                },
            );
            ui.add_space(GAP - 10.0);
        }
        if self.tablet_mode() {
            // Display capture, encoder and virtual driver warnings don't
            // apply to an input-only session.
            return;
        }
        if snap.using_software_fallback {
            // Choices made while troubleshooting are the usual reason a
            // working graphics card is skipped. The notice chooses an action
            // based on what we know about the fallback.
            let customized = !snap.gpu_detection_stalled
                && (self.settings_encoder_choice != ENCODER_AUTO_LABEL
                    || self.settings_encoder_input
                        != crate::encoder::input::EncoderInput::default());
            let notice = match self.platform {
                Platform::Windows => software_fallback_notice(
                    customized,
                    snap.nvidia_driver_update,
                    snap.gpu_detection_stalled,
                    &snap.driver_update_vendors,
                ),
                Platform::Mac => mac_software_fallback_notice(customized),
            };
            let mut reset = false;
            let mut restart = false;
            widgets::banner(
                ui,
                WARNING,
                Icon::Warning,
                SOFTWARE_FALLBACK_TITLE,
                &notice.body,
                if notice.offer_recommended_settings {
                    230.0
                } else if notice.offer_restart {
                    110.0
                } else {
                    0.0
                },
                |ui| {
                    if notice.offer_recommended_settings {
                        reset =
                            widgets::button(ui, Tone::Primary, None, "Use recommended settings")
                                .clicked();
                    } else if notice.offer_restart {
                        restart =
                            widgets::button(ui, Tone::Secondary, Some(Icon::Refresh), "Restart")
                                .clicked();
                    }
                },
            );
            if reset {
                self.reset_video_settings();
            }
            if restart {
                self.restart_stream();
            }
            ui.add_space(GAP - 10.0);
        }
        if let Some(notice) = nvidia_driver_notice(
            snap.using_software_fallback,
            snap.nvidia_driver_update,
            &snap.encoder_override,
            &snap.active_encoder,
        ) {
            let mut restart = false;
            widgets::banner(
                ui,
                WARNING,
                Icon::Warning,
                NVIDIA_DRIVER_TITLE,
                &notice.body,
                if notice.offer_restart { 110.0 } else { 0.0 },
                |ui| {
                    if notice.offer_restart {
                        restart =
                            widgets::button(ui, Tone::Secondary, Some(Icon::Refresh), "Restart")
                                .clicked();
                    }
                },
            );
            if restart {
                self.restart_stream();
            }
            ui.add_space(GAP - 10.0);
        }
        let capture_block = self.problems().0;
        #[cfg(target_os = "macos")]
        if self.platform == Platform::Mac {
            self.mac_pause_notice(ui, capture_block, snap);
            self.restart_notice(ui);
            return;
        }
        let notice = capture_block_notice(capture_block, snap.pipeline_running);
        if let Some((icon, title, body)) = notice {
            if capture_block == Some(CaptureBlock::UnsupportedOnThisGpu) {
                self.graphics_card_notice(ui, icon, title, body);
            } else {
                widgets::banner(ui, WARNING, icon, title, body, 0.0, |_| {});
            }
            ui.add_space(GAP - 10.0);
        }
        self.restart_notice(ui);
    }

    /// Why this Mac sends no picture just now, and a way on where waiting may
    /// not be enough.
    #[cfg(target_os = "macos")]
    fn mac_pause_notice(&mut self, ui: &mut Ui, block: Option<CaptureBlock>, snap: &StatsSnapshot) {
        let shared = &self.control.shared;
        let since = *shared.capture_blocked_since.lock();
        let long = since.is_some_and(|at| at.elapsed() >= LONG_CHANGE);
        let slow = shared
            .waits_a_minute
            .load(std::sync::atomic::Ordering::SeqCst);
        let notice = if slow {
            Some((
                Icon::Warning,
                tr("The picture keeps stopping"),
                tr("EternalMonitor tries again every minute. If that doesn't help, restart this Mac."),
                Action::Retry,
            ))
        } else {
            mac_capture_block_notice(block, long, snap.pipeline_running)
        };
        if let Some((icon, title, body, action)) = notice {
            let width = match action {
                Action::None => 0.0,
                _ => 230.0,
            };
            widgets::banner(ui, WARNING, icon, title, body, width, |ui| {
                self.action_button(ui, action, snap)
            });
            ui.add_space(GAP - 10.0);
        }
    }

    /// What stops the picture, and the second screen's state with what the
    /// driver's tasks and its device say. Debug builds may simulate one.
    fn problems(
        &self,
    ) -> (
        Option<CaptureBlock>,
        VddStatus,
        VddTaskHealth,
        Option<VddProblem>,
    ) {
        #[allow(unused_mut)]
        let (mut block, mut status, mut health, mut problem) = (
            *self.control.shared.capture_block.lock(),
            *self.control.shared.vdd_status.lock(),
            crate::vdd::task_health(),
            *self.control.shared.vdd_problem.lock(),
        );
        #[cfg(debug_assertions)]
        simulate_problem(&mut block, &mut status, &mut health, &mut problem);
        (block, status, health, problem)
    }

    /// Why the second screen the user asked for isn't there, so the iPad
    /// mirrors the main one.
    pub(super) fn second_screen_problem(&self) -> Option<SecondScreenNotice> {
        #[cfg(target_os = "macos")]
        if self.platform == Platform::Mac {
            return mac_second_screen_notice(&self.control.shared.mac_second_screen.lock());
        }
        let (_, status, health, problem) = self.problems();
        let failure = crate::capture::second_screen::notice_failure(&self.control.shared);
        let mut notice = second_screen_notice(status, health, problem, failure)?;
        add_later_retry(
            &mut notice,
            crate::capture::second_screen::retries_later(&self.control.shared),
        );
        Some(notice)
    }

    /// Windows won't share the screen from the card EternalMonitor runs on:
    /// name the card the screen is connected to and offer to move the app
    /// onto it, or, when that did not help, say what overrides it.
    fn graphics_card_notice(&mut self, ui: &mut Ui, icon: Icon, title: &str, body: &str) {
        let diagnosis = self.control.shared.gpu_diagnosis.lock().clone();
        let record = self.control.shared.gpu_switch.lock().clone();
        match gpu_notice(diagnosis.as_ref(), record.as_ref()) {
            GpuNotice::Plain => widgets::banner(ui, WARNING, icon, title, body, 0.0, |_| {}),
            GpuNotice::Choose { gpu } => widgets::banner(
                ui,
                WARNING,
                icon,
                title,
                &gpu_choice_body(&gpu),
                0.0,
                |_| {},
            ),
            GpuNotice::Switch {
                gpu,
                app_gpu,
                preference,
            } => {
                let label = gpu_switch_button(&gpu);
                let mut clicked = false;
                widgets::banner(
                    ui,
                    WARNING,
                    icon,
                    title,
                    &gpu_switch_body(&gpu, &app_gpu),
                    button_width(&label),
                    |ui| {
                        clicked = widgets::button(ui, Tone::Primary, None, &label).clicked();
                    },
                );
                if clicked {
                    self.switch_graphics_card(preference, &gpu);
                }
            }
            GpuNotice::Overridden { gpu, app_gpu } => {
                let (mut restart, mut undo) = (false, false);
                widgets::banner(
                    ui,
                    WARNING,
                    Icon::Warning,
                    GPU_OVERRIDDEN_TITLE,
                    &gpu_overridden_body(&gpu, app_gpu.as_deref()),
                    330.0,
                    |ui| {
                        undo =
                            widgets::button(ui, Tone::Secondary, None, "Undo the change").clicked();
                        ui.add_space(8.0);
                        restart = widgets::button(
                            ui,
                            Tone::Primary,
                            Some(Icon::Refresh),
                            "Restart EternalMonitor",
                        )
                        .clicked();
                    },
                );
                if undo {
                    self.undo_graphics_switch();
                } else if restart {
                    // The user changed the card in another app.
                    self.restart_now(crate::relaunch::Reason::Plain);
                }
            }
        }
        self.gpu_error_line(ui);
    }

    /// Why the graphics card setting wasn't saved, or its restart didn't
    /// start, when it wasn't.
    pub(super) fn gpu_error_line(&self, ui: &mut Ui) {
        if let Some(error) = &self.gpu_error {
            ui.add(
                egui::Label::new(
                    RichText::new(gpu_error_text(error))
                        .size(SMALL)
                        .color(DANGER),
                )
                .wrap(),
            );
        }
        if matches!(
            self.restart_refused,
            Some(crate::relaunch::Reason::GraphicsCard | crate::relaunch::Reason::Plain)
        ) {
            self.handoff_line(ui, crate::handoff::Handoff::Update);
        }
    }

    /// Where the user asked for an update or a restart: why it waits for
    /// `refused_by`, which hands over.
    pub(super) fn handoff_line(&self, ui: &mut Ui, refused_by: crate::handoff::Handoff) {
        ui.add(
            egui::Label::new(
                RichText::new(refused_by.refusal())
                    .size(SMALL)
                    .color(WARNING),
            )
            .wrap(),
        );
    }

    /// "Restart EternalMonitor" on every page: while the new copy starts,
    /// and, when it never said it runs, why this window stays, with Quit.
    pub(super) fn restart_banner(&mut self, ui: &mut Ui) {
        if self.restart.busy() {
            widgets::banner(
                ui,
                ACCENT,
                Icon::Refresh,
                "Restarting EternalMonitor",
                "EternalMonitor opens again in a moment.",
                0.0,
                |_| {},
            );
            return;
        }
        let Some(reason) = self.restart.failed() else {
            return;
        };
        let mut quit = false;
        widgets::banner(
            ui,
            DANGER,
            Icon::Warning,
            crate::relaunch::RESTART_FAILED_TITLE,
            &crate::relaunch::restart_failed_body(reason),
            button_width("Quit EternalMonitor"),
            |ui| {
                quit = widgets::button(ui, Tone::Primary, None, "Quit EternalMonitor").clicked();
            },
        );
        if quit {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    pub(super) fn restart_notice(&mut self, ui: &mut Ui) {
        if !self.restart_pending {
            return;
        }
        let mut restart = false;
        widgets::banner(
            ui,
            ACCENT,
            Icon::Refresh,
            "Restart the stream to apply your changes",
            self.platform.says(
                "These display and video changes apply when the stream restarts. The iPad reconnects by itself.",
                "These display and video changes apply when the stream restarts. Your device reconnects by itself.",
            ),
            140.0,
            |ui| {
                restart = widgets::button(ui, Tone::Primary, None, "Restart now").clicked();
            },
        );
        if restart {
            self.restart_stream();
        }
        ui.add_space(GAP - 10.0);
    }
}

pub(super) const SOFTWARE_FALLBACK_TITLE: &str =
    "Video is using the processor instead of the graphics card";

/// Explain the CPU fallback. A driver that stalled at startup or a confirmed
/// old NVIDIA card takes priority over the custom settings explanation.
pub(super) fn software_fallback_notice(
    customized: bool,
    nvidia_driver_update: Option<NvidiaDriverUpdate>,
    detection_stalled: bool,
    driver_vendors: &[crate::gpu::GpuVendor],
) -> EncoderNotice {
    use crate::gpu::GpuVendor::{Amd, Intel};
    let amd = driver_vendors.contains(&Amd);
    let intel = driver_vendors.contains(&Intel);
    let body = if detection_stalled {
        "The graphics driver did not respond when EternalMonitor started, so the processor encodes the video for now. The picture may lag and the PC may run hot. Click Restart to try the graphics card again.".to_string()
    } else if nvidia_driver_update == Some(NvidiaDriverUpdate::Unsupported) {
        return outdated_nvidia_driver_notice(NvidiaDriverUpdate::Unsupported, true);
    } else if customized {
        "The graphics card could not encode video with the options chosen in Settings, so the picture may lag and the PC may run hot. Go back to the recommended options first.".to_string()
    } else if let Some(update) = nvidia_driver_update {
        return outdated_nvidia_driver_notice(update, true);
    } else if amd && intel {
        "The AMD and Intel graphics drivers on this PC could not start video encoding on the graphics cards, so the picture may lag and the PC may run hot. Update the AMD and Intel graphics drivers, then click Restart.".to_string()
    } else if amd || intel {
        let vendor = if amd { "AMD" } else { "Intel" };
        format!(
            "The {vendor} graphics driver on this PC could not start video encoding on the graphics card, so the picture may lag and the PC may run hot. Update the {vendor} graphics driver, then click Restart."
        )
    } else {
        "The picture may lag and the PC may run hot. Update your graphics driver from NVIDIA, AMD or Intel, then click Restart.".to_string()
    };
    EncoderNotice {
        body,
        offer_restart: !customized || detection_stalled,
        offer_recommended_settings: customized && !detection_stalled,
    }
}

/// The same on a Mac, which has one video encoder and no driver to update.
fn mac_software_fallback_notice(customized: bool) -> EncoderNotice {
    let body = if customized {
        "The Mac's video encoder could not encode video with the options chosen in Settings, so the picture may lag and the Mac may run hot. Go back to the recommended options first."
    } else {
        "The picture may lag and the Mac may run hot. Click Restart to try the Mac's video encoder again."
    };
    EncoderNotice {
        body: body.to_string(),
        offer_restart: !customized,
        offer_recommended_settings: customized,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct EncoderNotice {
    pub(super) body: String,
    pub(super) offer_restart: bool,
    pub(super) offer_recommended_settings: bool,
}

/// What the home page says after NVIDIA's driver is refused and another
/// device takes over, with Restart when a driver update could help.
fn outdated_nvidia_driver_notice(
    update: NvidiaDriverUpdate,
    using_software_fallback: bool,
) -> EncoderNotice {
    if update == NvidiaDriverUpdate::Unsupported {
        let effect = if using_software_fallback {
            "The processor encodes it instead, so the picture may lag and the PC may run hot."
        } else {
            "Another graphics card encodes it instead, so the picture may lag."
        };
        return EncoderNotice {
            body: format!(
                "The NVIDIA graphics card on this PC is too old to encode video. {effect}"
            ),
            offer_restart: false,
            offer_recommended_settings: false,
        };
    }
    let (effect, fallback) = if using_software_fallback {
        (
            "the picture may lag and the PC may run hot",
            "the processor",
        )
    } else {
        (
            "another graphics card encodes it and the picture may lag",
            "the other graphics card",
        )
    };
    let advice = if update == NvidiaDriverUpdate::Supported {
        "then click Restart.".to_string()
    } else {
        format!("if your graphics card supports it, then click Restart. Older cards keep using {fallback}.")
    };
    let body = format!(
        "The NVIDIA graphics driver on this PC is too old for the graphics card to encode video, so {effect}. Update the NVIDIA driver to version {NVENC_MIN_DRIVER} or newer, {advice}"
    );
    EncoderNotice {
        body,
        offer_restart: true,
        offer_recommended_settings: false,
    }
}

const NVIDIA_DRIVER_TITLE: &str = "Your NVIDIA graphics card isn't encoding video";

/// The notice for an NVIDIA card skipped because its driver is too old
/// while another graphics card (AMD or Intel) encodes instead, so the
/// software fallback notice does not show. Shown only while the pipeline
/// has an AMD or Intel encoder open (`active_encoder`, empty before one
/// opens and after Stop), unless the encoder chosen in Settings that it
/// applied (`encoder_override`, empty for Automatic) is not NVIDIA's.
/// `None` while the software fallback notice shows or when the driver is
/// not outdated.
pub(super) fn nvidia_driver_notice(
    using_software_fallback: bool,
    nvidia_driver_update: Option<NvidiaDriverUpdate>,
    encoder_override: &str,
    active_encoder: &str,
) -> Option<EncoderNotice> {
    let other_card = active_encoder.ends_with("_qsv") || active_encoder.ends_with("_amf");
    let nvidia_or_automatic = encoder_override.is_empty() || encoder_override.ends_with("_nvenc");
    let update = nvidia_driver_update?;
    (!using_software_fallback && nvidia_or_automatic && other_card)
        .then(|| outdated_nvidia_driver_notice(update, false))
}
/// Why Second screen mirrors on Windows 10.
pub(super) const WINDOWS_10_NOTE: &str =
    "Second screen works on some Windows 10 PCs. It didn't start on this one, so the iPad shows your main screen instead.";
/// What works meanwhile, and whom to ask.
const WINDOWS_10_HELP: &str = "Mirror works as usual. Write to us, and we'll help.";
pub(super) const INSTALLER_URL: &str = "https://eternalmonitor.dev/download.html";

/// Debug builds only, for screenshots: `ETERNAL_SIMULATE_PROBLEM` names one
/// problem for the home page to show without it happening.
#[cfg(debug_assertions)]
fn simulate_problem(
    block: &mut Option<CaptureBlock>,
    vdd: &mut VddStatus,
    health: &mut VddTaskHealth,
    problem: &mut Option<VddProblem>,
) {
    let Ok(name) = std::env::var("ETERNAL_SIMULATE_PROBLEM") else {
        return;
    };
    match name.as_str() {
        "secure-desktop" => *block = Some(CaptureBlock::SecureDesktop),
        "display-changing" => *block = Some(CaptureBlock::DisplayChanging),
        "no-display" => *block = Some(CaptureBlock::NoDisplay),
        "unsupported-gpu" => *block = Some(CaptureBlock::UnsupportedOnThisGpu),
        "too-many-capture-apps" => *block = Some(CaptureBlock::TooManyCaptureApps),
        "session-disconnected" => *block = Some(CaptureBlock::SessionDisconnected),
        "graphics-driver-stuck" => *block = Some(CaptureBlock::DriverNotResponding),
        "driver-not-responding" => {
            (*vdd, *health) = (VddStatus::TaskFailed, VddTaskHealth::NotResponding)
        }
        "driver-tasks-missing" => {
            (*vdd, *health) = (VddStatus::TaskFailed, VddTaskHealth::TasksMissing)
        }
        "driver-not-installed" => {
            (*vdd, *problem) = (VddStatus::TaskFailed, Some(VddProblem::NotInstalled))
        }
        "driver-signature" => {
            (*vdd, *problem) = (VddStatus::TaskFailed, Some(VddProblem::SignatureBlocked))
        }
        "driver-error" => {
            (*vdd, *problem) = (
                VddStatus::TaskFailed,
                Some(VddProblem::DriverError(Some(43))),
            )
        }
        "display-did-not-appear" => {
            (*vdd, *problem) = (VddStatus::TaskFailed, Some(VddProblem::NoDisplay))
        }
        "display-not-extended" => {
            (*vdd, *problem) = (VddStatus::Failed, Some(VddProblem::NotExtended))
        }
        _ => {}
    }
}

/// What the second screen notice says and offers.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SecondScreenNotice {
    /// What happened and how to put it right, in full.
    pub body: String,
    pub retry: bool,
    pub installer: bool,
}

impl SecondScreenNotice {
    /// Trying again isn't enough, or needs something done first: the user
    /// has to read the whole of it.
    pub fn must_read(&self, failure: Option<&str>) -> bool {
        !self.retry || self.installer || matches!(failure, Some("panel_lost"))
    }
}

/// The notice for a second screen that could not start, by what the display
/// driver tasks and its device report, and why the start failed (the
/// `second_screen_fallback` reason). `None` unless the second screen failed.
pub(super) fn second_screen_notice(
    status: VddStatus,
    health: VddTaskHealth,
    problem: Option<VddProblem>,
    failure: Option<&str>,
) -> Option<SecondScreenNotice> {
    use VddStatus::{Failed, TaskFailed};
    let notice = |body: &str, retry, installer| {
        Some(SecondScreenNotice {
            body: body.to_string(),
            retry,
            installer,
        })
    };
    match (status, health, problem) {
        // Nothing was tried, and trying again can't help.
        (Failed | TaskFailed, _, _) if failure == Some(crate::capture::second_screen::WINDOWS_10) => {
            notice(
                &format!("{WINDOWS_10_NOTE} {WINDOWS_10_HELP}"),
                false,
                false,
            )
        }
        // A start failed on Windows 10, where it works on some PCs at times,
        // with no more specific cause: any other keeps its own notice below.
        (Failed | TaskFailed, _, _)
            if failure == Some(crate::capture::second_screen::WINDOWS_10_FAILED)
                && crate::capture::second_screen::no_specific_cause(problem, health) =>
        {
            notice(
                &format!("{WINDOWS_10_NOTE} {WINDOWS_10_HELP}"),
                true,
                false,
            )
        }
        // Windows left the device as not extended too, but Extend can't help.
        (Failed, _, _) if failure == Some("panel_lost") => notice(
            "Your laptop's built-in screen turned off when the second screen started, and Windows only turns it back on after a restart. Until then your desktop is on the iPad: save your work there, then restart the PC. On this PC the second screen can turn the built-in screen off again, so the iPad shows your main screen until you click Try again or choose Second screen again.",
            true,
            false,
        ),
        // The same, after the restart that brought the panel back.
        (Failed, _, _) if failure == Some("panel_lost_before") => notice(
            "Second screen is paused on this laptop because it turned off the built-in screen last time. Click Try again to use it.",
            true,
            false,
        ),
        (Failed | TaskFailed, VddTaskHealth::NotResponding, _) => notice(
            "Windows' display driver stopped responding. Restart the PC to use the second screen.",
            false,
            false,
        ),
        (Failed | TaskFailed, VddTaskHealth::TasksMissing, _) => notice(
            "The second screen isn't installed. Download EternalMonitor-Setup.exe and run it again to add it, then click Try again.",
            true,
            true,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::NotInstalled)) => notice(
            "The second screen's display driver isn't installed. Download EternalMonitor-Setup.exe and run it again to reinstall it, then click Try again.",
            true,
            true,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::SignatureBlocked)) => notice(
            "Windows couldn't verify the display driver's signature, so it won't start it (Windows code 52). Run EternalMonitor-Setup.exe again while connected to the internet to reinstall the driver, then click Try again. You don't need to turn off Secure Boot or Memory Integrity.",
            true,
            true,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::DriverError(code))) => {
            let code = code.map_or(String::new(), |code| format!(" (Windows code {code})"));
            notice(
                &format!("The second screen's display driver stopped with an error{code}. Restart the PC, then run EternalMonitor-Setup.exe again to repair it."),
                true,
                true,
            )
        }
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::NoDisplay)) => notice(
            "The display driver is running, but Windows didn't add the second screen. Click Try again. If it keeps happening, restart the PC.",
            true,
            false,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::NotExtended)) => notice(
            "Windows added the second screen but kept your desktop off it. Click Try again, and while the second screen turns on, press Windows key + P and choose Extend, or choose Extend these displays in Settings > System > Display. EternalMonitor waits 30 seconds, and Windows remembers the choice.",
            true,
            false,
        ),
        (TaskFailed, VddTaskHealth::Ok, None) => notice(
            "Part of the EternalMonitor install is missing or blocked. Download EternalMonitor-Setup.exe and run it again to repair it, then click Try again.",
            true,
            true,
        ),
        // Nothing was tried: the update manifest names this PC's hardware.
        (Failed, VddTaskHealth::Ok, None) if failure == Some("hardware_rule") => notice(
            "On PCs like this one the second screen often doesn't start, so the iPad shows your main screen instead. Click Try again to use the second screen.",
            true,
            false,
        ),
        // It attached, so it was not late: it showed no picture.
        (Failed, VddTaskHealth::Ok, None)
            if matches!(failure, Some("no_frames" | "duplication_failed")) =>
        {
            notice(
                "Windows added the second screen, but EternalMonitor couldn't get a picture from it, so the iPad shows your main screen instead. Click Try again. If it keeps happening, restart the PC.",
                true,
                false,
            )
        }
        (Failed, VddTaskHealth::Ok, None) => notice(
            "Windows didn't add the second screen in time. Click Try again. If it keeps happening, run EternalMonitor-Setup.exe again to repair the display driver.",
            true,
            false,
        ),
        _ => None,
    }
}

/// The same on a Mac, which has no driver to repair.
#[cfg(target_os = "macos")]
fn mac_second_screen_notice(status: &SecondScreenStatus) -> Option<SecondScreenNotice> {
    let (body, retry) = match status {
        SecondScreenStatus::NotCapturable(_) => (
            tr("macOS doesn't share the new screen yet. EternalMonitor keeps trying and switches to it by itself."),
            false,
        ),
        SecondScreenStatus::Unavailable(_) => (
            tr("macOS couldn't add the second screen. If it keeps happening, restart the Mac."),
            true,
        ),
        SecondScreenStatus::Off
        | SecondScreenStatus::Waiting
        | SecondScreenStatus::Active(_)
        | SecondScreenStatus::Retrying(_) => {
            return None
        }
    };
    Some(SecondScreenNotice {
        body: body.into(),
        retry,
        installer: false,
    })
}

/// Say that the host tries the second screen again by itself, after a
/// failure it remembers for this PC.
pub(super) fn add_later_retry(notice: &mut SecondScreenNotice, retries_later: bool) {
    if retries_later && notice.retry {
        notice
            .body
            .push_str(" EternalMonitor also tries again by itself later.");
    }
}

/// What the notice says when Windows won't share the screen from the card
/// EternalMonitor runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GpuNotice {
    /// The card could not be found: the general Windows Settings steps.
    Plain,
    /// One click moves EternalMonitor onto the screen's card.
    Switch {
        gpu: String,
        app_gpu: String,
        preference: crate::gpu_preference::Preference,
    },
    /// No preference certainly selects the card: how to pick it by hand.
    Choose { gpu: String },
    /// EternalMonitor switched and Windows still refuses: another app picks
    /// the card. Offered instead of the switch, so the app never reopens
    /// in a loop.
    Overridden {
        gpu: String,
        app_gpu: Option<String>,
    },
}

pub(super) fn gpu_notice(
    diagnosis: Option<&crate::gpu_preference::Diagnosis>,
    record: Option<&crate::gpu_preference::SwitchRecord>,
) -> GpuNotice {
    if let Some(record) = record.filter(|record| record.failed) {
        return GpuNotice::Overridden {
            gpu: record.gpu.clone(),
            app_gpu: diagnosis.map(|d| d.app_gpu.clone()),
        };
    }
    match diagnosis {
        Some(d) => match d.preference {
            Some(preference) => GpuNotice::Switch {
                gpu: d.screen_gpu.clone(),
                app_gpu: d.app_gpu.clone(),
                preference,
            },
            // Already on that card: switching can't help.
            None if d.screen_gpu == d.app_gpu => GpuNotice::Plain,
            None => GpuNotice::Choose {
                gpu: d.screen_gpu.clone(),
            },
        },
        None => GpuNotice::Plain,
    }
}

pub(super) fn gpu_switch_button(gpu: &str) -> String {
    format!(
        "Use the {}",
        super::page_troubleshooting::short_gpu_name(gpu)
    )
}

/// Room for a button with `label` in a banner.
fn button_width(label: &str) -> f32 {
    (label.chars().count() as f32 * 7.5 + 40.0).clamp(140.0, 320.0)
}

pub(super) fn gpu_switch_body(gpu: &str, app_gpu: &str) -> String {
    format!(
        "Your screen is connected to the {gpu}, but EternalMonitor is running on the {app_gpu}. Click the button and EternalMonitor restarts on the right card. You can change this later in Settings > Troubleshooting."
    )
}

/// A graphics card setting that couldn't be saved: nothing else changed.
pub(super) fn gpu_error_text(error: &str) -> String {
    if error == crate::gpu_preference::SETTINGS_NOT_SAVED {
        return error.into();
    }
    format!("Couldn't save the graphics card setting ({error}). Nothing was changed.")
}

pub(super) fn gpu_choice_body(gpu: &str) -> String {
    format!(
        "Your screen is connected to the {gpu}. Open Windows Settings > System > Display > Graphics, choose EternalMonitor, and pick the {gpu}. Then quit EternalMonitor and open it again."
    )
}

pub(super) const GPU_OVERRIDDEN_TITLE: &str =
    "Another app is choosing EternalMonitor's graphics card";

/// After a switch that did not help. `app_gpu` is the card EternalMonitor
/// still runs on, which says whose control app is in the way.
pub(super) fn gpu_overridden_body(gpu: &str, app_gpu: Option<&str>) -> String {
    let nvidia = |name: &str| name.to_ascii_uppercase().contains("NVIDIA");
    let setting = if nvidia(gpu) {
        "\"High-performance NVIDIA processor\""
    } else {
        "\"Let Windows decide\" (or \"Auto-select\") or \"Integrated graphics\""
    };
    let other_is_nvidia = nvidia(gpu) || app_gpu.is_none_or(nvidia);
    if other_is_nvidia {
        format!(
            "Your screen is connected to the {gpu}, but the NVIDIA app or NVIDIA Control Panel probably keeps EternalMonitor on another card. Open it, find EternalMonitor in the program settings, and set its graphics processor to {setting}. Then click Restart EternalMonitor."
        )
    } else {
        format!(
            "Your screen is connected to the {gpu}, but your graphics card's own app (such as AMD Software) probably keeps EternalMonitor on another card. Set EternalMonitor there to use the {gpu}, then click Restart EternalMonitor."
        )
    }
}

/// The notice while Windows keeps the screen from EternalMonitor. It goes
/// away when the picture comes back or the stream stops.
pub(super) fn capture_block_notice(
    block: Option<CaptureBlock>,
    running: bool,
) -> Option<(Icon, &'static str, &'static str)> {
    if !running {
        return None;
    }
    Some(match block? {
        CaptureBlock::SecureDesktop => (
            Icon::Lock,
            "Your PC is showing the lock screen or a permission prompt",
            "The iPad keeps the last picture. Your desktop comes back on the iPad when you unlock the PC or answer the prompt.",
        ),
        CaptureBlock::DisplayChanging => (
            Icon::Display,
            "Windows is changing the display",
            "This happens when the resolution changes or a full-screen game or app starts. The picture comes back by itself when it's done.",
        ),
        CaptureBlock::NoDisplay => (
            Icon::Display,
            "No display is on",
            "Open the laptop lid or turn a display on, and the picture comes back by itself. To keep streaming with the lid closed, choose Second screen.",
        ),
        CaptureBlock::UnsupportedOnThisGpu => (
            Icon::Display,
            "Windows won't share this screen from the graphics card EternalMonitor uses",
            "Open Settings > System > Display > Graphics, choose EternalMonitor, and pick the graphics card your screen is connected to (on a laptop, usually Power saving). Then quit EternalMonitor and open it again. Windows applies this choice only when the app opens.",
        ),
        CaptureBlock::TooManyCaptureApps => (
            Icon::Warning,
            "Another app is recording or sharing your screen",
            "Windows lets only a few apps do this at once. Close the screen recorder or meeting app, and the picture comes back by itself.",
        ),
        CaptureBlock::SessionDisconnected => (
            Icon::Lock,
            "This Windows session is disconnected",
            "This happens when Remote Desktop disconnects. Sign in at the PC itself to stream again.",
        ),
        CaptureBlock::DriverNotResponding => (
            Icon::Warning,
            "The graphics driver isn't responding",
            "The iPad keeps the last picture, and EternalMonitor waits for the driver. The picture comes back by itself when it responds. If it doesn't, restart the PC.",
        ),
        // The home page says it, with its button.
        #[cfg(target_os = "macos")]
        CaptureBlock::ScreenRecordingDenied => return None,
    })
}

/// How long macOS may change the display before the window offers a way on.
#[cfg(target_os = "macos")]
const LONG_CHANGE: std::time::Duration = std::time::Duration::from_secs(60);

/// The same on a Mac, for what macOS does. Each goes away by itself, except
/// that a change of the display that takes `long` may not.
#[cfg(target_os = "macos")]
pub(super) fn mac_capture_block_notice(
    block: Option<CaptureBlock>,
    long: bool,
    running: bool,
) -> Option<(Icon, &'static str, &'static str, Action)> {
    if !running {
        return None;
    }
    Some(match block? {
        CaptureBlock::SecureDesktop => (
            Icon::Lock,
            tr("This Mac is locked"),
            tr("The picture comes back by itself when you unlock it or switch back to your account."),
            Action::None,
        ),
        CaptureBlock::NoDisplay => (
            Icon::Display,
            tr("The display is asleep"),
            tr("The picture comes back by itself when you wake this Mac or turn a display on."),
            Action::None,
        ),
        CaptureBlock::DisplayChanging if long => (
            Icon::Display,
            tr("macOS is changing the display"),
            tr("This is taking longer than usual. If the picture doesn't come back, open EternalMonitor again."),
            Action::Reopen,
        ),
        CaptureBlock::DisplayChanging => (
            Icon::Display,
            tr("macOS is changing the display"),
            tr("The picture comes back by itself when it's done."),
            Action::None,
        ),
        // The home page asks for a missing permission, and the rest is
        // Windows' own.
        _ => return None,
    })
}

/// Opens Apple Devices when it is installed, otherwise links to its Store page.
pub(super) fn apple_devices_action(ui: &mut Ui, installed: bool) {
    if installed {
        if widgets::button(ui, Tone::Primary, None, tr("Open Apple Devices")).clicked() {
            crate::transport::apple_usb::open_apple_devices();
        }
    } else {
        widgets::link(
            ui,
            tr("Get Apple Devices"),
            crate::transport::apple_usb::APPLE_DEVICES_STORE_URL,
        );
    }
}

/// What to say about an iPad on the cable that Windows cannot reach
/// because Apple Devices is not running or not installed. A session streaming
/// over USB proves the cable works, so it silences the notice.
pub(super) fn usb_cable_notice(
    reachable: bool,
    cabled: usize,
    installed: bool,
    streaming_over_usb: bool,
) -> Option<(&'static str, &'static str)> {
    if reachable || cabled == 0 || streaming_over_usb {
        return None;
    }
    Some(if installed {
        (
            tr("Open Apple Devices to use the cable"),
            tr("Windows reaches an iPad by cable through it. You can keep it minimized."),
        )
    } else {
        (
            tr("Your cable needs one free app"),
            tr("Windows reaches an iPad by cable through Apple Devices, from Apple."),
        )
    })
}

/// "Fix it" on the firewall notice: for this exe's own Block rule, which
/// the fix removes, not for "Blocks all incoming connections", which only
/// the user's switch in Windows Security turns off.
pub(super) fn firewall_fix_offered(report: Option<&crate::firewall::Report>) -> bool {
    matches!(
        report.and_then(crate::firewall::Report::certain_block),
        Some(crate::firewall::CertainBlock::Rule { .. })
    )
}

/// Runs the fix; it asks Windows for administrator rights once.
pub(super) fn firewall_fix_action(ui: &mut Ui, progress: crate::firewall_fix::Progress, port: u16) {
    let running = progress == crate::firewall_fix::Progress::Running;
    let clicked = ui
        .add_enabled_ui(!running, |ui| {
            widgets::button(ui, Tone::Primary, None, tr("Fix it"))
        })
        .inner
        .clicked();
    if clicked {
        crate::firewall_fix::start_for(port);
    }
}

/// The title of the banner for a firewall fix that didn't work.
pub(super) const FIREWALL_FIX_FAILED_TITLE: &str = "EternalMonitor couldn't fix Windows Firewall";

/// The error to show for the last fix, until dismissed: a failure only.
/// A fix that worked, or a No to the Windows prompt, shows nothing.
pub(super) fn firewall_fix_failure(
    progress: crate::firewall_fix::Progress,
) -> Option<&'static str> {
    match progress {
        crate::firewall_fix::Progress::Done(crate::firewall_fix::Outcome::Failed(error)) => {
            Some(error)
        }
        _ => None,
    }
}

/// What to say while Windows Firewall keeps iPads out: only for a block
/// certain on the network an iPad would use that Setup or one switch removes
/// (see [`crate::firewall::Report::certain_block`]). `cable_works`: Windows
/// can reach an iPad on a cable.
pub(super) fn firewall_notice(
    report: Option<&crate::firewall::Report>,
    cable_works: bool,
) -> Option<(&'static str, &'static str)> {
    use crate::firewall::CertainBlock;
    let body = match (report?.certain_block()?, cable_works) {
        (CertainBlock::Rule { .. }, true) => {
            tr("Windows Firewall is blocking EternalMonitor. A cable still works.")
        }
        (CertainBlock::Rule { .. }, false) => tr("Windows Firewall is blocking EternalMonitor."),
        (CertainBlock::AllIncoming(_), true) => tr(
            "Windows blocks all incoming connections. Turn that off under Firewall & network protection, or use a cable.",
        ),
        (CertainBlock::AllIncoming(_), false) => tr(
            "Windows blocks all incoming connections. Turn that off under Firewall & network protection.",
        ),
    };
    Some((tr("Your iPad can't reach this PC"), body))
}
