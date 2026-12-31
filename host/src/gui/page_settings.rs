//! Settings: what people change themselves, grouped by what it is for.
//! Everything with a number or a technical name is under Advanced
//! (`settings_advanced`).

use eframe::egui::{RichText, Ui};

use super::connection_check;
use super::fonts::name_family;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, ClientSnapshot, Platform, StatsSnapshot};
use crate::i18n::{self, tr, trf, Lang};
use crate::pairing::NewPairing;
use crate::transport::session::Connections;
use crate::transport::v3::NoList;

impl AnalyzerApp {
    pub(super) fn settings_page(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let heading = ui.label(title(tr("Settings")));
        widgets::automation_id(&heading, tr("Settings"));
        widgets::group(ui, tr("Everyday"), |ui| self.everyday_rows(ui));
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            widgets::group(ui, tr("Desktop access"), |ui| self.linux_settings(ui));
        }
        let devices = tr("Your iPads");
        widgets::group(ui, devices, |ui| self.ipad_rows(ui));
        #[cfg(feature = "browser-viewer")]
        widgets::group(ui, tr("Browser"), |ui| self.browser_row(ui));
        #[cfg(feature = "browser-viewer")]
        {
            let door = self.control.shared.pairing.lock().browser_door();
            super::saved_browsers::show(ui, door);
        }
        if !crate::build_identity::DEVELOPER {
            widgets::group(ui, tr("Try the Beta"), |ui| self.beta_rows(ui));
        }
        widgets::group(ui, tr("Help"), |ui| self.help_rows(ui));
        ui.add_space(GAP);
        self.advanced(ui, snap, client);
        ui.add_space(8.0);
    }

    fn everyday_rows(&mut self, ui: &mut Ui) {
        // Login and tray settings need an implementation on this build.
        if cfg!(any(windows, target_os = "linux")) && self.platform != Platform::Mac {
            let login = if self.platform == Platform::Linux {
                tr("Open when I sign in")
            } else {
                tr("Open when Windows starts")
            };
            let mut start = self.settings_start_on_boot;
            widgets::setting_row(
                ui,
                login,
                tr("Your iPad can connect without you touching the PC."),
                64.0,
                |ui| {
                    widgets::toggle(ui, &mut start, login);
                },
            );
            if start != self.settings_start_on_boot {
                self.set_start_on_boot(start);
            }
            if self.start_refused {
                let refused = if self.platform == Platform::Linux {
                    tr("Couldn't save the login entry. Check your configuration folder and try again.")
                } else {
                    tr("Windows didn't allow this change. Try again.")
                };
                widgets::row_note(ui, refused, WARNING);
            }
            widgets::rule(ui);
            let mut keep_running = self.settings_keep_running_in_tray;
            widgets::setting_row(
                ui,
                tr("Keep running when I close the window"),
                if self.platform == Platform::Linux {
                    tr("Keep sharing in the system tray when your desktop supports it.")
                } else {
                    tr("Find it next to the clock.")
                },
                64.0,
                |ui| {
                    widgets::toggle(
                        ui,
                        &mut keep_running,
                        "Keep running when I close the window",
                    );
                },
            );
            if keep_running != self.settings_keep_running_in_tray {
                self.settings_keep_running_in_tray = keep_running;
                self.persist_settings();
                #[cfg(windows)]
                self.tray.set_enabled(keep_running);
            }
            // The switch does nothing without a tray, and the desktop can
            // add or remove one at any time.
            #[cfg(target_os = "linux")]
            if self.platform == Platform::Linux && keep_running && self.tray.missing() {
                widgets::row_note(
                    ui,
                    tr("Your desktop has no system tray right now, so closing the window quits EternalMonitor."),
                    WARNING,
                );
            }
            widgets::rule(ui);
        }
        // Linux checks for releases. Windows can also run the installer.
        if !crate::build_identity::DEVELOPER && self.platform != Platform::Mac {
            let mut automatic = self.settings_check_updates;
            widgets::setting_row(
                ui,
                tr("Check for updates automatically"),
                tr("Tells you when a new version is ready. You choose when to install it."),
                64.0,
                |ui| {
                    widgets::toggle(ui, &mut automatic, "Check for updates automatically");
                },
            );
            if automatic != self.settings_check_updates {
                self.set_check_updates(automatic);
            }
            widgets::rule(ui);
        }
        widgets::setting_row(ui, tr("Language"), "", 210.0, |ui| {
            self.language_picker(ui, 200.0);
        });
        widgets::rule(ui);
        let open = tr("Open");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr(super::page_agents::AGENTS_TITLE),
            tr("Tell your agent what to change, instead of clicking."),
            widgets::button_width(ui, None, open),
            |ui| {
                clicked = widgets::button(ui, Tone::Secondary, None, open).clicked();
            },
        );
        if clicked {
            self.open_agents(ui);
        }
    }

    /// "System language" and the eleven languages, each by its own name.
    fn language_picker(&mut self, ui: &mut Ui, width: f32) {
        let chosen = self.language_choice();
        let label = |lang: Option<Lang>| match lang {
            None => RichText::new(tr("System language")),
            Some(lang) => RichText::new(lang.native_name()).family(name_family(lang)),
        };
        // Each by its name in English: "System language", or the language's own.
        let id = |lang: Option<Lang>| lang.map_or("System language", Lang::native_name);
        let mut choice = None;
        let combo =
            widgets::combo_rich(ui.id().with("language"), label(chosen), width).show_ui(ui, |ui| {
                ui.set_min_width(width);
                for option in std::iter::once(None).chain(Lang::ALL.map(Some)) {
                    let item = eframe::egui::Button::selectable(option == chosen, label(option));
                    let response = widgets::menu_item(ui, item);
                    widgets::automation_id_as(&response, id(option), label(option).text());
                    if response.clicked() {
                        choice = Some(option.map_or(i18n::SYSTEM, Lang::code));
                    }
                }
            });
        widgets::name_combo(ui, &combo.response, label(chosen).text());
        if let Some(choice) = choice {
            self.set_language(&ui.ctx().clone(), choice);
        }
    }

    fn ipad_rows(&mut self, ui: &mut Ui) {
        self.paired_rows(ui);
        self.ask_for_a_code_row(ui);
        self.older_ipads_row(ui);
        let forget = tr("Forget");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr("Forget all iPads"),
            tr("Each one types a new code next time."),
            widgets::button_width(ui, None, forget),
            |ui| {
                clicked = widgets::button(ui, Tone::Secondary, None, forget).clicked();
            },
        );
        if clicked {
            self.forget_all_ipads();
        }
        if let Some(error) = &self.pairing_error {
            widgets::row_note(ui, error, DANGER);
        }
        self.camera_row(ui);
    }

    /// Without older apps every device needs one, whatever this says.
    fn ask_for_a_code_row(&mut self, ui: &mut Ui) {
        if self.control.shared.session.lock().connections() == Connections::V3 {
            return;
        }
        let platform = self.platform;
        let required = self.control.shared.pairing.lock().required;
        let mut ask = required;
        let label = tr("Ask new iPads for a code");
        widgets::setting_row(
            ui,
            label,
            tr("Only over Wi-Fi. A cable never needs one."),
            64.0,
            |ui| {
                widgets::toggle(ui, &mut ask, label);
            },
        );
        if ask != required {
            self.set_require_pairing(ask);
        }
        if !ask {
            let warning = platform.says(tr(NO_CODE_WARNING), tr(MAC_NO_CODE_WARNING));
            widgets::row_note(ui, warning, WARNING);
        }
        widgets::rule(ui);
    }

    /// Each iPad with keys of its own. One that connects as before has none.
    fn paired_rows(&mut self, ui: &mut Ui) {
        let devices = match crate::transport::v3::paired(&self.control.shared) {
            None => return,
            Some(Err(why)) => return self.no_list_row(ui, why),
            Some(Ok(devices)) => devices,
        };
        for device in devices {
            let this = NewPairing {
                name: device.name,
                slot: Some(device.slot),
            };
            self.pairing_row(ui, &this, device.connected);
            widgets::rule(ui);
        }
    }

    /// One paired device, with a way to remove it that asks first.
    pub(super) fn pairing_row(&mut self, ui: &mut Ui, this: &NewPairing, connected: bool) {
        let remove = tr("Remove");
        if self.removing.as_ref() == Some(this) {
            let (title, text) = self.remove_question(this);
            let width = widgets::buttons_width(ui, &[remove, tr("Cancel")]);
            let mut answer = None;
            ui.push_id((this.slot, "question"), |ui| {
                widgets::setting_row(ui, &title, &text, width, |ui| {
                    answer = widgets::remove_or_cancel(ui);
                });
            });
            if let Some(yes) = answer {
                self.removing = None;
                if yes {
                    self.remove_ipad(this);
                }
            }
            return;
        }
        let name = self.shown_name(this);
        let state = if connected { tr("Connected") } else { "" };
        let width = widgets::button_width(ui, None, remove);
        let mut clicked = false;
        ui.push_id(this.slot, |ui| {
            widgets::setting_row(ui, name, state, width, |ui| {
                let button = widgets::button(ui, Tone::Secondary, None, remove);
                let name = format!("{remove}, {name}");
                widgets::automation_id_as(&button, "Remove", &name);
                clicked = button.clicked();
            });
        });
        if clicked {
            self.removing = Some(this.clone());
        }
    }

    fn no_list_row(&mut self, ui: &mut Ui, why: NoList) {
        let (title, text) = connection_check::no_list_text(self.platform, why);
        let reopen = self.platform == Platform::Linux;
        let start_over = (why == NoList::Unreadable).then(|| {
            if reopen {
                tr("Reopen EternalMonitor")
            } else {
                tr("Start over")
            }
        });
        let width = start_over.map_or(0.0, |label| widgets::button_width(ui, None, label));
        let mut clicked = false;
        widgets::setting_row(ui, title, text, width, |ui| {
            clicked = start_over
                .is_some_and(|label| widgets::button(ui, Tone::Secondary, None, label).clicked());
        });
        widgets::rule(ui);
        if clicked {
            if reopen {
                self.restart_now(crate::relaunch::Reason::Plain);
            } else {
                self.start_pairing_over();
            }
        }
    }

    fn older_ipads_row(&mut self, ui: &mut Ui) {
        let Some(takes) = crate::transport::v3::takes_older(&self.control.shared) else {
            return;
        };
        let days = {
            let pairing = self.control.shared.pairing.lock();
            pairing.ipads.days_left(crate::ipads::now_s())
        };
        let text = match (takes, days) {
            (true, Some(days)) => trf(
                "They can't connect privately yet. Days until this turns off by itself: {number}",
                &[("number", &days.to_string())],
            ),
            (true, None) => tr("They can't connect privately yet. This turns off by itself once all your iPads have a newer app.").to_owned(),
            (false, _) => tr("They can't connect privately. Update EternalMonitor on the iPad, then it connects.").to_owned(),
        };
        let mut take = takes;
        widgets::setting_row(ui, tr("Let older iPad apps connect"), &text, 64.0, |ui| {
            widgets::toggle(ui, &mut take, "Let older iPad apps connect");
        });
        widgets::rule(ui);
        if take != takes {
            crate::transport::v3::take_older(&self.control.shared, take);
            self.save_new_token();
        }
    }

    fn help_rows(&mut self, ui: &mut Ui) {
        let platform = self.platform;
        if platform == Platform::Linux {
            let check = tr("Check connection");
            widgets::setting_row(
                ui,
                check,
                tr("Check Wi-Fi, USB and the second screen."),
                widgets::button_width(ui, None, check),
                |ui| {
                    if widgets::button(ui, Tone::Secondary, None, check).clicked() {
                        self.check_connection(&StatsSnapshot::take());
                    }
                },
            );
            widgets::rule(ui);
        }
        if platform != Platform::Mac {
            let fix = tr("Fix a problem");
            let mut clicked = false;
            widgets::setting_row(
                ui,
                tr("Something not working?"),
                tr("Looks for the cause and fixes what it can."),
                widgets::button_width(ui, None, fix),
                |ui| {
                    clicked = widgets::button(ui, Tone::Secondary, None, fix).clicked();
                },
            );
            if clicked {
                self.fix_a_problem(None);
            }
            widgets::rule(ui);
        }
        if super::whats_new::exists(platform) {
            self.whats_new_row(ui);
            widgets::rule(ui);
        }
        let write = tr("Write to us");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr("Send feedback"),
            tr("A real person reads it."),
            widgets::button_width(ui, None, write),
            |ui| {
                clicked = widgets::button(ui, Tone::Secondary, None, write).clicked();
            },
        );
        if clicked {
            self.open_feedback();
        }
        // A switch that is on would say that something is sent.
        if platform != Platform::Windows && !crate::telemetry::available() {
            return;
        }
        widgets::rule(ui);
        let shared = crate::telemetry::enabled();
        let mut share = shared;
        widgets::setting_row(
            ui,
            tr("Share technical details"),
            tr("Helps us fix bugs. Never what is on your screen."),
            64.0,
            |ui| {
                widgets::toggle(ui, &mut share, "Share technical details");
            },
        );
        if share != shared {
            crate::telemetry::set_enabled(share);
        }
        // Close under the text it belongs to.
        ui.add_space(-6.0);
        let label = if self.diagnostics_open {
            tr("Hide the list")
        } else {
            tr("See what is shared")
        };
        if widgets::quiet_link(ui, label).clicked() {
            self.diagnostics_open = !self.diagnostics_open;
        }
        ui.add_space(11.0);
        widgets::fold(ui, "diagnostics", self.diagnostics_open, |ui| {
            widgets::row_note(ui, platform.says(
                tr("Shared: error messages, stream numbers, the kind of PC, screens, graphics card and iPad, and network addresses."),
                tr("Shared: error messages, stream numbers, the kind of Mac, screens and iPad, and network addresses."),
            ), TEXT_MUTED);
            ui.add_space(-6.0);
            widgets::row_note(ui, platform.says(
                tr("Never shared: what is on your screen, sound, codes, and the names of you, your PC, your iPad and your speakers."),
                tr("Never shared: what is on your screen, sound, codes, and the names of you, your Mac, your iPad and your speakers."),
            ), TEXT_MUTED);
            ui.add_space(-6.0);
            widgets::row_note(ui, &crate::telemetry::summary(), TEXT_FAINT);
        });
    }
}

/// Under Ask new iPads for a code while it is off.
pub(super) const NO_CODE_WARNING: &str = "Any iPad on your network can now connect and use this PC's mouse and keyboard. Turn this on unless every device on your network is yours.";

const MAC_NO_CODE_WARNING: &str = "Any iPhone or iPad on your network can now connect and use this Mac's mouse and keyboard. Turn this on unless every device on your network is yours.";
