//! The notices at the top of the home page, and the words for what can go
//! wrong with the picture, the second screen and the connection.

use std::time::Instant;

use eframe::egui::{self, RichText, Ui};

#[cfg(target_os = "macos")]
use super::connection_check::{action_label, Action};
use super::home::Stage;
use super::icons::Icon;
use super::store_code::Store;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, Platform, StatsSnapshot, ENCODER_AUTO_LABEL};
use crate::capture::recovery::CaptureBlock;
use crate::control::VddStatus;
use crate::encoder::{NvidiaDriverUpdate, NVENC_MIN_DRIVER};
use crate::i18n::{self, join, tr, trf, Lang};
use crate::pairing::NewPairing;
use crate::transport::v3::Paired;
use crate::vdd::VddTaskHealth;
use crate::vdd_device::VddProblem;
#[cfg(target_os = "macos")]
use crate::virtual_display::SecondScreenStatus;

/// `names` in one line, each once, with how many there are of it.
fn counted(names: &[&str]) -> String {
    let mut each: Vec<(&str, usize)> = Vec::new();
    for name in names {
        match each.iter_mut().find(|(known, _)| known == name) {
            Some((_, count)) => *count += 1,
            None => each.push((name, 1)),
        }
    }
    let each = each.iter().map(|(name, count)| match count {
        1 => (*name).to_owned(),
        _ => format!("{name} ({count})"),
    });
    each.collect::<Vec<_>>().join(match i18n::active() {
        Lang::ZhHans | Lang::Ja => "、",
        Lang::Ar => "، ",
        _ => ", ",
    })
}

impl AnalyzerApp {
    /// Every device that paired since the window last heard of it, with a way
    /// to turn it out again: one by itself, several in one notice.
    fn paired_notices(&mut self, ui: &mut Ui) {
        let news = self.control.shared.pairing.lock().news().to_vec();
        match news.as_slice() {
            [] => self.pairings_open = false,
            [new] => {
                self.pairings_open = false;
                self.paired_notice(ui, new);
            }
            several => self.several_paired_notice(ui, several),
        }
    }

    fn paired_notice(&mut self, ui: &mut Ui, new: &NewPairing) {
        let asks = self.removing.as_ref() == Some(new);
        let (title, body) = if asks {
            self.remove_question(new)
        } else {
            (
                self.paired_with(new),
                tr("Not yours? Remove it.").to_owned(),
            )
        };
        let other = if asks { tr("Cancel") } else { tr("Dismiss") };
        let width = widgets::buttons_width(ui, &[tr("Remove"), other]);
        let (mut remove, mut leave) = (false, false);
        ui.push_id((&new.name, new.slot, asks), |ui| {
            widgets::banner(ui, ACCENT, Icon::Tablet, &title, &body, width, |ui| {
                if asks {
                    let answer = widgets::remove_or_cancel(ui);
                    (remove, leave) = (answer == Some(true), answer == Some(false));
                } else {
                    leave = widgets::button(ui, Tone::Secondary, None, other).clicked();
                    ui.add_space(8.0);
                    remove = widgets::button(ui, Tone::Ghost, None, tr("Remove")).clicked();
                }
            });
        });
        ui.add_space(GAP - 10.0);
        match (asks, remove, leave) {
            (false, true, _) => self.removing = Some(new.clone()),
            (false, _, true) => self.control.shared.pairing.lock().seen(new),
            (true, true, _) => {
                self.removing = None;
                self.remove_ipad(new);
            }
            (true, _, true) => self.removing = None,
            _ => {}
        }
    }

    /// How many, and which. Each is removed by itself, in its own row, which
    /// asks first.
    fn several_paired_notice(&mut self, ui: &mut Ui, several: &[NewPairing]) {
        // The newest first.
        let names: Vec<_> = several
            .iter()
            .rev()
            .map(|new| self.shown_name(new))
            .collect();
        draw_names(ui.ctx(), &names);
        // A question that was open stays open when another device pairs.
        self.pairings_open |= (self.removing.as_ref()).is_some_and(|new| several.contains(new));
        let open = self.pairings_open;
        let number = several.len().to_string();
        let title = trf("{number} devices were paired", &[("number", &number)]);
        let body = if open {
            tr("Not yours? Remove it.").to_owned()
        } else {
            trf(
                "{devices}. Not all yours? Show them and remove the one that isn't.",
                &[("devices", &i18n::name_in_text(&counted(&names)))],
            )
        };
        let (show, dismiss) = (tr("Show"), tr("Dismiss"));
        let width = match open {
            true => widgets::button_width(ui, None, dismiss),
            false => widgets::buttons_width(ui, &[show, dismiss]),
        };
        let (mut shows, mut leaves) = (false, false);
        let buttons = |ui: &mut Ui| {
            let leave = widgets::button(ui, Tone::Secondary, None, dismiss);
            leaves = leave.clicked();
            if !open {
                ui.add_space(8.0);
                let button = widgets::button(ui, Tone::Ghost, None, show);
                shows = button.clicked();
                if shows && button.has_focus() {
                    // Its button goes.
                    leave.request_focus();
                }
            }
        };
        let rows = |ui: &mut Ui| {
            widgets::fold(ui, "pairings", open, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(14.0);
                let paired = crate::transport::v3::paired(&self.control.shared);
                let paired = paired.and_then(Result::ok).unwrap_or_default();
                for new in several.iter().rev() {
                    let is_it = |device: &Paired| device.connected && new.slot == Some(device.slot);
                    widgets::rule(ui);
                    // Under the title, which has a picture before it.
                    let inset = egui::Margin {
                        left: 26,
                        ..Default::default()
                    };
                    egui::Frame::new().inner_margin(inset).show(ui, |ui| {
                        self.pairing_row(ui, new, paired.iter().any(is_it));
                    });
                }
            });
        };
        let (icon, id) = (Icon::Tablet, "several paired");
        widgets::banner_of(ui, id, icon, &title, &body, width, buttons, rows);
        ui.add_space(GAP - 10.0);
        self.pairings_open |= shows;
        if leaves {
            // Those that were shown. One that paired meanwhile has its own.
            let mut pairing = self.control.shared.pairing.lock();
            several.iter().for_each(|new| pairing.seen(new));
            drop(pairing);
            self.removing = None;
            self.pairings_open = false;
        }
    }

    /// What to call a device in a list, also one that gave no name.
    pub(super) fn shown_name<'a>(&self, device: &'a NewPairing) -> &'a str {
        match device.name.as_str() {
            "" if self.goes_with_iphones => "iPhone / iPad",
            "" => "iPad",
            name => name,
        }
    }

    /// Once, when the last day for iPads without a private connection is over.
    fn older_ipads_notice(&mut self, ui: &mut Ui) {
        {
            let ipads = &self.control.shared.pairing.lock().ipads;
            if !ipads.last_day_came() || ipads.wants_in(crate::ipads::now_s()).is_some() {
                return;
            }
        }
        let dismiss = tr("Dismiss");
        let width = widgets::button_width(ui, None, dismiss);
        let mut seen = false;
        widgets::banner(
            ui,
            ACCENT,
            Icon::Tablet,
            tr("Older iPad apps can't connect any more"),
            tr("Update EternalMonitor on the iPad, then it connects. Settings can let older apps in for 30 more days."),
            width,
            |ui| seen = widgets::button(ui, Tone::Secondary, None, dismiss).clicked(),
        );
        ui.add_space(GAP - 10.0);
        if seen {
            self.control.shared.pairing.lock().ipads.last_day_seen();
        }
    }

    /// An iPad whose app is from before the private connection was turned
    /// away, and its App Store may have nothing newer. A PC can let it in for
    /// a while, with a click here. Mac and Linux require private connections.
    pub(super) fn older_ipad_card(&mut self, ui: &mut Ui, stage: &Stage) {
        if *stage != Stage::Waiting {
            // It is back, or another one is here.
            self.older_let_in = None;
            return;
        }
        if !self.control.shared.pairing.lock().ipads.takes_older() {
            // Settings has turned them away again.
            self.older_let_in = None;
        }
        let ok = tr("OK");
        if let Some(knock) = self.older_let_in {
            let mut seen = false;
            widgets::banner(
                ui,
                ACCENT,
                Icon::Tablet,
                match knock.ipad {
                    true => tr("Older iPad apps can connect for 30 days"),
                    false => tr("Older app versions can connect for 30 days"),
                },
                match knock.ipad {
                    true => tr("Now connect again on the iPad."),
                    false => tr("Now connect again on that device."),
                },
                widgets::button_width(ui, None, ok),
                |ui| seen = widgets::button(ui, Tone::Secondary, None, ok).clicked(),
            );
            ui.add_space(GAP - 10.0);
            if seen {
                self.older_let_in = None;
            }
            return;
        }
        let now_s = crate::ipads::now_s();
        let wants_in = self.control.shared.pairing.lock().ipads.wants_in(now_s);
        let Some(knock) = wants_in else {
            return;
        };
        let can_let_in = self.platform == Platform::Windows;
        let title = match can_let_in && knock.ipad {
            true => tr("An iPad with an older app wants to connect"),
            false => tr("A device with an older app wants to connect"),
        };
        // What letting it in means is said before the click.
        let body = match (self.platform, self.build) {
            (Platform::Linux, _) => tr("Update the app on your iPhone or iPad to connect"),
            (Platform::Windows, Store::AppStore) => tr(
                "You can let older apps in for 30 days, but that isn't private. The new app is.",
            ),
            (Platform::Windows, Store::Beta) => tr(
                "You can let older apps in for 30 days, but that isn't private. The Beta app is.",
            ),
            (Platform::Mac, Store::AppStore) => tr(
                "This Mac only takes the private connection. Update EternalMonitor on that device.",
            ),
            (Platform::Mac, Store::Beta) => tr(
                "This Mac only takes the private connection. The Beta app on that device has it.",
            ),
        };
        let (get, page) = match self.build {
            Store::AppStore => (tr("Get the app"), self.build.link()),
            Store::Beta => (tr("Get the Beta app"), self.build.website()),
        };
        let (let_in, not_now) = (tr("Let it connect"), tr("Not now"));
        let labels = [not_now, get, let_in];
        let labels = &labels[..if can_let_in { 3 } else { 2 }];
        let width = widgets::buttons_width(ui, labels);
        let mut clicked = None;
        widgets::banner(ui, ACCENT, Icon::Tablet, title, body, width, |ui| {
            for &label in labels.iter().rev() {
                let tone = match label {
                    _ if label == not_now => Tone::Ghost,
                    _ if Some(&label) == labels.last() => Tone::Primary,
                    _ => Tone::Secondary,
                };
                if widgets::button(ui, tone, None, label).clicked() {
                    clicked = Some(label);
                }
                ui.add_space(8.0);
            }
        });
        ui.add_space(GAP - 10.0);
        match clicked {
            Some(label) if label == let_in => {
                crate::transport::v3::take_older(&self.control.shared, true);
                self.older_let_in = Some(knock);
            }
            Some(label) if label == get => ui.ctx().open_url(egui::OpenUrl::new_tab(page)),
            Some(_) => self.control.shared.pairing.lock().ipads.not_now(now_s),
            None => {}
        }
    }

    /// Another device wants to connect while one is, and its app says that the
    /// code is shown here.
    pub(super) fn another_card(&mut self, ui: &mut Ui, stage: &Stage) {
        let shared = &self.control.shared;
        let session = shared.session.lock().session_id();
        let Some(session) = session.filter(|_| *stage == Stage::Live) else {
            return;
        };
        let now_s = crate::ipads::now_s();
        if !shared.pairing.lock().ipads.is_asked_beside(session, now_s) {
            return;
        }
        let title = tr("Another iPad wants to connect");
        let body = tr("Only one can be connected at a time. If you disconnect this one, its picture stops and the code for the other one shows here.");
        let (disconnect, not_now) = (tr("Disconnect"), tr("Not now"));
        let width = widgets::buttons_width(ui, &[not_now, disconnect]);
        let (mut leave, mut no) = (false, false);
        widgets::banner(ui, ACCENT, Icon::Tablet, title, body, width, |ui| {
            leave = widgets::button(ui, Tone::Secondary, None, disconnect).clicked();
            ui.add_space(8.0);
            no = widgets::button(ui, Tone::Ghost, None, not_now).clicked();
        });
        ui.add_space(GAP - 10.0);
        if leave {
            shared.session.lock().make_room(Instant::now());
            shared.disconnect_ipad();
        } else if no {
            shared.pairing.lock().ipads.not_beside(now_s);
            self.back_to_what_was_open();
        }
    }

    /// Another program holds settings.json, or the user may not read it: the
    /// app runs with its defaults, and nothing changed in it is kept.
    fn settings_left_alone_notice(&mut self, ui: &mut Ui) {
        if !crate::settings::left_alone() {
            return;
        }
        let restart = tr("Restart EternalMonitor");
        let width = widgets::button_width(ui, Some(Icon::Refresh), restart);
        let mut clicked = false;
        widgets::banner(
            ui,
            WARNING,
            Icon::Warning,
            tr("Settings"),
            tr("EternalMonitor can't read its settings file, so it didn't change it."),
            width,
            |ui| {
                let icon = Some(Icon::Refresh);
                clicked = widgets::button(ui, Tone::Secondary, icon, restart).clicked();
            },
        );
        ui.add_space(GAP - 10.0);
        if clicked {
            self.restart_now(crate::relaunch::Reason::Plain);
        }
    }

    /// Restart and fault notices, most urgent first. What keeps an iPad from
    /// connecting has its place on the home page itself (see `home.rs`).
    pub(super) fn notices(&mut self, ui: &mut Ui, snap: &StatsSnapshot) {
        self.settings_left_alone_notice(ui);
        let progress = crate::firewall_fix::progress();
        // Its own banner, whatever the firewall reads now: a fix that went
        // part of the way can leave no notice to show the failure in.
        if let Some(error) = firewall_fix_failure(progress) {
            widgets::banner(
                ui,
                WARNING,
                Icon::Warning,
                tr(FIREWALL_FIX_FAILED_TITLE),
                tr(error),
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
        self.cable_notice(ui, snap);
        self.paired_notices(ui);
        self.older_ipads_notice(ui);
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
                // A Linux build can lack GPU codec support even with a current
                // driver. Never recommend the Windows driver or its version.
                Platform::Linux if !customized => EncoderNotice {
                    body: tr("The processor encodes it instead, so the picture may lag and the PC may run hot.").into(),
                    offer_restart: true,
                    offer_recommended_settings: false,
                },
                Platform::Linux => software_fallback_notice(true, None, false, &[]),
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
            let recommended = tr("Use recommended settings");
            let width = if notice.offer_recommended_settings {
                widgets::button_width(ui, None, recommended)
            } else if notice.offer_restart {
                widgets::button_width(ui, Some(Icon::Refresh), tr("Restart"))
            } else {
                0.0
            };
            widgets::banner(
                ui,
                WARNING,
                Icon::Warning,
                tr(SOFTWARE_FALLBACK_TITLE),
                &notice.body,
                width,
                |ui| {
                    if notice.offer_recommended_settings {
                        reset = widgets::button(ui, Tone::Primary, None, recommended).clicked();
                    } else if notice.offer_restart {
                        restart = widgets::button(
                            ui,
                            Tone::Secondary,
                            Some(Icon::Refresh),
                            tr("Restart"),
                        )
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
            let width = widgets::button_width(ui, Some(Icon::Refresh), tr("Restart"));
            widgets::banner(
                ui,
                WARNING,
                Icon::Warning,
                tr(NVIDIA_DRIVER_TITLE),
                &notice.body,
                if notice.offer_restart { width } else { 0.0 },
                |ui| {
                    if notice.offer_restart {
                        restart = widgets::button(
                            ui,
                            Tone::Secondary,
                            Some(Icon::Refresh),
                            tr("Restart"),
                        )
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
            let width = action_label(action)
                .map_or(0.0, |label| widgets::button_width(ui, None, tr(label)));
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
        #[cfg(target_os = "linux")]
        if let Some(linux) = &self.control.shared.linux {
            return linux.problem.lock().clone().map(|body| SecondScreenNotice {
                body,
                retry: true,
                installer: false,
            });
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
                let width = widgets::button_width(ui, None, &label);
                widgets::banner(
                    ui,
                    WARNING,
                    icon,
                    title,
                    &gpu_switch_body(&gpu, &app_gpu),
                    width,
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
                let actions_width = widgets::button_width(ui, None, tr("Undo the change"))
                    + widgets::button_width(ui, Some(Icon::Refresh), tr("Restart EternalMonitor"))
                    + 8.0;
                widgets::banner(
                    ui,
                    WARNING,
                    Icon::Warning,
                    tr(GPU_OVERRIDDEN_TITLE),
                    &gpu_overridden_body(&gpu, app_gpu.as_deref()),
                    actions_width,
                    |ui| {
                        undo = widgets::button(ui, Tone::Secondary, None, tr("Undo the change"))
                            .clicked();
                        ui.add_space(8.0);
                        restart = widgets::button(
                            ui,
                            Tone::Primary,
                            Some(Icon::Refresh),
                            tr("Restart EternalMonitor"),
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
            widgets::wrapped(ui, &gpu_error_text(error), |text| {
                RichText::new(text).size(SMALL).color(DANGER)
            });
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
        widgets::wrapped(ui, refused_by.refusal(), |text| {
            RichText::new(text).size(SMALL).color(WARNING)
        });
    }

    /// "Restart EternalMonitor" on every page: while the new copy starts,
    /// and, when it never said it runs, why this window stays, with Quit.
    pub(super) fn restart_banner(&mut self, ui: &mut Ui) {
        if self.restart.busy() {
            widgets::banner(
                ui,
                ACCENT,
                Icon::Refresh,
                tr("Restarting EternalMonitor"),
                tr("EternalMonitor opens again in a moment."),
                0.0,
                |_| {},
            );
            return;
        }
        let Some(reason) = self.restart.failed() else {
            return;
        };
        let mut quit = false;
        let label = tr("Quit EternalMonitor");
        let width = widgets::button_width(ui, None, label);
        widgets::banner(
            ui,
            DANGER,
            Icon::Warning,
            tr(crate::relaunch::RESTART_FAILED_TITLE),
            &crate::relaunch::restart_failed_body(reason),
            width,
            |ui| {
                quit = widgets::button(ui, Tone::Primary, None, label).clicked();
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
        let label = tr("Restart now");
        let width = widgets::button_width(ui, None, label);
        widgets::banner(
            ui,
            ACCENT,
            Icon::Refresh,
            tr("Restart the stream to use your changes"),
            tr("Your iPad reconnects by itself."),
            width,
            |ui| {
                restart = widgets::button(ui, Tone::Primary, None, label).clicked();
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

/// Explain the CPU fallback. A driver that stalled at startup, or an NVIDIA
/// driver found too old, is the reason whatever the settings are: going back
/// to the recommended ones can't help with either.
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
        tr("The graphics driver did not respond when EternalMonitor started, so the processor encodes the video for now. The picture may lag and the PC may run hot. Click Restart to try the graphics card again.").to_string()
    } else if let Some(update) = nvidia_driver_update {
        return outdated_nvidia_driver_notice(update, true);
    } else if customized {
        tr("The graphics card could not encode video with the options chosen in Settings, so the picture may lag and the PC may run hot. Go back to the recommended options first.").to_string()
    } else if amd && intel {
        tr("The AMD and Intel graphics drivers on this PC could not start video encoding on the graphics cards, so the picture may lag and the PC may run hot. Update the AMD and Intel graphics drivers, then click Restart.").to_string()
    } else if amd || intel {
        let vendor = if amd { "AMD" } else { "Intel" };
        trf(
            "The {vendor} graphics driver on this PC could not start video encoding on the graphics card, so the picture may lag and the PC may run hot. Update the {vendor} graphics driver, then click Restart.",
            &[("vendor", vendor)],
        )
    } else {
        tr("The picture may lag and the PC may run hot. Update your graphics driver from NVIDIA, AMD or Intel, then click Restart.").to_string()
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
        tr("The Mac's video encoder could not encode video with the options chosen in Settings, so the picture may lag and the Mac may run hot. Go back to the recommended options first.")
    } else {
        tr("The picture may lag and the Mac may run hot. Click Restart to try the Mac's video encoder again.")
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
            tr("The processor encodes it instead, so the picture may lag and the PC may run hot.")
        } else {
            tr("Another graphics card encodes it instead, so the picture may lag.")
        };
        return EncoderNotice {
            body: join(&[
                tr("The NVIDIA graphics card on this PC is too old to encode video."),
                effect,
            ]),
            offer_restart: false,
            offer_recommended_settings: false,
        };
    }
    let (effect, older) = if using_software_fallback {
        (
            tr("The NVIDIA graphics driver on this PC is too old for the graphics card to encode video, so the picture may lag and the PC may run hot."),
            tr("Older cards keep using the processor."),
        )
    } else {
        (
            tr("The NVIDIA graphics driver on this PC is too old for the graphics card to encode video, so another graphics card encodes it and the picture may lag."),
            tr("Older cards keep using the other graphics card."),
        )
    };
    let version = [("version", NVENC_MIN_DRIVER)];
    let body = if update == NvidiaDriverUpdate::Supported {
        let advice = trf(
            "Update the NVIDIA driver to version {version} or newer, then click Restart.",
            &version,
        );
        join(&[effect, &advice])
    } else {
        let advice = trf(
            "Update the NVIDIA driver to version {version} or newer if your graphics card supports it, then click Restart.",
            &version,
        );
        join(&[effect, &advice, older])
    };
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
/// opens and after Stop). Not when that is the maker chosen in Settings
/// (`encoder_override`, empty for Automatic): the choice works, and NVIDIA's
/// failure is from before it.
pub(super) fn nvidia_driver_notice(
    using_software_fallback: bool,
    nvidia_driver_update: Option<NvidiaDriverUpdate>,
    encoder_override: &str,
    active_encoder: &str,
) -> Option<EncoderNotice> {
    let maker = |encoder: &str| encoder.rsplit('_').next().unwrap_or_default().to_string();
    let other_card = matches!(maker(active_encoder).as_str(), "qsv" | "amf");
    let as_chosen = maker(encoder_override) == maker(active_encoder);
    let update = nvidia_driver_update?;
    (!using_software_fallback && other_card && !as_chosen)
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
                &join(&[tr(WINDOWS_10_NOTE), tr(WINDOWS_10_HELP)]),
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
                &join(&[tr(WINDOWS_10_NOTE), tr(WINDOWS_10_HELP)]),
                true,
                false,
            )
        }
        // Windows left the device as not extended too, but Extend can't help.
        (Failed, _, _) if failure == Some("panel_lost") => notice(
            tr("Your laptop's built-in screen turned off when the second screen started, and Windows only turns it back on after a restart. Until then your desktop is on the iPad: save your work there, then restart the PC. On this PC the second screen can turn the built-in screen off again, so the iPad shows your main screen until you click Try again or choose Second screen again."),
            true,
            false,
        ),
        // The same, after the restart that brought the panel back.
        (Failed, _, _) if failure == Some("panel_lost_before") => notice(
            tr("Second screen is paused on this laptop because it turned off the built-in screen last time. Click Try again to use it."),
            true,
            false,
        ),
        (Failed | TaskFailed, VddTaskHealth::NotResponding, _) => notice(
            tr("Windows' display driver stopped responding. Restart the PC to use the second screen."),
            false,
            false,
        ),
        (Failed | TaskFailed, VddTaskHealth::TasksMissing, _) => notice(
            tr("The second screen isn't installed. Download EternalMonitor-Setup.exe and run it again to add it, then click Fix it."),
            true,
            true,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::NotInstalled)) => notice(
            tr("The second screen's display driver isn't installed. Download EternalMonitor-Setup.exe and run it again to reinstall it, then click Fix it."),
            true,
            true,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::SignatureBlocked)) => notice(
            tr("Windows couldn't verify the display driver's signature, so it won't start it (Windows code 52). Run EternalMonitor-Setup.exe again while connected to the internet to reinstall the driver, then click Fix it. You don't need to turn off Secure Boot or Memory Integrity."),
            true,
            true,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::DriverError(code))) => {
            let body = match code {
                Some(code) => trf(
                    "The second screen's display driver stopped with an error (Windows code {code}). Restart the PC, then run EternalMonitor-Setup.exe again to repair it.",
                    &[("code", &code.to_string())],
                ),
                None => tr("The second screen's display driver stopped with an error. Restart the PC, then run EternalMonitor-Setup.exe again to repair it.").to_string(),
            };
            notice(&body, true, true)
        }
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::NoDisplay)) => notice(
            tr("The display driver is running, but Windows didn't add the second screen. Click Fix it. If it keeps happening, restart the PC."),
            true,
            false,
        ),
        (Failed | TaskFailed, VddTaskHealth::Ok, Some(VddProblem::NotExtended)) => notice(
            tr("Windows added the second screen but kept your desktop off it. Click Fix it, and while the second screen turns on, press Windows key + P and choose Extend, or choose Extend these displays in Settings > System > Display. EternalMonitor waits 30 seconds, and Windows remembers the choice."),
            true,
            false,
        ),
        (TaskFailed, VddTaskHealth::Ok, None) => notice(
            tr("Part of the EternalMonitor install is missing or blocked. Download EternalMonitor-Setup.exe and run it again to repair it, then click Fix it."),
            true,
            true,
        ),
        // Nothing was tried: the update manifest names this PC's hardware.
        (Failed, VddTaskHealth::Ok, None) if failure == Some("hardware_rule") => notice(
            tr("On PCs like this one the second screen often doesn't start, so the iPad shows your main screen instead. Click Fix it to use the second screen."),
            true,
            false,
        ),
        // It attached, so it was not late: it showed no picture.
        (Failed, VddTaskHealth::Ok, None)
            if matches!(failure, Some("no_frames" | "duplication_failed")) =>
        {
            notice(
                tr("Windows added the second screen, but EternalMonitor couldn't get a picture from it, so the iPad shows your main screen instead. Click Fix it. If it keeps happening, restart the PC."),
                true,
                false,
            )
        }
        (Failed, VddTaskHealth::Ok, None) => notice(
            tr("Windows didn't add the second screen in time. Click Fix it. If it keeps happening, run EternalMonitor-Setup.exe again to repair the display driver."),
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
        notice.body = join(&[
            &notice.body,
            tr("EternalMonitor also tries again by itself later."),
        ]);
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
    let card = super::settings_advanced::short_gpu_name(gpu);
    trf("Use the {card}", &[("card", &card)])
}

pub(super) fn gpu_switch_body(gpu: &str, app_gpu: &str) -> String {
    trf(
        "Your screen is connected to the {screen_card}, but EternalMonitor is running on the {app_card}. Click the button and EternalMonitor restarts on the right card. You can change this later in Settings > Advanced.",
        &[("screen_card", gpu), ("app_card", app_gpu)],
    )
}

/// A graphics card setting that couldn't be saved: nothing else changed.
pub(super) fn gpu_error_text(error: &str) -> String {
    if error == crate::gpu_preference::SETTINGS_NOT_SAVED {
        return tr(crate::gpu_preference::SETTINGS_NOT_SAVED).into();
    }
    trf(
        "Couldn't save the graphics card setting ({error}). Nothing was changed.",
        &[("error", error)],
    )
}

pub(super) fn gpu_choice_body(gpu: &str) -> String {
    trf(
        "Your screen is connected to the {card}. Open Windows Settings > System > Display > Graphics, choose EternalMonitor, and pick the {card}. Then quit EternalMonitor and open it again.",
        &[("card", gpu)],
    )
}

pub(super) const GPU_OVERRIDDEN_TITLE: &str =
    "Another app is choosing EternalMonitor's graphics card";

/// After a switch that did not help. `app_gpu` is the card EternalMonitor
/// still runs on, which says whose control app is in the way.
pub(super) fn gpu_overridden_body(gpu: &str, app_gpu: Option<&str>) -> String {
    let nvidia = |name: &str| name.to_ascii_uppercase().contains("NVIDIA");
    let setting = if nvidia(gpu) {
        tr("\"High-performance NVIDIA processor\"")
    } else {
        tr("\"Let Windows decide\" (or \"Auto-select\") or \"Integrated graphics\"")
    };
    let other_is_nvidia = nvidia(gpu) || app_gpu.is_none_or(nvidia);
    if other_is_nvidia {
        trf(
            "Your screen is connected to the {card}, but the NVIDIA app or NVIDIA Control Panel probably keeps EternalMonitor on another card. Open it, find EternalMonitor in the program settings, and set its graphics processor to {setting}. Then click Restart EternalMonitor.",
            &[("card", gpu), ("setting", setting)],
        )
    } else {
        trf(
            "Your screen is connected to the {card}, but your graphics card's own app (such as AMD Software) probably keeps EternalMonitor on another card. Set EternalMonitor there to use the {card}, then click Restart EternalMonitor.",
            &[("card", gpu)],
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
            tr("Your PC is showing the lock screen or a permission prompt"),
            tr("The iPad keeps the last picture. Your desktop comes back on the iPad when you unlock the PC or answer the prompt."),
        ),
        CaptureBlock::DisplayChanging => (
            Icon::Display,
            tr("Windows is changing the display"),
            tr("This happens when the resolution changes or a full-screen game or app starts. The picture comes back by itself when it's done."),
        ),
        CaptureBlock::NoDisplay => (
            Icon::Display,
            tr("No display is on"),
            tr("Open the laptop lid or turn a display on, and the picture comes back by itself. To keep streaming with the lid closed, choose Second screen."),
        ),
        CaptureBlock::UnsupportedOnThisGpu => (
            Icon::Display,
            tr("Windows won't share this screen from the graphics card EternalMonitor uses"),
            tr("Open Settings > System > Display > Graphics, choose EternalMonitor, and pick the graphics card your screen is connected to (on a laptop, usually Power saving). Then quit EternalMonitor and open it again. Windows applies this choice only when the app opens."),
        ),
        CaptureBlock::TooManyCaptureApps => (
            Icon::Warning,
            tr("Another app is recording or sharing your screen"),
            tr("Windows lets only a few apps do this at once. Close the screen recorder or meeting app, and the picture comes back by itself."),
        ),
        CaptureBlock::SessionDisconnected => (
            Icon::Lock,
            tr("This Windows session is disconnected"),
            tr("This happens when Remote Desktop disconnects. Sign in at the PC itself to stream again."),
        ),
        CaptureBlock::DriverNotResponding => (
            Icon::Warning,
            tr("The graphics driver isn't responding"),
            tr("The iPad keeps the last picture, and EternalMonitor waits for the driver. The picture comes back by itself when it responds. If it doesn't, restart the PC."),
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
