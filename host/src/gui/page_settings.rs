//! Settings: what people change themselves, grouped by what it is for.
//! Everything with a number or a technical name is under Advanced
//! (`settings_advanced`).

use eframe::egui::{RichText, Ui};

use super::connection_check;
use super::fonts::name_family;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, ClientSnapshot, Platform, StatsSnapshot};
use crate::control::VddStatus;
use crate::i18n::{self, tr, trf, Lang};
use crate::pairing::NewPairing;
use crate::picture::{Instead, Picture};
use crate::transport::session::{ClientInfo, Connections};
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
        widgets::group(ui, tr("Picture"), |ui| self.picture_row(ui, client));
        let devices = self.platform.says(tr("Your iPads"), tr("Your devices"));
        widgets::group(ui, devices, |ui| self.ipad_rows(ui));
        widgets::group(ui, tr("Help"), |ui| self.help_rows(ui));
        ui.add_space(GAP);
        self.advanced(ui, snap, client);
        ui.add_space(8.0);
    }

    fn everyday_rows(&mut self, ui: &mut Ui) {
        if cfg!(windows) {
            let mut start = self.settings_start_on_boot;
            widgets::setting_row(
                ui,
                tr("Open when Windows starts"),
                tr("Your iPad can connect without you touching the PC."),
                64.0,
                |ui| {
                    widgets::toggle(ui, &mut start, "Open when Windows starts");
                },
            );
            if start != self.settings_start_on_boot {
                self.set_start_on_boot(start);
            }
            if self.start_refused {
                let refused = tr("Windows didn't allow this change. Try again.");
                widgets::row_note(ui, refused, WARNING);
            }
            widgets::rule(ui);
            let mut keep_running = self.settings_keep_running_in_tray;
            widgets::setting_row(
                ui,
                tr("Keep running when I close the window"),
                tr("Find it next to the clock."),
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
            widgets::rule(ui);
        }
        // The Mac host has no updates yet.
        if self.platform == Platform::Windows {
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
            tr("Tell Claude what to change, instead of clicking."),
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
                    let response = ui.selectable_label(option == chosen, label(option));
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

    fn picture_row(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let fixed = self.overrides.target_fps.env();
        let current = self.picture().filter(|_| fixed.is_none());
        let instead = self.control.shared.picture.lock().instead();
        let second = *self.control.shared.vdd_status.lock() == VddStatus::Active;
        let text = picture_text(
            self.platform,
            current,
            client.info.as_ref(),
            instead,
            second,
        );
        let options = [
            (Some(Picture::Automatic), tr("Automatic")),
            (Some(Picture::Sharper), tr("Sharper")),
            (Some(Picture::Smoother), tr("Smoother")),
        ];
        let width = widgets::segmented_width(ui, &options.map(|(_, label)| label));
        let mut picked = current;
        widgets::setting_row(ui, tr("Picture"), &text, width, |ui| {
            ui.add_enabled_ui(fixed.is_none(), |ui| {
                widgets::segmented(ui, "picture", &mut picked, &options);
            });
        });
        if let Some(picture) = picked.filter(|_| picked != current) {
            self.set_picture(picture);
        }
    }

    fn ipad_rows(&mut self, ui: &mut Ui) {
        self.paired_rows(ui);
        let platform = self.platform;
        self.ask_for_a_code_row(ui);
        self.older_ipads_row(ui);
        let forget = tr("Forget");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            platform.says(tr("Forget all iPads"), tr("Forget all devices")),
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
    }

    /// Without older apps every device needs one, whatever this says.
    fn ask_for_a_code_row(&mut self, ui: &mut Ui) {
        if self.control.shared.session.lock().connections() == Connections::V3 {
            return;
        }
        let platform = self.platform;
        let required = self.control.shared.pairing.lock().required;
        let mut ask = required;
        let label = platform.says(
            tr("Ask new iPads for a code"),
            tr("Ask new devices for a code"),
        );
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
        let (remove, cancel) = (tr("Remove"), tr("Cancel"));
        for device in devices {
            let this = NewPairing {
                name: device.name.clone(),
                slot: Some(device.slot),
            };
            if self.removing.as_ref() == Some(&this) {
                let (title, text) = self.remove_question(&this);
                let width = widgets::buttons_width(ui, &[remove, cancel]);
                let mut answer = None;
                ui.push_id((device.slot, "question"), |ui| {
                    widgets::setting_row(ui, &title, &text, width, |ui| {
                        answer = widgets::remove_or_cancel(ui);
                    });
                });
                widgets::rule(ui);
                if let Some(yes) = answer {
                    self.removing = None;
                    if yes {
                        self.remove_ipad(&this);
                    }
                }
                continue;
            }
            let state = if device.connected {
                tr("Connected")
            } else {
                ""
            };
            let width = widgets::button_width(ui, None, remove);
            let mut clicked = false;
            ui.push_id(device.slot, |ui| {
                widgets::setting_row(ui, &device.name, state, width, |ui| {
                    let button = widgets::button(ui, Tone::Secondary, None, remove);
                    let name = format!("{remove}, {}", device.name);
                    widgets::automation_id_as(&button, "Remove", &name);
                    clicked = button.clicked();
                });
            });
            widgets::rule(ui);
            if clicked {
                self.removing = Some(this);
            }
        }
    }

    fn no_list_row(&mut self, ui: &mut Ui, why: NoList) {
        let (title, text) = connection_check::no_list_text(self.platform, why);
        let start_over = (why == NoList::Unreadable).then(|| tr("Start over"));
        let width = start_over.map_or(0.0, |label| widgets::button_width(ui, None, label));
        let mut clicked = false;
        widgets::setting_row(ui, title, text, width, |ui| {
            clicked = start_over
                .is_some_and(|label| widgets::button(ui, Tone::Secondary, None, label).clicked());
        });
        widgets::rule(ui);
        if clicked {
            self.start_pairing_over();
        }
    }

    fn older_ipads_row(&mut self, ui: &mut Ui) {
        let Some(takes) = crate::transport::v3::takes_older(&self.control.shared) else {
            return;
        };
        let text = if takes {
            tr("Turns off by itself once all your iPads have a newer app.")
        } else {
            tr("An older app has to be updated before it connects.")
        };
        let mut take = takes;
        widgets::setting_row(ui, tr("Let older iPad apps connect"), text, 64.0, |ui| {
            widgets::toggle(ui, &mut take, "Let older iPad apps connect");
        });
        widgets::rule(ui);
        if take != takes {
            crate::transport::v3::take_older(&self.control.shared, take);
        }
    }

    fn help_rows(&mut self, ui: &mut Ui) {
        let platform = self.platform;
        // It repairs Windows Firewall, Apple Devices and the driver.
        if platform == Platform::Windows {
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
        if platform == Platform::Mac && !crate::telemetry::available() {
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
                tr("Shared: error messages, stream numbers, the kind of Mac, screens and device, and network addresses."),
            ), TEXT_MUTED);
            ui.add_space(-6.0);
            widgets::row_note(ui, platform.says(
                tr("Never shared: what is on your screen, sound, codes, and the names of you, your PC, your iPad and your speakers."),
                tr("Never shared: what is on your screen, sound, codes, and the names of you, your Mac, your device and your speakers."),
            ), TEXT_MUTED);
            ui.add_space(-6.0);
            widgets::row_note(ui, &crate::telemetry::summary(), TEXT_FAINT);
        });
    }
}

/// Under Ask new iPads for a code while it is off.
pub(super) const NO_CODE_WARNING: &str = "Any iPad on your network can now connect and use this PC's mouse and keyboard. Turn this on unless every device on your network is yours.";

const MAC_NO_CODE_WARNING: &str = "Any iPhone or iPad on your network can now connect and use this Mac's mouse and keyboard. Turn this on unless every device on your network is yours.";

/// What the chosen picture does, and what keeps the connected iPad from
/// showing it. `second`: it shows the second screen, not one of the PC's.
fn picture_text(
    platform: Platform,
    picture: Option<Picture>,
    ipad: Option<&ClientInfo>,
    instead: Option<Instead>,
    second: bool,
) -> String {
    let instead = instead.filter(|_| ipad.is_some());
    let text = match picture {
        None => tr("Your own settings, from Advanced. Choosing one here replaces them."),
        Some(Picture::Automatic) => tr("Picks the best for your Wi-Fi or cable."),
        Some(Picture::Smoother)
            if ipad.is_some_and(|ipad| (1..120).contains(&ipad.refresh_hz)) =>
        {
            platform.says(
                tr("The screen of this iPad can't show it, so it looks like Automatic."),
                tr("The screen of this device can't show it, so it looks like Automatic."),
            )
        }
        Some(Picture::Smoother)
            if ipad.is_some_and(|ipad| (1..120).contains(&ipad.preferred_fps)) =>
        {
            platform.says(
                tr("On your iPad, open EternalMonitor's Settings and set Frame rate to Automatic or 120."),
                tr("On your device, open EternalMonitor's Settings and set Frame rate to Automatic or 120."),
            )
        }
        Some(_) if instead == Some(Instead::Connection) => platform.says(
            tr("Your connection is too slow for this right now, so your iPad gets Automatic."),
            tr("Your connection is too slow for this right now, so your device gets Automatic."),
        ),
        Some(Picture::Sharper) => tr("Crisper text. Best on a cable or strong Wi-Fi."),
        Some(Picture::Smoother) => match instead {
            Some(Instead::Screen(hz)) => {
                let hz = hz.to_string();
                let count = [("count", hz.as_str())];
                return match platform {
                    Platform::Windows if second => trf("Your second screen shows {count} pictures a second, so your iPad can't show more.", &count),
                    Platform::Windows => trf("Your monitor shows {count} pictures a second, so your iPad can't show more.", &count),
                    Platform::Mac => trf("Your screen shows {count} pictures a second, so your device can't show more.", &count),
                };
            }
            Some(Instead::FewPictures) => platform.says(
                tr("Your PC has fewer pictures to show right now, so it looks like Automatic."),
                tr("Your Mac has fewer pictures to show right now, so it looks like Automatic."),
            ),
            _ => tr("Steadier movement for video and games."),
        },
    };
    text.to_owned()
}
