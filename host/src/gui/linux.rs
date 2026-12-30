//! Linux actions used by the shared desktop window.

pub(super) fn open_settings(page: &'static str) {
    let kde = std::env::var("XDG_CURRENT_DESKTOP")
        .is_ok_and(|d| d.split(':').any(|s| s.eq_ignore_ascii_case("kde")));
    let module = match page {
        "display" => "kcm_kscreen",
        "network" => "kcm_networkmanagement",
        _ => return,
    };
    let programs = if kde {
        [
            ("systemsettings", module),
            ("kcmshell6", module),
            ("gnome-control-center", page),
        ]
    } else {
        [
            ("gnome-control-center", page),
            ("systemsettings", module),
            ("kcmshell6", module),
        ]
    };
    std::thread::spawn(move || {
        for (program, panel) in programs {
            if std::process::Command::new(program)
                .arg(panel)
                .status()
                .is_ok_and(|s| s.success())
            {
                return;
            }
        }
        tracing::warn!("Could not open desktop settings");
    });
}

use super::{
    home::Way,
    icons::Icon,
    theme::*,
    widgets::{self, Tone},
    AnalyzerApp, Page, ScreenMode,
};
use crate::{capture::linux, i18n::tr};
use eframe::egui::{self, Ui};
use std::sync::atomic::Ordering;

/// What Desktop access needs for a choice it doesn't allow yet: Deck's own
/// switch, or for Graphics tablet the input switch, unless Wayland also needs
/// /dev/uinput, which no switch here can give.
fn blocked_note(deck: bool, needs_uinput: bool) -> &'static str {
    if deck {
        tr("Turn on Deck below to use it.")
    } else if needs_uinput {
        tr("Graphics tablet needs /dev/uinput on Wayland. Allow access for your user and reopen EternalMonitor.")
    } else {
        tr("Turn on Touch, mouse and keyboard below to use Graphics tablet.")
    }
}

fn switch(ui: &mut Ui, label: &str, details: &str, enabled: &mut bool) {
    widgets::setting_row(ui, label, details, 64., |ui| {
        widgets::toggle(ui, enabled, label);
    });
}

impl AnalyzerApp {
    /// Desktop access doesn't allow this choice yet.
    pub(super) fn linux_blocks(&self, way: Way) -> bool {
        let Some(host) = &self.control.shared.linux else {
            return false;
        };
        match way {
            Way::Mode(ScreenMode::Tablet) => !host.input.tablet_allowed(),
            Way::Deck => !host.permissions().deck,
            Way::Mode(_) => false,
        }
    }

    /// This host can give the buttons, and Deck waits for desktop access.
    /// Until it is on, no device hears that Deck is there and none can ask
    /// for it: the home page shows where to turn it on.
    pub(super) fn linux_deck_waits_for_access(&self) -> bool {
        self.control
            .shared
            .linux
            .as_ref()
            .is_some_and(|host| host.options.deck && !host.permissions().deck)
            && self.control.shared.session.lock().can_set_up_deck()
    }

    fn access_rows(&mut self, ui: &mut Ui) {
        let Some(host) = &self.control.shared.linux else {
            return;
        };
        let access = &mut self.linux_access;
        switch(
            ui,
            tr("Touch, mouse and keyboard"),
            tr("Control the shared screen from a paired device."),
            &mut access.input,
        );
        widgets::rule(ui);
        ui.add_enabled_ui(host.options.pen, |ui| {
            switch(
                ui,
                "Apple Pencil",
                tr("Draw with pressure and tilt, or use your iPad as a graphics tablet."),
                &mut access.pen,
            );
        });
        if !host.options.pen {
            widgets::row_note(ui, tr("Linux couldn't open /dev/uinput. Allow access for your user and reopen EternalMonitor to use the Pencil."), WARNING);
        }
        widgets::rule(ui);
        switch(
            ui,
            tr("Deck"),
            tr("Let your buttons open apps, use shortcuts and control audio and OBS."),
            &mut access.deck,
        );
    }

    fn keep_access(&mut self) {
        let shared = &self.control.shared;
        let Some(host) = &shared.linux else { return };
        let old = host
            .access
            .lock()
            .replace(self.linux_access)
            .unwrap_or_default();
        if (old.input, old.pen, old.deck)
            != (
                self.linux_access.input,
                self.linux_access.pen,
                self.linux_access.deck,
            )
        {
            crate::transport::v3::update_linux_access(shared);
        }
        if self.tablet_mode() && !host.input.tablet_allowed() {
            let running = super::PIPELINE_STATS.lock().pipeline_running;
            self.set_screen_mode(ScreenMode::Mirror, running);
        }
        self.persist_settings();
    }

    /// The launcher used to collect these permissions every time it ran.
    /// Remember an explicit choice before the first code is used.
    pub(super) fn linux_first_use(&mut self, ctx: &egui::Context) {
        let Some(host) = &self.control.shared.linux else {
            return;
        };
        if !host.window
            || host.access.lock().is_some()
            || self.page != Page::Home
            || self
                .welcome
                .as_ref()
                .is_some_and(|w| matches!(w.to_save(), crate::settings::Welcome::GetApp))
        {
            return;
        }
        let mut save = false;
        egui::Modal::new(egui::Id::new("linux-desktop-access"))
            .frame(
                egui::Frame::new()
                    .fill(SURFACE)
                    .corner_radius(16.)
                    .inner_margin(22)
                    .stroke(egui::Stroke::new(1., BORDER_STRONG)),
            )
            .show(ctx, |ui| {
                widgets::dialog(ui, tr("Desktop access"));
                ui.set_width((ctx.content_rect().width() - 80.).clamp(280., 500.));
                ui.label(title(tr("What can paired devices do?")));
                ui.add_space(6.);
                widgets::wrapped(
                    ui,
                    tr("You can change these permissions at any time in Settings."),
                    muted,
                );
                ui.add_space(12.);
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() - 230.).max(100.))
                    .show(ui, |ui| self.access_rows(ui));
                ui.add_space(14.);
                save = widgets::button(ui, Tone::Primary, None, tr("Continue")).clicked();
            });
        if save {
            self.keep_access();
        }
    }

    pub(super) fn linux_settings(&mut self, ui: &mut Ui) {
        let before = self.linux_access;
        // Said until the choice is allowed.
        self.linux_blocked = self.linux_blocked.filter(|way| self.linux_blocks(*way));
        if let Some((way, host)) = self.linux_blocked.zip(self.control.shared.linux.as_ref()) {
            let needs_uinput = linux::wayland() && !host.options.pen;
            widgets::row_note(ui, blocked_note(way == Way::Deck, needs_uinput), WARNING);
        }
        self.access_rows(ui);
        if self.control.shared.session.lock().session_id().is_some() {
            widgets::row_note(
                ui,
                tr("Changing access disconnects the device. Reconnect it to use your new permissions."),
                TEXT_MUTED,
            );
        }
        if !linux::wayland() || linux::kde() || linux::gnome() {
            widgets::rule(ui);
            ui.add_enabled_ui(!linux::wayland() || self.linux_access.input, |ui| {
                switch(ui, tr("Ease cursor crossing"),
                    tr("Move between unequal screens even where their edges don't line up. Only active while sharing a second screen."),
                    &mut self.linux_access.ease_crossing);
            });
        }
        if self.linux_access.pen && self.pen_enabled() {
            widgets::rule(ui);
            let mut mark = self.control.shared.mark_pen.load(Ordering::SeqCst);
            let before = mark;
            switch(
                ui,
                tr("Show a ring where the Pencil is"),
                tr("Follow your Apple Pencil while drawing or hovering."),
                &mut mark,
            );
            if before != mark {
                self.set_mark_pen(mark);
            }
        }
        if self.linux_access != before {
            self.keep_access();
        }
    }

    pub(super) fn linux_capture_notice(&mut self, ui: &mut Ui) {
        let Some(host) = &self.control.shared.linux else {
            return;
        };
        if self.tablet_mode() {
            return;
        }
        let kept = *host.kde_kept_size.lock();
        if let Some((width, height)) = kept {
            let note = crate::i18n::trf(
                "KDE kept the second screen at {width} × {height}. Choose a supported size or update Plasma for custom resolutions.",
                &[("width", &width.to_string()), ("height", &height.to_string())],
            );
            widgets::row_note(ui, &note, WARNING);
        }
        let problem = host.problem.lock().clone();
        if let Some(body) = problem {
            if self.screen_mode() == ScreenMode::Second {
                return;
            }
            let mut retry = false;
            super::home::problem_card(ui, tr("Screen sharing stopped"), &body, |ui| {
                retry = widgets::button(ui, Tone::Primary, None, tr("Try again")).clicked();
            });
            if retry {
                self.restart_stream();
            }
        } else if linux::wayland()
            && self.control.shared.client_connected()
            && self.control.shared.capture_geometry.lock().is_none()
        {
            widgets::row_note(
                ui,
                if self.screen_mode() == ScreenMode::Second && linux::kde() {
                    tr("If KDE asks which screen to share, choose New Virtual Output. Approve the sharing request.")
                } else {
                    tr("Choose a display in the desktop sharing dialog to start the picture.")
                },
                TEXT_MUTED,
            );
        }
    }
}

impl AnalyzerApp {
    pub(super) fn linux_release_note(&self) -> Option<String> {
        use crate::{i18n::trf, updates::CheckStatus};
        Some(match self.linux_releases.status() {
            CheckStatus::Checking => tr("Checking").into(),
            CheckStatus::UpToDate => tr("You have the latest version.").into(),
            CheckStatus::Failed => tr("Can't check for updates. Is this PC online?").into(),
            CheckStatus::Available => trf(
                "Version {version} is ready.",
                &[("version", self.linux_releases.version()?)],
            ),
            CheckStatus::NotChecked => return None,
        })
    }

    pub(super) fn linux_update_rows(&mut self, ui: &mut Ui) {
        use crate::{i18n::trf, updates::CheckStatus};
        let (label, releases) = (tr("Check now"), tr("Releases"));
        widgets::setting_row(
            ui,
            &trf(
                "Version {version}",
                &[("version", env!("CARGO_PKG_VERSION"))],
            ),
            tr("Update with your package manager or build the new release from source."),
            widgets::buttons_width(ui, &[label, releases]),
            |ui| {
                ui.add_enabled_ui(
                    self.linux_releases.status() != CheckStatus::Checking,
                    |ui| {
                        if widgets::button(ui, Tone::Secondary, None, label).clicked() {
                            self.update_this_pc(ui.ctx());
                        }
                    },
                );
                widgets::link(ui, releases, &self.linux_releases.page());
            },
        );
        if let Some(note) = self.linux_release_note() {
            widgets::row_note(ui, &note, TEXT_MUTED);
        }
    }

    pub(super) fn linux_release_banner(&mut self, ui: &mut Ui) {
        let Some(version) = self.linux_releases.offer() else {
            return;
        };
        let title = crate::i18n::trf("Version {version} is ready.", &[("version", version)]);
        let (ok, releases) = (tr("OK"), tr("Releases"));
        egui::Panel::bottom("update")
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(CANVAS).inner_margin(12))
            .show(ui, |ui| {
                widgets::banner(
                    ui,
                    ACCENT,
                    Icon::Check,
                    &title,
                    tr("Update with your package manager or build the new release from source."),
                    widgets::buttons_width(ui, &[ok, releases]),
                    |ui| {
                        widgets::link(ui, releases, &self.linux_releases.page());
                        if widgets::button(ui, Tone::Secondary, None, ok).clicked() {
                            self.linux_releases.dismiss();
                        }
                    },
                );
            });
    }
}

#[cfg(test)]
mod tests {
    use super::blocked_note;

    /// A blocked card or tray choice is never sent to Settings unexplained,
    /// and only names a switch that can allow it.
    #[test]
    fn each_blocked_choice_says_what_allows_it() {
        let tablet = blocked_note(false, false);
        let uinput = blocked_note(false, true);
        assert!(tablet.contains("Touch, mouse and keyboard"), "{tablet}");
        assert!(
            uinput.contains("/dev/uinput") && !uinput.contains("Turn on"),
            "{uinput}"
        );
        for needs_uinput in [false, true] {
            let deck = blocked_note(true, needs_uinput);
            assert!(deck.contains("Deck") && !deck.contains("uinput"), "{deck}");
        }
    }
}
