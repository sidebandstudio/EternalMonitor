//! Settings, grouped by what they change.

use std::time::Instant;

use eframe::egui::{self, vec2, RichText, Sense, Ui};

use super::fonts::name_family;
use super::home::code_pairing_paused_text;
use super::icons::Icon;
use super::notices::apple_devices_action;
use super::page_performance::page_header;
use super::streaming::header_button;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{
    value_or_unknown, AnalyzerApp, ClientSnapshot, Copied, Page, Platform, ScreenMode,
    StatsSnapshot, StreamState, CAPTURE_AUTO_LABEL, CAPTURE_VIRTUAL_LABEL,
    CAPTURE_VIRTUAL_SENTINEL,
};
use crate::i18n::{self, tr, trf, Lang};
use crate::vdd_settings::Orientation;

impl AnalyzerApp {
    pub(super) fn settings_page(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        let platform = self.platform;
        let mut performance = false;
        page_header(
            ui,
            tr("Settings"),
            tr("Changes save automatically."),
            |ui| {
                performance =
                    widgets::button(ui, Tone::Secondary, Some(Icon::Activity), tr("Performance"))
                        .clicked();
            },
        );
        if performance {
            self.page = Page::Performance;
        }
        self.restart_notice(ui);

        // ── Display ─────────────────────────────────────────────────────────
        widgets::section_label(ui, tr("Display"));
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The Mac host's second screen is chosen on the home page; these
            // choices drive the Windows display driver.
            if platform == Platform::Windows {
                let mut refresh = false;
                let windows_10 = crate::capture::second_screen::windows_unsupported(&self.control.shared);
                widgets::setting_row(
                    ui,
                    if self.tablet_mode() { tr("Map tablet to") } else { tr("How the iPad shows your PC") },
                    if self.tablet_mode() { tr("Choose the display your iPad controls.") } else { display_description(windows_10) },
                    300.0,
                    |ui| {
                        refresh = widgets::icon_button(ui, super::icons::Icon::Refresh, tr("Refresh displays")).clicked();
                        self.display_picker(ui, 250.0);
                    },
                );
                if refresh {
                    self.refresh_outputs();
                }
                widgets::divider(ui);
                let mut vdd_match = self.settings_vdd_match;
                let extending = self.screen_mode() == ScreenMode::Second;
                widgets::setting_row(
                    ui,
                    tr("Match the iPad's resolution"),
                    vdd_match_description(extending),
                    64.0,
                    |ui| {
                        widgets::toggle(ui, &mut vdd_match, "Match the second screen to the iPad's resolution");
                    },
                );
                if vdd_match != self.settings_vdd_match {
                    self.set_vdd_match(vdd_match);
                }
                widgets::divider(ui);
                let mut orientation = self.settings_vdd_orientation;
                widgets::setting_row(
                    ui,
                    tr("Orientation"),
                    orientation_description(vdd_match),
                    230.0,
                    |ui| {
                        ui.add_enabled_ui(vdd_match, |ui| {
                            widgets::segmented(
                                ui,
                                "orientation",
                                &mut orientation,
                                &[
                                    (Orientation::Landscape, tr("Landscape")),
                                    (Orientation::Portrait, tr("Portrait")),
                                ],
                            );
                        });
                    },
                );
                if orientation != self.settings_vdd_orientation {
                    self.set_vdd_orientation(orientation);
                }
                widgets::divider(ui);
                self.resolution_row(ui, vdd_match);
                widgets::divider(ui);
            }
            let fps_env = self.overrides.target_fps.env();
            let mut fps = match fps_env {
                Some(_) => self.overrides.target_fps.value,
                None => self.settings_fps_target,
            };
            widgets::setting_row(
                ui,
                tr("Frame rate"),
                &env_or(fps_env, platform.says(
                    "Pictures per second. Higher feels smoother but needs a faster network. The iPad can ask for less.",
                    "Pictures per second. Higher feels smoother but needs a faster network. Your device can ask for less.",
                )),
                230.0,
                |ui| {
                    ui.add_enabled_ui(fps_env.is_none(), |ui| {
                        widgets::segmented(
                            ui,
                            "fps",
                            &mut fps,
                            &[(30, "30"), (60, "60"), (90, "90"), (120, "120")],
                        );
                    });
                },
            );
            if self.overrides.target_fps.env().is_none() {
                self.set_fps(fps);
            }
            widgets::divider(ui);
            let mut bitrate = self.settings_bitrate_mbps;
            widgets::setting_row(
                ui,
                tr("Video quality limit"),
                "Higher is sharper but needs a stronger network. The stream lowers it by itself when the network is busy.",
                290.0,
                |ui| {
                    ui.add_sized(
                        vec2(64.0, 24.0),
                        egui::Label::new(mono(format!("{bitrate:.0} Mbps"), 13.0)),
                    );
                    widgets::slider(ui, &mut bitrate, 4.0..=50.0, 1.0, 210.0, "Maximum bitrate");
                },
            );
            if bitrate != self.settings_bitrate_mbps {
                self.set_bitrate_mbps(bitrate);
            }
        });
        ui.add_space(GAP - 6.0);

        // ── Audio ───────────────────────────────────────────────────────────
        widgets::section_label(ui, tr("Audio"));
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let enabled = self
                .control
                .shared
                .audio_enabled
                .load(std::sync::atomic::Ordering::SeqCst);
            let mut audio = enabled;
            let available = super::audio_available(platform, crate::audio::source_requested());
            let (audio_text, audio_color) = if available {
                audio_summary(&snap.audio, enabled)
            } else {
                (
                    "Sound isn't available on Mac yet. Your device gets the picture only.".into(),
                    TEXT_MUTED,
                )
            };
            widgets::icon_row(
                ui,
                Icon::Speaker,
                audio_color,
                platform.says(tr("PC audio"), tr("Mac audio")),
                &audio_text,
                64.0,
                |ui| {
                    ui.add_enabled_ui(available, |ui| {
                        let name = platform.says("Stream PC audio", "Stream Mac audio");
                        widgets::toggle(ui, &mut audio, name);
                    });
                },
            );
            if audio != enabled {
                self.set_stream_audio(audio);
            }
        });
        ui.add_space(GAP - 6.0);

        self.connection_section(ui, snap, client);
        ui.add_space(GAP - 6.0);

        // ── Security ────────────────────────────────────────────────────────
        widgets::section_label(ui, tr("Security"));
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let required = self.control.shared.pairing.lock().required;
            let mut require = required;
            widgets::setting_row(
                ui,
                tr("Require pairing"),
                platform.says(
                    "New iPads on Wi-Fi type a code from this window once. USB needs no code.",
                    "A new iPhone or iPad on Wi-Fi types a code from this window once. USB needs no code.",
                ),
                64.0,
                |ui| {
                    widgets::toggle(ui, &mut require, "Require pairing");
                },
            );
            if require != required {
                self.set_require_pairing(require);
            }
            if !require {
                ui.add(
                    egui::Label::new(
                        RichText::new(platform.says(PAIRING_OFF_WARNING, MAC_PAIRING_OFF_WARNING))
                            .size(SMALL)
                            .color(WARNING),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);
            }
            widgets::divider(ui);
            let mut forget = false;
            widgets::setting_row(
                ui,
                platform.says(tr("Forget all iPads"), tr("Forget all devices")),
                platform.says(
                    "Creates a new pairing key. Every iPad has to pair again.",
                    "Creates a new pairing key. Every iPhone and iPad has to pair again.",
                ),
                190.0,
                |ui| {
                    let label = platform.says(tr("Forget all iPads"), tr("Forget all devices"));
                    forget = widgets::button(ui, Tone::Danger, None, label).clicked();
                },
            );
            if forget {
                self.forget_all_ipads();
            }
            if let Some(error) = &self.settings_error {
                ui.add(egui::Label::new(RichText::new(error).size(SMALL).color(DANGER)).wrap());
                ui.add_space(10.0);
            }
        });
        ui.add_space(GAP - 6.0);

        // ── General ─────────────────────────────────────────────────────────
        widgets::section_label(ui, tr("General"));
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            widgets::setting_row(ui, tr("Language"), "", 250.0, |ui| {
                self.language_picker(ui, 230.0);
            });
            widgets::divider(ui);
            if cfg!(windows) {
                let mut boot = self.settings_start_on_boot;
                widgets::setting_row(
                    ui,
                    tr("Start with Windows"),
                    "Opens EternalMonitor when you sign in, so your iPad can connect right away.",
                    64.0,
                    |ui| {
                        widgets::toggle(ui, &mut boot, "Start on Windows startup");
                    },
                );
                if boot != self.settings_start_on_boot {
                    self.set_start_on_boot(boot);
                }
                widgets::divider(ui);
                let mut keep_running = self.settings_keep_running_in_tray;
                widgets::setting_row(
                    ui,
                    tr("Keep running in the system tray"),
                    tr("Closing the window keeps your iPad connected. Right-click the tray icon to control the stream or quit."),
                    64.0,
                    |ui| {
                        widgets::toggle(ui, &mut keep_running, "Keep running in the system tray");
                    },
                );
                if keep_running != self.settings_keep_running_in_tray {
                    self.settings_keep_running_in_tray = keep_running;
                    self.settings_dirty_at = Some(Instant::now());
                    #[cfg(windows)]
                    self.tray.set_enabled(keep_running);
                }
                widgets::divider(ui);
            }
            self.update_settings(ui);
        });
        ui.add_space(GAP - 6.0);

        widgets::section_label(ui, "Support diagnostics");
        widgets::list_card().show(ui, |ui| {
            let mut upload = crate::telemetry::enabled();
            widgets::setting_row(ui, "Automatically share diagnostics", platform.says("Sends device details, errors and stream statistics to EternalMonitor support. Includes network addresses and the names of graphics cards and displays. PC, user, iPad and audio device names are removed. Screen content, audio and pairing credentials are left out.", "Sends device details, errors and stream statistics to EternalMonitor support. Includes network addresses and the names of displays. Mac, user, iPhone and iPad names are removed. Screen content, audio and pairing credentials are left out."), 64.0, |ui| { widgets::toggle(ui, &mut upload, "Automatically share diagnostics"); });
            if upload != crate::telemetry::enabled() { crate::telemetry::set_enabled(upload); }
            ui.label(muted(crate::telemetry::summary()));
        });
        ui.add_space(GAP - 6.0);

        self.troubleshooting_section(ui, snap);
        ui.add_space(GAP - 6.0);

        // ── About ───────────────────────────────────────────────────────────
        widgets::section_label(ui, tr("About"));
        widgets::card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let (rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                self.paint_logo(ui.painter(), rect);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(heading("EternalMonitor"));
                    let about = format!(
                        "{} · Built by Sideband Studio",
                        trf(
                            "Version {version}",
                            &[("version", env!("CARGO_PKG_VERSION"))]
                        )
                    );
                    let response = ui.label(muted(&about));
                    widgets::automation_id(&response, &about);
                });
            });
            ui.add_space(10.0);
            let mut feedback = false;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 18.0;
                widgets::link(ui, "sideband.studio", "https://sideband.studio");
                widgets::link(
                    ui,
                    tr("Source code"),
                    "https://github.com/sidebandstudio/EternalMonitor",
                );
                feedback = widgets::link_button(ui, tr("Send feedback"), super::icons::Icon::Mail)
                    .clicked();
                widgets::link(ui, "hello@sideband.studio", "mailto:hello@sideband.studio");
            });
            if feedback {
                self.open_feedback();
            }
        });
        ui.add_space(4.0);
        self.star_card(ui);
    }

    /// The stream, this PC's address and code, and the cable.
    fn connection_section(&mut self, ui: &mut Ui, snap: &StatsSnapshot, client: &ClientSnapshot) {
        let platform = self.platform;
        let online = snap.online();
        let (code, required, paused) = {
            let pairing = self.control.shared.pairing.lock();
            (
                format!("{:06}", pairing.code()),
                pairing.required,
                pairing.code_pairing_paused(Instant::now()),
            )
        };
        let (mut command, mut copy, mut rotate, mut resume) = (None, false, false, false);
        widgets::section_label(ui, tr("Connection"));
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            let state = StreamState::of(snap, client);
            let buttons = state.header_commands();
            let width = buttons
                .iter()
                .map(|&button| {
                    let (icon, label, _) = header_button(button);
                    widgets::button_width(ui, Some(icon), label) + 8.0
                })
                .sum();
            widgets::setting_row(ui, tr("Streaming"), streaming_text(platform, state), width, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for &button in buttons {
                    let (icon, label, tone) = header_button(button);
                    if widgets::button(ui, tone, Some(icon), label).clicked() {
                        command = Some(button);
                    }
                }
            });
            widgets::divider(ui);
            let copied = self.recently_copied(Copied::Address);
            let address = if online {
                match home_address(&self.address_hint, &snap.listen_addr) {
                    Some(home) => match platform {
                        Platform::Windows => format!(
                            "If that doesn't connect and your iPad is on the same network as this PC, use {home} as the PC address."
                        ),
                        Platform::Mac => format!(
                            "If that doesn't connect and your device is on the same network as this Mac, use {home} as the address."
                        ),
                    },
                    None => platform
                        .says(
                            tr("For typing into the iPad by hand."),
                            tr("For typing into your device by hand."),
                        )
                        .to_string(),
                }
            } else {
                platform
                    .says(
                        "No network found. Connect this PC to Wi-Fi or Ethernet, or use a USB cable.",
                        "No network found. Connect this Mac to Wi-Fi or Ethernet, or use a USB cable.",
                    )
                    .to_string()
            };
            widgets::setting_row(ui, tr("Address"), &address, 230.0, |ui| {
                if online {
                    let (icon, tip) = if copied {
                        (Icon::Check, tr("Copied"))
                    } else {
                        (Icon::Copy, tr("Copy address"))
                    };
                    copy = widgets::icon_button(ui, icon, tip).clicked();
                    ui.label(mono(&snap.listen_addr, 14.0));
                }
            });
            widgets::divider(ui);
            let text = match (required, paused) {
                (false, _) => tr("Not needed while pairing is off.").to_string(),
                (true, Some(left)) => code_pairing_paused_text(left, snap.usb_service_reachable),
                (true, None) => platform
                    .says(
                        tr("A new iPad on Wi-Fi types it once."),
                        tr("A new iPhone or iPad on Wi-Fi types it once."),
                    )
                    .to_string(),
            };
            widgets::setting_row(ui, tr("Pairing code"), &text, 180.0, |ui| {
                if required && paused.is_some() {
                    resume =
                        widgets::button(ui, Tone::Secondary, None, tr("Show a new code")).clicked();
                } else if required {
                    rotate = widgets::icon_button(ui, Icon::Refresh, tr("New code")).clicked();
                    ui.label(mono(format!("{} {}", &code[..3], &code[3..]), 16.0));
                }
            });
            widgets::divider(ui);
            let usb = usb_summary(
                platform,
                snap.usb_service_reachable,
                snap.usb_devices,
                &snap.usb_link_state,
                snap.usb_cabled_devices,
                snap.apple_devices_installed,
            );
            let color = if usb.available { ACCENT } else { TEXT_MUTED };
            let text = if self.tablet_mode() && snap.usb_link_state == "Connected" && usb.available
            {
                tr("Your iPad is connected by cable.")
            } else {
                &usb.text
            };
            widgets::icon_row(
                ui,
                Icon::Plug,
                color,
                tr("USB connection"),
                text,
                // Apple Devices is a Windows app; a Mac shows only the badge.
                if usb.available || platform == Platform::Mac {
                    110.0
                } else {
                    170.0
                },
                |ui| {
                    if usb.available || platform == Platform::Mac {
                        widgets::badge(ui, tr(usb.badge), color);
                    } else {
                        apple_devices_action(ui, snap.apple_devices_installed);
                    }
                },
            );
        });
        if let Some(command) = command {
            self.run_header_command(command, snap.stream_start_attempt);
        }
        if copy {
            self.copy(ui.ctx(), Copied::Address, snap.listen_addr.clone());
        }
        if rotate {
            self.new_pairing_code();
        }
        if resume {
            self.resume_code_pairing();
        }
    }
}

fn streaming_text(platform: Platform, state: StreamState) -> &'static str {
    match state {
        StreamState::Off | StreamState::ShuttingDown => platform.says(
            tr("Off. Your iPad can't connect until you start it."),
            tr("Off. Your device can't connect until you start it."),
        ),
        StreamState::Starting | StreamState::Recovering => tr("Starting"),
        StreamState::WaitingForPort => tr("Starts by itself once nothing is in the way."),
        StreamState::Ready => platform.says(
            tr("Ready for your iPad"),
            tr("Ready for your iPhone or iPad"),
        ),
        StreamState::Streaming => platform.says(
            tr("Your iPad is connected."),
            tr("Your device is connected."),
        ),
        StreamState::Paused => tr("Paused"),
    }
}

impl AnalyzerApp {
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
}

/// Under Require pairing while it is off.
pub(super) const PAIRING_OFF_WARNING: &str = "Pairing is off, so any iPad on your network can connect, and use this PC's mouse and keyboard, without a code. Turn it on unless every device on this network is yours.";

const MAC_PAIRING_OFF_WARNING: &str = "Pairing is off, so any iPhone or iPad on your network can connect, and use this Mac's mouse and keyboard, without a code. Turn it on unless every device on this network is yours.";

/// The Video encoder choices in words a user knows: the maker of the
/// graphics card, or the processor.
pub(super) fn choice_label(label: &str) -> String {
    match label {
        "Auto" => "Automatic".into(),
        "NVENC" => "NVIDIA".into(),
        "AMF" => "AMD".into(),
        "QSV" => "Intel".into(),
        "x264" => "Software (processor)".into(),
        other => other.into(),
    }
}

/// A row's description, or which environment variable fixes its value.
pub(super) fn env_or(env: Option<&str>, description: &str) -> String {
    match env {
        Some(name) => format!("Set by {name} on this PC, which wins over this setting."),
        None => description.to_string(),
    }
}

/// What "Match the iPad's resolution" does, and when a change applies: the
/// driver reads the modes when the second screen starts, and restarting
/// the stream keeps the second screen that is already there.
/// What the display choice does, and on Windows 10 that Second screen
/// didn't start there.
pub(super) fn display_description(windows_10: bool) -> &'static str {
    if windows_10 {
        "Mirror shows your main screen. You can also mirror one particular monitor. Second screen works on some Windows 10 PCs. It didn't start on this one, so the iPad shows your main screen instead."
    } else {
        "Mirror shows your main screen. Second screen adds the iPad as an extra screen while it is connected. You can also mirror one particular monitor."
    }
}

impl AnalyzerApp {
    /// The second screen's size for the connected iPad: its own, a smaller
    /// one at the same shape, or a common one in another shape.
    fn resolution_row(&mut self, ui: &mut Ui, matching: bool) {
        let shared = &self.control.shared;
        let menu = crate::capture::vdd_resolution_menu(shared);
        let connected = menu.is_some();
        let (sizes, current, odd) = menu.as_ref().map_or((Vec::new(), None, None), |menu| {
            (menu.sizes.clone(), Some(menu.current), menu.odd)
        });
        let selected_text = current.map_or_else(
            || tr("Native").to_string(),
            |size| resolution_label(size, sizes.first() == Some(&size)),
        );
        let mut clicked = None;
        widgets::setting_row(
            ui,
            tr("Resolution"),
            resolution_description(matching, connected),
            220.0,
            |ui| {
                ui.add_enabled_ui(matching && !sizes.is_empty(), |ui| {
                    let combo =
                        widgets::combo(ui.id().with("vdd-resolution"), &selected_text, 200.0)
                            // Ten sizes and the display's own all in view,
                            // where the window has the room.
                            .height(460.0)
                            .show_ui(ui, |ui| {
                                ui.set_min_width(200.0);
                                for (index, &size) in sizes.iter().enumerate() {
                                    let label = resolution_label(size, index == 0);
                                    // The size the display is at, outside the
                                    // list: shown, not offered.
                                    let entry = ui.add_enabled_ui(odd != Some(size), |ui| {
                                        ui.selectable_label(current == Some(size), label)
                                    });
                                    if entry.inner.clicked() {
                                        clicked = Some(size);
                                    }
                                }
                            });
                    widgets::name_combo(ui, &combo.response, &selected_text);
                });
            },
        );
        if let Some(size) = clicked {
            crate::capture::click_vdd_resolution(shared, size);
        }
    }
}

/// `2266 × 1488 (native)`, or a common shape's name after its size.
fn resolution_label((width, height): (u32, u32), native: bool) -> String {
    let size = format!("{width} × {height}");
    if native {
        return trf("{size} (native)", &[("size", &size)]);
    }
    let shape = [(16, 9), (16, 10), (4, 3)]
        .into_iter()
        .find(|&(w, h)| width * h == height * w || width * w == height * h);
    match shape {
        Some((w, h)) if height > width => format!("{size} ({h}:{w})"),
        Some((w, h)) => format!("{size} ({w}:{h})"),
        None => size,
    }
}

pub(super) fn resolution_description(matching: bool, connected: bool) -> &'static str {
    if !matching {
        "Used by Second screen. Turn on Match the iPad's resolution to choose one."
    } else if !connected {
        "Used by Second screen. Connect the iPad to choose its size. Each iPad keeps its own."
    } else {
        "Used by Second screen. A smaller size makes everything larger at the same Windows scale, and a little less sharp. Other shapes show with bars. Each iPad keeps the size picked here. One set in Windows lasts for that session."
    }
}

/// What Orientation does, and when a change applies: at once on a second
/// screen that is on, which turns off and on in the new shape.
pub(super) fn orientation_description(matching: bool) -> &'static str {
    if matching {
        "Used by Second screen. Portrait makes it a tall screen, for a chat or a long page, with the iPad held upright. A change turns the second screen off and on again."
    } else {
        "Used by Second screen. Turn on Match the iPad's resolution to choose one."
    }
}

pub(super) fn vdd_match_description(extending: bool) -> &'static str {
    if extending {
        "Makes the second screen exactly as sharp and smooth as the iPad's display. A change applies the next time the second screen starts, when the iPad connects again."
    } else {
        "Used by Second screen. Makes it exactly as sharp and smooth as the iPad's display. A change applies the next time the second screen starts."
    }
}

impl AnalyzerApp {
    /// Mirror / extend / specific monitor. Shared with Settings.
    pub(super) fn display_picker(&mut self, ui: &mut Ui, width: f32) {
        let tablet = self.tablet_mode();
        let automatic = if tablet {
            tr("Main display")
        } else {
            tr(CAPTURE_AUTO_LABEL)
        };
        let mut outputs = self.available_outputs.clone();
        if tablet {
            let managed = self.control.shared.vdd_output.lock();
            outputs.retain(|o| Some(&o.device_name) != managed.as_ref());
        }
        let current = self.chosen_display().to_string();
        let selected_text = if current.is_empty() {
            automatic.to_string()
        } else if current == CAPTURE_VIRTUAL_SENTINEL {
            tr(CAPTURE_VIRTUAL_LABEL).to_string()
        } else if let Some(o) = outputs.iter().find(|o| o.device_name == current) {
            super::format_output_label(o)
        } else {
            trf(
                "{display} (not connected)",
                &[("display", current.rsplit('\\').next().unwrap_or(&current))],
            )
        };
        let mut choice = current.clone();
        let combo = widgets::combo(ui.id().with("capture-display"), &selected_text, width).show_ui(
            ui,
            |ui| {
                ui.set_min_width(width);
                let auto = ui.selectable_label(choice.is_empty(), automatic);
                widgets::automation_id(&auto, automatic);
                if auto.clicked() {
                    choice = String::new();
                }
                if !tablet {
                    // Managed virtual display — created on demand, removed when not in use.
                    let virtual_display = ui.selectable_label(
                        choice == CAPTURE_VIRTUAL_SENTINEL,
                        tr(CAPTURE_VIRTUAL_LABEL),
                    );
                    widgets::automation_id(&virtual_display, tr(CAPTURE_VIRTUAL_LABEL));
                    if virtual_display.clicked() {
                        choice = CAPTURE_VIRTUAL_SENTINEL.to_string();
                    }
                }
                if !outputs.is_empty() {
                    ui.separator();
                }
                for o in &outputs {
                    if ui
                        .selectable_label(choice == o.device_name, super::format_output_label(o))
                        .clicked()
                    {
                        choice = o.device_name.clone();
                    }
                }
            },
        );
        widgets::name_combo(ui, &combo.response, &selected_text);
        if choice != current {
            if tablet {
                self.set_tablet_display(choice);
            } else {
                self.set_capture_display(choice);
                let running = crate::stats::PIPELINE_STATS.lock().pipeline_running;
                self.apply_display(running);
            }
        }
    }
}

pub(super) struct UsbSummary {
    pub text: String,
    pub badge: &'static str,
    pub available: bool,
}

/// What the USB row says. The Apple Devices hint appears only when Apple's
/// device service cannot be reached.
pub(super) fn usb_summary(
    platform: Platform,
    reachable: bool,
    devices: usize,
    link_state: &str,
    cabled: usize,
    installed: bool,
) -> UsbSummary {
    if !reachable && platform == Platform::Mac {
        return UsbSummary {
            text: "USB isn't available right now. Wi-Fi still works.".into(),
            badge: "Unavailable",
            available: false,
        };
    }
    if !reachable {
        let text = match (cabled > 0, installed) {
            (true, true) => "iPad plugged in. Open Apple Devices and keep it running to stream over the cable.",
            (true, false) => "iPad plugged in, but Apple Devices is not installed. Get it from the Microsoft Store to use USB.",
            (false, true) => "Open Apple Devices to use USB. It must stay running while you stream.",
            (false, false) => "Install the Apple Devices app from the Microsoft Store to use USB.",
        };
        return UsbSummary {
            text: text.into(),
            badge: "Unavailable",
            available: false,
        };
    }
    let (text, badge) = match link_state {
        "Connected" => (
            platform
                .says(
                    "An iPad is streaming over the cable.",
                    "Your device is streaming over the cable.",
                )
                .to_string(),
            "Connected",
        ),
        "Waiting for the iPad app" => (
            platform
                .says(
                    "iPad plugged in. Open EternalMonitor on it. If USB is paused, tap Use a cable.",
                    "iPhone or iPad plugged in. Open EternalMonitor on it. If USB is paused, tap Use a cable.",
                )
                .to_string(),
            "Ready",
        ),
        "Waiting for an iPad" => (
            platform
                .says(
                    "Plug in your iPad to connect over USB.",
                    "Plug in your iPhone or iPad to connect over USB.",
                )
                .to_string(),
            "Ready",
        ),
        "Checking Apple device service" => (
            "Checking for Apple's device service…".to_string(),
            "Checking",
        ),
        other => {
            let plugged = match devices {
                0 => platform
                    .says("no iPad plugged in", "no device plugged in")
                    .to_string(),
                1 => "1 device plugged in".to_string(),
                n => format!("{n} devices plugged in"),
            };
            (format!("{other} · {plugged}"), "Ready")
        }
    };
    UsbSummary {
        text,
        badge,
        available: true,
    }
}

/// What the audio row says, and its tint. An audio failure never claims the
/// video stopped.
pub(super) fn audio_summary(
    audio: &crate::audio::AudioStats,
    enabled: bool,
) -> (String, egui::Color32) {
    if let Some(error) = &audio.error {
        return (
            format!("Audio unavailable: {error}. Video continues. Turn Stream PC audio off and on to retry."),
            WARNING,
        );
    }
    if !enabled {
        return (
            "Off. The iPad plays no sound from this PC.".into(),
            TEXT_MUTED,
        );
    }
    if audio.status == "Streaming" {
        let device = if audio.device.is_empty() {
            "PC audio"
        } else {
            audio.device.as_str()
        };
        return (
            format!(
                "Streaming {device} · Opus {:.0} kbps · {:.0} packets/s",
                audio.kbps, audio.packets_per_sec
            ),
            ACCENT,
        );
    }
    if audio.status == crate::audio::DEVICE_IN_USE_STATUS {
        return (
            "Another app is using your speakers on its own. PC audio comes back when it lets go."
                .into(),
            WARNING,
        );
    }
    // The audio stage's idle status names the protocol, not the device.
    if audio.status == "Waiting for client" {
        return ("Starts when an iPad connects.".into(), TEXT_MUTED);
    }
    if audio.device.is_empty() {
        (value_or_unknown(&audio.status).to_string(), TEXT_MUTED)
    } else {
        (format!("{} · {}", audio.status, audio.device), TEXT_MUTED)
    }
}

/// The home network's address, without the port (the iPad has its own Port
/// field), when the shown address is a VPN's or virtual switch's and the
/// home network's is known.
fn home_address(
    hints: &crate::network::HintCache,
    listen_addr: &str,
) -> Option<std::net::Ipv4Addr> {
    let (ip, _port) = listen_addr.rsplit_once(':')?;
    hints.get(ip.parse().ok()?)
}
