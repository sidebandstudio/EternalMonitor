//! The update banner above every page, the update popup, the update rows in
//! Settings, and the notices shown when an iPad cannot connect because of a
//! version difference or runs an older app.

use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Color32, Frame, Margin, Rect, Sense, Stroke, Ui};

use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{update_toast, AnalyzerApp, ClientSnapshot, Page, Platform};
use crate::handoff::Handoff;
use crate::i18n::{join, tr, trf};
use crate::updates::{self, CheckStatus, Notice, OlderSide, IPAD_OUT_OF_DATE, WEBSITE_DOWNLOAD};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum UpdateVideo {
    NotExpected,
    Waiting,
    /// The first confirmation has been logged. Keep the banner's evidence
    /// only for the session that actually received video.
    Reported(Option<u32>),
}

impl UpdateVideo {
    pub(super) fn new(just_installed: bool) -> Self {
        if just_installed {
            Self::Waiting
        } else {
            Self::NotExpected
        }
    }

    /// Only the first successful session after Setup emits a diagnostic.
    fn observe(&mut self, session_id: Option<u32>, report: Option<super::ReceiverReport>) -> bool {
        let confirmed = session_id
            .filter(|_| report.is_some_and(|r| r.frames_complete > 0 && r.decode_fps_x10 > 0));
        match self {
            Self::Waiting if confirmed.is_some() => {
                *self = Self::Reported(confirmed);
                return true;
            }
            // A pause in the same session keeps its confirmation. A new
            // session has to confirm for itself, even on the same cable.
            Self::Reported(previous) if *previous != session_id => *previous = confirmed,
            _ => {}
        }
        false
    }

    fn confirmed_for(&self, session_id: Option<u32>) -> bool {
        session_id.is_some() && *self == Self::Reported(session_id)
    }
}

/// "EternalMonitor 0.4.1 for Windows is available", in the banner and in the
/// notification.
pub(super) fn available_title(version: &str) -> String {
    trf(
        "EternalMonitor {version} for Windows is available",
        &[("version", version)],
    )
}

/// How an update ended, as `updates` kept it, in the language shown.
fn translated(message: &str) -> String {
    let version = env!("CARGO_PKG_VERSION");
    let key = message.replace(version, "{version}");
    trf(&key, &[("version", version)])
}

/// The same for an update that did not finish. An AI agent can have held the
/// app's files with its helper: said only where one is connected.
fn did_not_finish(message: &str, agents: bool) -> String {
    let said = translated(message);
    if !agents {
        return said;
    }
    let version = env!("CARGO_PKG_VERSION");
    match message.replace(version, "{version}").as_str() {
        updates::FILES_IN_USE => trf(
            "Another program was using EternalMonitor's files, so you still have version {version}. If an AI agent is open, close it, then click Try again.",
            &[("version", version)],
        ),
        updates::OTHER_COPY | updates::NO_REASON => join(&[
            &said,
            tr("If an AI agent is open, close it and try again."),
        ]),
        _ => said,
    }
}

fn update_prompt(queued: bool, managed: bool, note: Option<&str>) -> (&'static str, String) {
    let (button, detail) = if !managed {
        (
            tr("Update now"),
            tr("Update now opens the download page. Run the Windows installer when you're ready."),
        )
    } else if queued {
        (
            tr("Update after streaming"),
            tr("Your iPad stays connected. When you stop streaming, Windows will ask for permission to install the update."),
        )
    } else {
        (
            tr("Update now"),
            tr("Windows will ask for permission, then EternalMonitor restarts."),
        )
    };
    let detail = match note {
        Some(note) => join(&[note, detail]),
        None => detail.to_owned(),
    };
    (button, detail)
}

/// The popup's last line: what Update now does from here.
pub(super) fn popup_hint(installs_in_place: bool) -> &'static str {
    if installs_in_place {
        tr("Windows will ask for permission, then EternalMonitor restarts.")
    } else {
        tr("Update now opens the download page.")
    }
}

/// How long no iPad must have been connected before the popup may open. A
/// dropped iPad reconnects by itself: its first try comes 1 s later, its
/// second about 15 s later (1 s backoff, a 12 s connect window, 2 s backoff).
/// 20 s outlasts both, so a reconnect loop never flashes the popup.
pub(super) const POPUP_QUIET: Duration = Duration::from_secs(20);

/// Whether an iPad is connected, or was less than `quiet` ago. `last` is when
/// one was last seen; updated here every frame.
pub(super) fn ipad_nearby(
    connected: bool,
    last: &mut Option<Instant>,
    now: Instant,
    quiet: Duration,
) -> bool {
    if connected {
        *last = Some(now);
        return true;
    }
    last.is_some_and(|at| now.saturating_duration_since(at) < quiet)
}

/// What the update popup does this frame, given what else is going on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PopupGate {
    Show,
    /// Not yet: it opens once the user is at home and between clicks.
    Wait,
    /// Off screen, without counting as Later, so it comes back afterwards.
    Hide,
}

impl PopupGate {
    /// `connected`: an iPad is connected or just was, so this window may be
    /// in its picture. `other`: another dialog or ask is up. Either hides an open
    /// popup; at most one dialog shows at a time.
    pub(super) fn of(
        open: bool,
        connected: bool,
        other: bool,
        on_stream: bool,
        busy: bool,
    ) -> Self {
        if connected || other {
            PopupGate::Hide
        } else if !open && (!on_stream || busy) {
            PopupGate::Wait
        } else {
            PopupGate::Show
        }
    }
}

impl AnalyzerApp {
    /// Exercise the installed-copy controls in the offline GUI harness.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn preview_setup_copy(&mut self) {
        self.updates.preview_setup_copy();
    }

    /// A queued update starts once streaming stops; the window closes for
    /// Setup.
    pub(super) fn tick_updates(&mut self, ctx: &egui::Context, client: &ClientSnapshot) {
        // Capture can pause during a lock screen or a display change. The
        // update must wait for the session to end, even then.
        let streaming = client.info.is_some();
        if self.update_video.observe(client.session_id, client.report) {
            // The diagnostics batch already includes the running version.
            tracing::info!("post_update result=ipad_received_video");
        }
        if self.updates.tick(streaming) {
            // Setup is waiting for this process to exit. Close the normal way
            // so the stream, virtual display and mDNS shut down cleanly.
            update_toast::hide();
            self.agents_hear_of_the_update();
            self.close_without_asking(ctx);
        }
    }

    pub(super) fn update_banner(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        if client.info.is_some() {
            // A connected iPad means the versions work together.
            crate::updates::clear_mismatch();
        } else if let Some(side) = crate::updates::recent_mismatch() {
            self.mismatch_banner(ui, side);
        }
        let Some(notice) = self.updates.notice() else {
            return;
        };
        let mut action = None;
        match &notice {
            Notice::Available(version) => {
                let queued = self.updates.will_queue();
                let (button, detail) = update_prompt(
                    queued,
                    self.updates.installs_in_place(),
                    self.updates.note_for(version).as_deref(),
                );
                let title = available_title(version);
                let width = widgets::buttons_width(ui, &[tr("Later"), button]);
                widgets::banner(
                    ui,
                    ACCENT,
                    Icon::Download,
                    &title,
                    &detail,
                    width,
                    |ui| {
                        if widgets::button(ui, Tone::Ghost, None, tr("Later")).clicked() {
                            action = Some(Action::Later);
                        }
                        if widgets::button(ui, Tone::Primary, None, button).clicked() {
                            action = Some(Action::UpdateNow);
                        }
                    },
                );
            }
            Notice::Queued(_) => {
                let (cancel, stop) = (tr("Cancel"), tr("Stop and update"));
                let width = widgets::buttons_width(ui, &[cancel, stop]);
                widgets::banner(
                    ui,
                    ACCENT,
                    Icon::Download,
                    tr("EternalMonitor updates when you stop streaming"),
                    tr("When the stream ends, Windows will ask for permission to install. Stop and update ends the stream now."),
                    width,
                    |ui| {
                        if widgets::button(ui, Tone::Ghost, None, cancel).clicked() {
                            action = Some(Action::Cancel);
                        }
                        if widgets::button(ui, Tone::Secondary, None, stop).clicked() {
                            action = Some(Action::Force);
                        }
                    },
                );
            }
            Notice::Downloading(version, fraction) => {
                let body = match fraction {
                    Some(fraction) => trf(
                        "{percent}% downloaded.",
                        &[("percent", &format!("{:.0}", fraction * 100.0))],
                    ),
                    None => tr("Starting the download.").into(),
                };
                widgets::banner(
                    ui,
                    ACCENT,
                    Icon::Download,
                    &trf(
                        "Downloading EternalMonitor {version}",
                        &[("version", version)],
                    ),
                    &body,
                    170.0,
                    |ui| {
                        ui.add(
                            egui::ProgressBar::new(fraction.unwrap_or(0.0))
                                .desired_width(160.0)
                                .fill(ACCENT),
                        );
                    },
                );
            }
            Notice::Installing(version) => widgets::banner(
                ui,
                ACCENT,
                Icon::Download,
                &trf(
                    "Installing EternalMonitor {version}",
                    &[("version", version)],
                ),
                tr("If Windows asks for permission, click Yes. EternalMonitor closes and opens again by itself."),
                0.0,
                |_| {},
            ),
            Notice::Failed(message) => {
                // Try again waits until the launch check says which release
                // is current.
                let checking = self.updates.rechecking();
                let agents = self.control.shared.agents.any_connected();
                let mut body = did_not_finish(message, agents);
                if checking {
                    body = join(&[&body, tr("Checking for the latest version…")]);
                }
                let website = tr("Download from the website");
                let width = widgets::buttons_width(ui, &[tr("Later"), tr("Try again"), website]);
                widgets::banner(
                    ui,
                    WARNING,
                    Icon::Warning,
                    tr("The update did not finish"),
                    &body,
                    width,
                    |ui| {
                        if widgets::button(ui, Tone::Ghost, None, tr("Later")).clicked() {
                            action = Some(Action::Later);
                        }
                        if widgets::button_ex(
                            ui,
                            Tone::Secondary,
                            None,
                            tr("Try again"),
                            !checking,
                            0.0,
                        )
                        .clicked()
                        {
                            action = Some(Action::UpdateNow);
                        }
                        widgets::link(ui, website, WEBSITE_DOWNLOAD);
                    },
                );
            }
            Notice::Incomplete(message) => {
                let website = tr("Download from the website");
                let width = widgets::buttons_width(ui, &[website, tr("OK")]);
                widgets::banner(
                    ui,
                    WARNING,
                    Icon::Warning,
                    tr("Part of the update did not finish"),
                    &translated(message),
                    width,
                    |ui| {
                        widgets::link(ui, website, WEBSITE_DOWNLOAD);
                        if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                            action = Some(Action::Later);
                        }
                    },
                );
            }
            Notice::Updated(version) => widgets::banner(
                ui,
                ACCENT,
                Icon::Check,
                &trf(
                    "EternalMonitor for Windows is now on {version}",
                    &[("version", version)],
                ),
                if self.update_video.confirmed_for(client.session_id) {
                    tr("Your iPad received video after the update.")
                } else if client.peer.is_some() && self.tablet_mode() {
                    // A graphics tablet gets no video to confirm.
                    tr("Your iPad connected after the update.")
                } else if client.peer.is_some() {
                    tr("Your iPad connected. Waiting for it to confirm video.")
                } else {
                    tr("Connect your iPad to check the picture. Only update the iPad app if it asks.")
                },
                60.0,
                |ui| {
                    if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                        action = Some(Action::Later);
                    }
                },
            ),
        }
        // An update refused, or a ready one waiting, while a restart hands
        // over.
        if self.update_refused
            || matches!(notice, Notice::Installing(_))
                && self.control.shared.handoff.holder() == Some(Handoff::Restart)
        {
            self.handoff_line(ui, Handoff::Restart);
        }
        ui.add_space(GAP - 10.0);
        if let Some(action) = action {
            self.update_action(ui.ctx(), action);
        }
    }

    /// A small card over the window, once per version and then at most every
    /// three days (see `updates::State::popup`). It waits while an iPad has a
    /// session, even while the stream restarts, and for [`POPUP_QUIET`] after,
    /// since this window may be on the screen the iPad shows. It also waits
    /// while the QR code, Send feedback, the feedback ask or a menu is open.
    /// It opens only on the home page, between clicks and while nobody
    /// types. The banner offers the update meanwhile.
    pub(super) fn update_popup(&mut self, ctx: &egui::Context, client: &ClientSnapshot) {
        // A session outlives capture and encoder restarts, a display change
        // and the second screen attaching, while the pipeline is briefly off.
        let connected = ipad_nearby(
            client.info.is_some(),
            &mut self.ipad_last_seen,
            super::popup_now(),
            self.popup_quiet,
        );
        let Some(popup) = self.updates.popup() else {
            self.update_popup_open = false;
            return;
        };
        let other = self.connection_check.is_some()
            || self.cable_window_open
            || self.feedback.is_some()
            || self.feedback_ask.due(client.info.is_some())
            || egui::Popup::is_any_open(ctx);
        let busy = ctx.egui_wants_keyboard_input() || ctx.input(|i| i.pointer.any_down());
        match PopupGate::of(
            self.update_popup_open,
            connected,
            other,
            self.page == Page::Home,
            busy,
        ) {
            PopupGate::Show => {
                if !self.update_popup_open {
                    self.updates.popup_shown(&popup.version);
                }
                self.update_popup_open = true;
            }
            PopupGate::Wait => return,
            PopupGate::Hide => {
                self.update_popup_open = false;
                return;
            }
        }
        let hint = popup_hint(self.updates.installs_in_place());
        let mut action = None;
        let modal = egui::Modal::new(egui::Id::new("update-popup"))
            .backdrop_color(Color32::from_black_alpha(140))
            .frame(
                Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(Stroke::new(1.0, BORDER_STRONG))
                    .corner_radius(16.0)
                    .inner_margin(Margin::same(24))
                    .shadow(egui::Shadow {
                        offset: [0, 20],
                        blur: 56,
                        spread: 0,
                        color: Color32::from_black_alpha(160),
                    }),
            )
            .show(ctx, |ui| {
                widgets::dialog(ui, tr("Update ready"));
                ui.set_width(340.0);
                ui.spacing_mut().item_spacing.y = 6.0;
                let (badge, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
                ui.painter()
                    .circle_filled(badge.center(), 20.0, mix(SURFACE_RAISED, ACCENT, 14));
                icons::paint(
                    ui.painter(),
                    Rect::from_center_size(badge.center(), vec2(20.0, 20.0)),
                    Icon::Download,
                    ACCENT,
                );
                ui.add_space(6.0);
                widgets::wrapped(ui, &popup.title(), |text| {
                    egui::RichText::new(text)
                        .family(semibold())
                        .size(18.0)
                        .color(TEXT)
                });
                widgets::wrapped(ui, popup.message(), strong);
                if let Some(note) = &popup.note {
                    widgets::wrapped(ui, note, muted);
                }
                widgets::wrapped(ui, hint, faint);
                ui.add_space(14.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::button(ui, Tone::Primary, None, tr("Update now")).clicked() {
                        action = Some(Action::UpdateNow);
                    }
                    if widgets::button(ui, Tone::Ghost, None, tr("Later")).clicked() {
                        action = Some(Action::Later);
                    }
                });
            });
        // Escape or a click beside the card means Later.
        if action.is_none() && modal.should_close() {
            action = Some(Action::Later);
        }
        if let Some(action) = action {
            self.updates.popup_closed();
            self.update_popup_open = false;
            if matches!(action, Action::UpdateNow) {
                self.update_action(ctx, action);
            }
        }
    }

    /// home page: the connected iPad's app is older than 0.3.2. It works,
    /// but only the PC can say an update is waiting. Hidden for the rest of
    /// this run once dismissed.
    pub(super) fn ipad_update_notice(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let old_app = client
            .info
            .as_ref()
            .is_some_and(|info| crate::updates::ipad_app_out_of_date(info.feature_caps));
        if !old_app || self.ipad_notice_dismissed {
            return;
        }
        let (title, body) = match self.platform {
            Platform::Windows => (tr(IPAD_OUT_OF_DATE.0), tr(IPAD_OUT_OF_DATE.1)),
            Platform::Mac => (
                tr("The app on your iPhone or iPad is out of date"),
                tr("Update it there. It's highly recommended."),
            ),
        };
        widgets::banner(ui, ACCENT, Icon::Download, title, body, 60.0, |ui| {
            if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                self.ipad_notice_dismissed = true;
            }
        });
        ui.add_space(GAP - 10.0);
    }

    fn update_action(&mut self, ctx: &egui::Context, action: Action) {
        update_toast::hide();
        let installs = match action {
            Action::UpdateNow => self.updates.installs_in_place(),
            Action::Force => true,
            Action::Cancel | Action::Later => false,
        };
        if installs && self.control.shared.handoff.holder() == Some(Handoff::Restart) {
            tracing::info!("Update refused: EternalMonitor is restarting");
            self.update_refused = true;
            return;
        }
        match action {
            Action::UpdateNow if !self.updates.installs_in_place() => {
                tracing::info!(
                    version = ?self.updates.available_version(),
                    "Update now clicked; opening the download page for a copy Setup does not replace"
                );
                ctx.open_url(egui::OpenUrl::new_tab(WEBSITE_DOWNLOAD));
            }
            Action::UpdateNow => self.updates.update_now(),
            Action::Force => self.updates.force_now(),
            Action::Cancel => self.updates.cancel(),
            Action::Later => self.updates.later(),
        }
    }

    fn mismatch_banner(&mut self, ui: &mut Ui, side: OlderSide) {
        let (title, body) = match self.platform {
            Platform::Windows => crate::updates::mismatch_text(side),
            Platform::Mac => mac_mismatch_text(side),
        };
        let mut update = false;
        match side {
            // The Mac host has no updates to offer (no Windows installer, no
            // download page for it): it says what is older, and that's all.
            OlderSide::Pc if self.platform == Platform::Mac => {
                widgets::banner(ui, WARNING, Icon::Warning, title, body, 60.0, |ui| {
                    if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                        crate::updates::clear_mismatch();
                    }
                });
            }
            OlderSide::Pc => {
                let available = self.updates.available_version().is_some();
                let label = if available {
                    tr("Update now")
                } else {
                    tr("Check for updates")
                };
                let website = tr("Download from the website");
                let width = widgets::buttons_width(ui, &[website, label]);
                widgets::banner(ui, WARNING, Icon::Warning, title, body, width, |ui| {
                    widgets::link(ui, website, WEBSITE_DOWNLOAD);
                    update = widgets::button(ui, Tone::Primary, None, label).clicked();
                });
            }
            OlderSide::Ipad => {
                widgets::banner(ui, WARNING, Icon::Warning, title, body, 60.0, |ui| {
                    if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                        crate::updates::clear_mismatch();
                    }
                });
            }
        }
        if update {
            self.update_this_pc(ui.ctx());
        }
        ui.add_space(GAP - 10.0);
    }

    /// Updates this copy, or looks for the update first. The banner on every
    /// page shows how it goes.
    pub(super) fn update_this_pc(&mut self, ctx: &egui::Context) {
        if self.updates.available_version().is_some() {
            self.update_action(ctx, Action::UpdateNow);
        } else {
            self.updates.check_now();
        }
    }

    /// The rows in Settings > Advanced. The Mac host shows only its version:
    /// it has no updates yet.
    pub(super) fn update_rows(&mut self, ui: &mut Ui) {
        if self.platform == Platform::Mac {
            widgets::setting_row(
                ui,
                &trf(
                    "Version {version}",
                    &[("version", env!("CARGO_PKG_VERSION"))],
                ),
                tr("This Mac doesn't update itself yet. Ask for a new build to update it."),
                0.0,
                |_| {},
            );
            return;
        }
        if crate::updates::is_beta(env!("CARGO_PKG_VERSION")) {
            let mut beta = self.settings_beta_updates;
            widgets::setting_row(
                ui,
                tr("Get Beta updates"),
                tr("Turn this off to be offered only finished versions."),
                64.0,
                |ui| {
                    widgets::toggle(ui, &mut beta, "Get Beta updates");
                },
            );
            if beta != self.settings_beta_updates {
                self.set_beta_updates(beta);
            }
            widgets::rule(ui);
        }
        let status = self.updates.check_status();
        let available = self.updates.available_version();
        let queued = self.updates.will_queue() && available.is_some();
        let description = match (status, &available) {
            (CheckStatus::Checking, _) => tr("Checking").to_string(),
            (_, Some(version)) => trf("Version {version} is ready.", &[("version", version)]),
            (CheckStatus::UpToDate, None) => tr("You have the latest version.").to_string(),
            (CheckStatus::Failed, None) => {
                tr("Can't check for updates. Is this PC online?").to_string()
            }
            _ => String::new(),
        };
        let label = if queued {
            tr("Update after streaming")
        } else if available.is_some() {
            tr("Update now")
        } else {
            tr("Check now")
        };
        let mut clicked = false;
        widgets::setting_row(
            ui,
            &trf(
                "Version {version}",
                &[("version", env!("CARGO_PKG_VERSION"))],
            ),
            &description,
            widgets::button_width(ui, None, label),
            |ui| {
                clicked = widgets::button_ex(
                    ui,
                    Tone::Secondary,
                    None,
                    label,
                    status != CheckStatus::Checking,
                    0.0,
                )
                .clicked();
            },
        );
        if clicked {
            if available.is_some() {
                self.update_action(ui.ctx(), Action::UpdateNow);
            } else {
                self.updates.check_now();
            }
        }
    }
}

/// The Mac window's [`crate::updates::mismatch_text`].
fn mac_mismatch_text(side: OlderSide) -> (&'static str, &'static str) {
    match side {
        OlderSide::Pc => (
            tr("EternalMonitor on this Mac is out of date"),
            tr("The app on your iPhone or iPad is newer, so they can't connect. Ask for a new EternalMonitor build for this Mac."),
        ),
        OlderSide::Ipad => (
            tr("Update the app on your iPhone or iPad to connect"),
            tr("The app on your iPhone or iPad is older than EternalMonitor on this Mac, so they can't connect. On it, update EternalMonitor in the App Store, or in TestFlight if you're in the beta."),
        ),
    }
}

enum Action {
    UpdateNow,
    Force,
    Cancel,
    Later,
}

#[cfg(test)]
mod tests {
    use super::{did_not_finish, update_prompt, UpdateVideo};
    use crate::gui::ReceiverReport;
    use crate::updates;

    #[test]
    fn an_agent_is_named_only_where_one_is_connected() {
        let now = env!("CARGO_PKG_VERSION");
        let said = |key: &str, agents| did_not_finish(&key.replace("{version}", now), agents);
        for key in [
            updates::FILES_IN_USE,
            updates::OTHER_COPY,
            updates::NO_REASON,
        ] {
            assert_eq!(said(key, false), key.replace("{version}", now));
            assert!(said(key, true).contains("If an AI agent is open, close it"));
            assert!(said(key, true).contains(now));
        }
        // Restarting the PC would only start the agent again.
        assert!(!said(updates::FILES_IN_USE, true).contains("Restart the PC"));
        let cancelled = "The update was cancelled.";
        assert_eq!(said(cancelled, true), cancelled);
    }

    #[test]
    fn post_update_waits_for_decoded_video_and_records_it_only_once() {
        let mut status = UpdateVideo::new(true);
        let mut report = ReceiverReport {
            frames_complete: 12,
            ..Default::default()
        };
        assert!(!status.observe(Some(1), None));
        assert!(!status.observe(Some(1), Some(report)));
        assert_eq!(status, UpdateVideo::Waiting);
        report.decode_fps_x10 = 300;
        assert!(!status.observe(None, Some(report)));
        assert!(status.observe(Some(1), Some(report)));
        assert!(status.confirmed_for(Some(1)));
        assert!(!status.observe(Some(1), Some(report)));
        assert!(!UpdateVideo::new(false).observe(Some(1), Some(report)));
    }

    #[test]
    fn post_update_confirmation_belongs_only_to_the_session_that_received_video() {
        let mut status = UpdateVideo::new(true);
        let video = ReceiverReport {
            frames_complete: 1,
            decode_fps_x10: 300,
            ..Default::default()
        };
        assert!(status.observe(Some(1), Some(video)));
        assert!(!status.observe(Some(1), None));
        assert!(status.confirmed_for(Some(1)));
        assert!(!status.confirmed_for(Some(2)));

        // The window can miss the disconnect while minimized.
        assert!(!status.observe(Some(2), None));
        assert!(!status.confirmed_for(Some(2)));
        assert!(!status.observe(Some(2), Some(video)));
        assert!(status.confirmed_for(Some(2)));
        assert!(!status.observe(None, None));
        assert!(!status.confirmed_for(None));
        assert!(!status.observe(Some(2), None));
        assert!(!status.confirmed_for(Some(2)));
    }

    #[test]
    fn prompt_explains_what_the_button_will_do() {
        let (label, text) = update_prompt(true, true, Some("Fixes a missing screen."));
        assert_eq!(label, "Update after streaming");
        assert!(text.contains("Fixes a missing screen."));
        assert!(text.contains("stays connected"));
        assert!(!text.contains("Update the iPad"));
        assert_eq!(update_prompt(false, true, None).0, "Update now");
        assert!(update_prompt(true, false, None).1.contains("download page"));
    }
}
