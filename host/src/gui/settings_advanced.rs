//! Settings > Advanced: live numbers, and every setting with a number or a
//! technical name. Closed until clicked. Automatic is the app's normal
//! behaviour in every row that has it; a support reply may ask for another.

use std::time::Instant;

use eframe::egui::{self, vec2, Sense, Ui};

use super::home::{code_pairing_paused_text, older_paused_text};
use super::icons::Icon;
use super::renderer;
use super::streaming::header_button;
use super::theme::*;
use super::widgets::{self, Tone};
use super::{
    friendly_codec, AnalyzerApp, ClientSnapshot, Copied, Page, Platform, StatsSnapshot,
    StreamState, CAPTURE_VIRTUAL_SENTINEL, ENCODER_CHOICES,
};
use crate::encoder::input::EncoderInput;
use crate::fix::Problem;
use crate::gpu_preference::{Change, GpuFacts, Preference};
use crate::i18n::{self, join, tr, trf};
use crate::network::ListenOn;
use crate::picture::Picture;
use crate::transport::cable::{self, way::Say};
use crate::transport::usb::{LINK_QUIET, LINK_USED, LINK_WAITS};
use crate::troubleshooting::{WindowDrawing, FULL_PACKET, SMALL_PACKET};
use crate::vdd_settings::Orientation;

/// Every row's choice is this wide, so they line up.
const CHOICE: f32 = 230.0;

/// The bitrates the stream adapts between, offered as limits.
const LIMITS_MBPS: [f32; 11] = [
    4.0, 6.0, 8.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0,
];

impl AnalyzerApp {
    /// The Mac host has no display driver, one encoder and one way to draw its
    /// window, so it leaves those rows out.
    pub(super) fn advanced(&mut self, ui: &mut Ui, snap: &StatsSnapshot, client: &ClientSnapshot) {
        let windows = self.platform == Platform::Windows;
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let header = widgets::fold_row(
                ui,
                tr("Advanced"),
                tr("Live numbers, video, network. Most people never need this."),
                self.advanced_open,
            );
            if header.clicked() {
                self.advanced_open = !self.advanced_open;
                if self.advanced_open {
                    self.refresh_gpu_facts();
                    self.listen_choices = crate::network::listen_choices();
                }
            }
            widgets::fold(ui, "advanced", self.advanced_open, |ui| {
                widgets::rule(ui);
                self.live_numbers(ui, snap, client);
                section(ui, tr("Screen"));
                self.frame_rate_row(ui);
                widgets::rule(ui);
                self.limit_row(ui);
                if self.platform != Platform::Mac {
                    widgets::rule(ui);
                    self.second_screen_size_row(ui);
                    widgets::rule(ui);
                    self.orientation_row(ui);
                    if !self.tablet_mode() {
                        widgets::rule(ui);
                        self.monitor_row(ui);
                    }
                }
                section(ui, tr("Video"));
                self.video_format_row(ui);
                if self.platform != Platform::Mac {
                    widgets::rule(ui);
                    self.encoder_rows(ui, snap);
                }
                if windows {
                    widgets::rule(ui);
                    self.graphics_card_row(ui);
                }
                #[cfg(target_os = "linux")]
                if self.platform == Platform::Linux {
                    widgets::rule(ui);
                    self.linux_card_row(ui);
                }
                section(ui, tr("Network"));
                self.packet_row(ui);
                widgets::rule(ui);
                self.listen_on_row(ui);
                widgets::rule(ui);
                self.connection_rows(ui, snap);
                section(ui, tr("Stream"));
                self.stream_rows(ui, snap, client);
                section(ui, tr("This app"));
                if self.platform != Platform::Mac {
                    self.window_drawing_row(ui);
                    widgets::rule(ui);
                }
                self.update_rows(ui);
                widgets::rule(ui);
                self.reset_row(ui);
                widgets::rule(ui);
                self.about(ui);
            });
        });
    }

    fn live_numbers(&mut self, ui: &mut Ui, snap: &StatsSnapshot, client: &ClientSnapshot) {
        let live = client.viewer().is_some() && !self.tablet_mode();
        let report = client.report.as_ref().filter(|_| live);
        let number = |value: Option<f64>, digits: usize| {
            value.map_or_else(|| "–".to_string(), |value| format!("{value:.digits$}"))
        };
        let delay = report
            .map(|report| f64::from(report.e2e_latency_ms_x10) / 10.0)
            .filter(|&delay| delay > 0.0);
        let numbers = [
            (
                tr("Frame rate"),
                number(
                    report.map(|report| f64::from(report.decode_fps_x10) / 10.0),
                    0,
                ),
                "fps",
            ),
            (tr("Delay"), number(delay, 0), "ms"),
            (
                tr("Lost data"),
                number(self.quality.lost_percent.filter(|_| live), 1),
                "%",
            ),
            (
                tr("Data rate"),
                number(live.then_some(snap.bandwidth_mbps), 1),
                "Mbps",
            ),
        ];
        ui.add_space(11.0);
        ui.columns(numbers.len(), |columns| {
            for (column, (label, value, unit)) in columns.iter_mut().zip(numbers) {
                widgets::metric(column, label, &value, unit, 16.0);
            }
        });
        ui.add_space(11.0);
        widgets::rule(ui);
        let performance = tr("Performance");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr("More numbers"),
            tr("Graphs, and the log to copy when we ask for it."),
            widgets::button_width(ui, None, performance),
            |ui| {
                clicked = widgets::button(ui, Tone::Secondary, None, performance).clicked();
            },
        );
        if clicked {
            self.page = Page::Performance;
        }
    }

    // ── Screen ──────────────────────────────────────────────────────────────

    fn frame_rate_row(&mut self, ui: &mut Ui) {
        let fixed = self.overrides.target_fps.env();
        let current = match fixed {
            Some(_) => self.overrides.target_fps.value,
            None => self.settings_fps_target,
        };
        let picked = choice_row(
            ui,
            tr("Frame rate limit"),
            &env_or(
                self.platform,
                fixed,
                tr("Pictures per second. The iPad can ask for less."),
            ),
            fixed.is_none(),
            current,
            &with_current([30, 60, 90, 120], current),
            |fps| automatic_or(fps == Picture::Automatic.fps(), format!("{fps} fps")),
        );
        if let Some(fps) = picked {
            self.set_fps(fps);
        }
    }

    fn limit_row(&mut self, ui: &mut Ui) {
        let current = self.settings_bitrate_mbps;
        let picked = choice_row(
            ui,
            tr("Quality limit"),
            tr("The most data the picture may use. On a busy network it uses less by itself."),
            true,
            current,
            &with_current(LIMITS_MBPS, current),
            |mbps| {
                automatic_or(
                    mbps == Picture::Automatic.limit_mbps(),
                    format!("{mbps:.0} Mbps"),
                )
            },
        );
        if let Some(mbps) = picked {
            self.set_bitrate_mbps(mbps);
        }
    }

    /// The second screen's size: the iPad's own, a smaller one at its
    /// shape, a common one in another shape, or whatever Windows picks.
    fn second_screen_size_row(&mut self, ui: &mut Ui) {
        let matching = self.settings_vdd_match;
        let menu = crate::capture::vdd_resolution_menu(&self.control.shared);
        #[cfg(target_os = "linux")]
        if let Some(host) = &self.control.shared.linux {
            use crate::capture::linux;
            let portrait = self.settings_vdd_orientation == Orientation::Portrait;
            let turn = |(w, h)| if portrait { (h, w) } else { (w, h) };
            let mut sizes = vec![None];
            let (active, details) = if let Some(menu) = &menu {
                sizes.extend(
                    menu.sizes
                        .iter()
                        .copied()
                        .filter(|&size| Some(size) != menu.odd)
                        .skip(1)
                        .map(Some),
                );
                let selected = (Some(&menu.saved) != menu.sizes.first()).then_some(menu.saved);
                (
                    selected,
                    tr("A smaller size makes everything larger. Each iPad keeps its own."),
                )
            } else {
                sizes.extend(linux::PRESETS.iter().copied().map(turn).map(Some));
                let preset = *host.default_size.lock();
                (
                    preset.map(turn),
                    tr("Choose a preset for new devices. Each device keeps its own size."),
                )
            };
            if let Some(pick) = choice_row(
                ui,
                tr("Second screen size"),
                details,
                true,
                active,
                &sizes,
                |item| match item {
                    None => tr("Match the iPad").to_string(),
                    Some(size) => resolution_label(size),
                },
            ) {
                if let Some(menu) = &menu {
                    if let Some(size) = pick.or_else(|| menu.sizes.first().copied()) {
                        crate::capture::choose_vdd_resolution(&self.control.shared, size);
                    }
                } else {
                    *host.default_size.lock() = pick.map(turn);
                }
                self.set_vdd_match(true);
            }
            return;
        }
        let sizes = menu
            .as_ref()
            .filter(|_| matching)
            .map_or_else(Vec::new, |menu| menu.sizes.clone());
        let odd = menu.as_ref().and_then(|menu| menu.odd);
        let mut options = vec![SecondScreenSize::Ipad];
        options.extend(sizes.iter().skip(1).copied().map(SecondScreenSize::Size));
        options.push(SecondScreenSize::Windows);
        let current = match &menu {
            _ if !matching => SecondScreenSize::Windows,
            Some(menu) if menu.sizes.first() != Some(&menu.current) => {
                SecondScreenSize::Size(menu.current)
            }
            _ => SecondScreenSize::Ipad,
        };
        let on = self.control.shared.vdd_output.lock().is_some();
        let picked = combo_row(
            ui,
            tr("Second screen size"),
            second_screen_size_text(matching, menu.is_some(), on, self.second_screen_turns()),
            true,
            |option| *option == current,
            &options,
            // The size Windows has it at, outside the list: shown, not
            // offered.
            |option| !matches!(option, SecondScreenSize::Size(size) if odd == Some(*size)),
            |option| match option {
                SecondScreenSize::Ipad => match sizes.first() {
                    Some(&size) => trf(
                        "Match the iPad ({size})",
                        &[("size", &resolution_label(size))],
                    ),
                    None => tr("Match the iPad").to_string(),
                },
                SecondScreenSize::Size(size) => resolution_label(*size),
                SecondScreenSize::Windows => tr("Let Windows choose").to_string(),
            },
        );
        match picked {
            Some(SecondScreenSize::Windows) => self.set_vdd_match(false),
            Some(SecondScreenSize::Ipad) if !matching => self.set_vdd_match(true),
            Some(SecondScreenSize::Ipad) => {
                if let Some(&size) = sizes.first() {
                    crate::capture::click_vdd_resolution(&self.control.shared, size);
                }
            }
            Some(SecondScreenSize::Size(size)) => {
                crate::capture::click_vdd_resolution(&self.control.shared, size);
            }
            None => {}
        }
    }

    fn orientation_row(&mut self, ui: &mut Ui) {
        let matching = self.settings_vdd_match;
        let on = self.control.shared.vdd_output.lock().is_some();
        let text = orientation_text(matching, on, self.second_screen_turns());
        let options = [
            (Orientation::Landscape, tr("Landscape")),
            (Orientation::Portrait, tr("Portrait")),
        ];
        let width = widgets::segmented_width(ui, &options.map(|(_, label)| label));
        let mut orientation = self.settings_vdd_orientation;
        widgets::setting_row(ui, tr("Orientation"), text, width, |ui| {
            ui.add_enabled_ui(matching, |ui| {
                widgets::segmented(ui, "orientation", &mut orientation, &options);
            });
        });
        if orientation != self.settings_vdd_orientation {
            self.set_vdd_orientation(orientation);
        }
    }

    /// The monitor Mirror shows. A graphics tablet has its own choice, on the
    /// home page.
    fn monitor_row(&mut self, ui: &mut Ui) {
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux && crate::capture::linux::wayland() {
            let mut choose = false;
            let presence = self.control.shared.presence();
            let live = matches!(presence, crate::control::Presence::Watching { .. })
                && self.screen_mode() == super::ScreenMode::Mirror;
            widgets::setting_row(
                ui,
                tr("Mirror this monitor"),
                tr("Choose a screen in the Wayland sharing dialog when your device connects."),
                120.,
                |ui| {
                    ui.add_enabled_ui(live, |ui| {
                        choose =
                            widgets::button(ui, Tone::Secondary, None, tr("Choose…")).clicked();
                    });
                },
            );
            if let Some(why) = wayland_choose_note(presence, live) {
                widgets::row_note(ui, why, TEXT_MUTED);
            }
            if choose {
                self.restart_stream();
            }
            return;
        }
        let title = tr("Mirror this monitor");
        let text = tr("What the iPad shows with Mirror.");
        let current = self.mirror_display.clone();
        let second = self.control.shared.vdd_output.lock().clone();
        let outputs: Vec<_> = self
            .available_outputs
            .iter()
            .filter(|output| Some(&output.device_name) != second.as_ref())
            .map(|output| {
                (
                    output.device_name.clone(),
                    super::format_output_label(output),
                )
            })
            .collect();
        let label = |name: &str| {
            if name.is_empty() {
                return tr("Main display").to_string();
            }
            outputs
                .iter()
                .find(|(output, _)| output == name)
                .map_or_else(
                    || {
                        let short = name.rsplit('\\').next().unwrap_or(name);
                        trf("{display} (not connected)", &[("display", short)])
                    },
                    |(_, label)| label.clone(),
                )
        };
        let mut options = vec![String::new()];
        options.extend(outputs.iter().map(|(name, _)| name.clone()));
        let (mut refresh, mut picked) = (false, None);
        widgets::setting_row(ui, title, text, CHOICE + 34.0, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            picked = combo(ui, title, &label(&current), |ui| {
                pick(
                    ui,
                    |option| *option == current,
                    &options,
                    |_| true,
                    |name| label(name),
                )
            });
            refresh = widgets::icon_button(ui, Icon::Refresh, tr("Refresh displays")).clicked();
        });
        if refresh {
            self.refresh_outputs();
        }
        match picked {
            Some(display) if display != CAPTURE_VIRTUAL_SENTINEL => {
                self.set_mirror_display(display);
            }
            _ => {}
        }
    }

    // ── Video ───────────────────────────────────────────────────────────────

    fn video_format_row(&mut self, ui: &mut Ui) {
        // The Mac's own encoder reaches its full rate only with HEVC.
        let mac = self.platform == Platform::Mac;
        let fixed = self.overrides.hevc.env();
        let hevc = match fixed {
            Some(_) => self.overrides.hevc.value,
            None => self.settings_hevc_enabled,
        };
        let picked = choice_row(
            ui,
            tr("Video format"),
            &env_or(self.platform, fixed, self.platform.says(
                tr("HEVC is sharper on iPads and graphics cards that can use it. Go back to Automatic if the picture stutters or stays away."),
                tr("HEVC is sharper. Choose H.264 if the picture stutters or stays away."),
            )),
            fixed.is_none(),
            hevc,
            if mac { &[true, false] } else { &[false, true] },
            |hevc| automatic_or(hevc == mac, if hevc { "HEVC" } else { "H.264" }.into()),
        );
        if let Some(hevc) = picked {
            self.set_hevc(hevc);
        }
    }

    fn encoder_rows(&mut self, ui: &mut Ui, snap: &StatsSnapshot) {
        let fixed = self.overrides.encoder.env();
        let mut text =
            tr("Choose another only if the picture stays away or looks broken.").to_string();
        if !snap.codec_name.is_empty() {
            let now = trf(
                "In use: {name}.",
                &[("name", &friendly_codec(&snap.codec_name))],
            );
            text = join(&[&text, &now]);
        }
        let text = env_or(self.platform, fixed, &text);
        let title = tr("Video encoder");
        let mut picked = None;
        widgets::setting_row(ui, title, &text, CHOICE, |ui| {
            ui.add_enabled_ui(fixed.is_none(), |ui| {
                let current = self.settings_encoder_choice.as_str();
                let shown = match fixed {
                    Some(_) => ENCODER_CHOICES
                        .iter()
                        .find(|(_, ffmpeg)| {
                            Some(*ffmpeg) == self.overrides.encoder.value.as_deref()
                        })
                        .map_or_else(
                            || self.overrides.encoder.value.clone().unwrap_or_default(),
                            |(label, _)| choice_label(label),
                        ),
                    None => choice_label(current),
                };
                let options = ENCODER_CHOICES.iter();
                #[cfg(target_os = "linux")]
                let options = options.filter(|(label, name)| {
                    self.platform != Platform::Linux
                        || *label == current
                        || crate::gpu::linux::offered(name)
                });
                let options = options.map(|(label, _)| *label);
                picked = combo(ui, title, &shown, |ui| {
                    pick(
                        ui,
                        |option| *option == current,
                        &options.collect::<Vec<_>>(),
                        |_| true,
                        |label| choice_label(label),
                    )
                });
            });
        });
        if let Some(choice) = picked {
            self.set_encoder_choice(choice);
        }
        widgets::rule(ui);

        let fixed = self.overrides.encoder_input.env();
        let input = match fixed {
            Some(_) => self.overrides.encoder_input.value,
            None => self.settings_encoder_input,
        };
        let mut inputs = vec![
            EncoderInput::Automatic,
            EncoderInput::Bgra,
            EncoderInput::Yuv420,
        ];
        // Auto, BGRA whenever the encoder takes it, is still shown to
        // whoever picked it.
        if input == EncoderInput::Auto {
            inputs.insert(1, EncoderInput::Auto);
        }
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux
            && input != EncoderInput::Bgra
            && !crate::gpu::linux::offered("h264_nvenc")
        {
            inputs.retain(|mode| *mode != EncoderInput::Bgra);
        }
        let picked = choice_row(
            ui,
            tr("Encoder input"),
            &env_or(
                self.platform,
                fixed,
                tr("Choose another only if the colors are wrong or the picture stays away."),
            ),
            fixed.is_none(),
            input,
            &inputs,
            |input| match input {
                EncoderInput::Automatic => tr("Automatic").to_string(),
                EncoderInput::Auto => "Auto".to_string(),
                EncoderInput::Bgra => "BGRA".to_string(),
                EncoderInput::Yuv420 => "YUV420".to_string(),
            },
        );
        if let Some(input) = picked {
            self.set_encoder_input(input);
        }
    }

    #[cfg(target_os = "linux")]
    fn linux_card_row(&mut self, ui: &mut Ui) {
        let title = tr("Graphics card");
        let mut options = vec![(None, tr("Automatic").to_owned())];
        options.extend(
            crate::gpu::linux::choices()
                .into_iter()
                .map(|(key, name)| (Some(key), name)),
        );
        let saved = &self.linux_graphics_card;
        if options.len() == 1 && saved.is_none() {
            let devices = crate::gpu::adapter_names();
            let text = if devices.is_empty() {
                tr("Linux didn't list a graphics card.").to_owned()
            } else {
                devices.join(", ")
            };
            widgets::setting_row(ui, title, &text, 0., |_| {});
        } else {
            if !options.iter().any(|(id, _)| id == saved) {
                options.push((saved.clone(), tr("Unavailable").to_owned()));
            }
            if let Some((selection, _)) = combo_row(
                ui, title,
                tr("Choose a card for the window and automatic video encoding. If it isn't available, the app picks another."),
                true,
                |(id, _)| id == saved,
                &options,
                |_| true,
                |(_, label)| label.clone(),
            ) {
                self.linux_graphics_card = selection;
                self.persist_settings();
            }
        }
        if self.linux_graphics_card != self.linux_graphics_at_launch && self.restart_app_row(ui) {
            self.restart_now(crate::relaunch::Reason::GraphicsCard);
        }
        self.gpu_error_line(ui);
    }

    fn graphics_card_row(&mut self, ui: &mut Ui) {
        let facts = self.control.shared.gpu_facts.lock().clone();
        let record = self.control.shared.gpu_switch.lock().clone();
        let current = crate::gpu_preference::preference_in(self.gpu_value.as_deref())
            .map_or(Some(Preference::Automatic), Preference::from_value);
        let shown = match &self.gpu_choice {
            Some(Change::Set(preference)) => Some(*preference),
            Some(Change::Restore(value)) => crate::gpu_preference::preference_in(value.as_deref())
                .map_or(Some(Preference::Automatic), Preference::from_value),
            None => current,
        };
        let title = tr("Graphics card");
        let text = graphics_card_description(facts.as_ref());
        let mut picked = None;
        match facts.as_ref().filter(|facts| facts.has_choice()) {
            Some(facts) => widgets::setting_row(ui, title, &text, CHOICE, |ui| {
                let selected = shown.map_or_else(
                    || tr("Chosen in Windows Settings").to_string(),
                    |preference| gpu_option_label(facts, preference),
                );
                picked = combo(ui, title, &selected, |ui| {
                    pick(
                        ui,
                        |option| Some(*option) == shown,
                        &[
                            Preference::Automatic,
                            Preference::PowerSaving,
                            Preference::HighPerformance,
                        ],
                        |_| true,
                        |option| gpu_option_label(facts, *option),
                    )
                });
            }),
            None => widgets::setting_row(ui, title, &text, 0.0, |_| {}),
        }
        if let Some(preference) = picked {
            self.choose_graphics_card(preference);
        }
        for line in facts.iter().flat_map(wiring_lines) {
            widgets::row_note(ui, &line, TEXT_MUTED);
        }
        if record.as_ref().is_some_and(|record| record.failed) {
            widgets::row_note(
                ui,
                tr("The last change didn't help. Another app is probably choosing the card."),
                WARNING,
            );
        }
        if self.gpu_choice.is_some() && self.restart_app_row(ui) {
            self.apply_graphics_card();
        }
        self.gpu_error_line(ui);
    }

    /// For a choice that applies when EternalMonitor starts again.
    fn restart_app_row(&self, ui: &mut Ui) -> bool {
        let label = tr("Restart EternalMonitor");
        let clicked = widgets::button(ui, Tone::Primary, Some(Icon::Refresh), label).clicked();
        ui.add_space(12.0);
        clicked
    }

    // ── Network ─────────────────────────────────────────────────────────────

    fn packet_row(&mut self, ui: &mut Ui) {
        let fixed = self.overrides.max_dgram.env();
        let small = match fixed {
            Some(_) => self.overrides.max_dgram.value < FULL_PACKET,
            None => self.settings_packet_size < u32::from(FULL_PACKET),
        };
        let picked = choice_row(
            ui,
            tr("Packet size"),
            &env_or(
                self.platform,
                fixed,
                tr("Choose Smaller if the picture breaks up over a VPN or a phone's hotspot."),
            ),
            fixed.is_none(),
            small,
            &[false, true],
            |small| {
                if small {
                    tr("Smaller")
                } else {
                    tr("Automatic")
                }
                .to_string()
            },
        );
        if let Some(small) = picked {
            self.set_packet_size(u32::from(if small { SMALL_PACKET } else { FULL_PACKET }));
        }
    }

    fn listen_on_row(&mut self, ui: &mut Ui) {
        let current = self.control.shared.listen_on.lock().clone();
        let mut choices = vec![ListenOn::All, ListenOn::Tailscale];
        choices.extend(
            self.listen_choices
                .adapters
                .iter()
                // Tailscale's own adapter is the choice above.
                .filter(|(_, ip)| Some(*ip) != self.listen_choices.tailscale)
                .map(|(name, _)| ListenOn::Adapter(name.clone())),
        );
        if !choices.contains(&current) {
            choices.push(current.clone());
        }
        let picked = combo_row(
            ui,
            tr("Listen on"),
            tr("The network iPads connect over. A cable always works."),
            true,
            |choice| *choice == current,
            &choices,
            |_| true,
            |choice| listen_on_label(choice, &self.listen_choices),
        );
        if self.listen_choices.ip(&current).is_none() {
            widgets::row_note(
                ui,
                tr("That network isn't connected. Until it is, use a cable."),
                WARNING,
            );
        }
        if let Some(choice) = picked {
            self.set_listen_on(choice);
        }
    }

    /// This PC's address and code, and the cable.
    fn connection_rows(&mut self, ui: &mut Ui, snap: &StatsSnapshot) {
        let platform = self.platform;
        let online = snap.online();
        let copied = self.recently_copied(Copied::Address);
        let address = if online {
            match home_address(&self.address_hint, &snap.listen_addr) {
                Some(home) => trf(
                    "If it doesn't connect and both are on the same network, use {address}.",
                    &[("address", &home.to_string())],
                ),
                None => tr("For typing into the iPad by hand.").to_string(),
            }
        } else {
            tr("Connect it to Wi-Fi or Ethernet, or plug your iPad in with a cable.").to_string()
        };
        let mut copy = false;
        widgets::setting_row(ui, tr("Address"), &address, CHOICE, |ui| {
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
        if copy {
            self.copy(ui.ctx(), Copied::Address, snap.listen_addr.clone());
        }
        widgets::rule(ui);

        let (code, needed, paused, older) = {
            let pairing = self.control.shared.pairing.lock();
            (
                format!("{:06}", pairing.code()),
                // A private connection starts with it, whatever that switch says.
                pairing.required || pairing.is_private(),
                pairing.code_pairing_paused(Instant::now()),
                pairing.older_paused(Instant::now()),
            )
        };
        let text = match (needed, paused) {
            (false, _) => tr("Not needed. Ask new iPads for a code is off.").to_string(),
            (true, Some(left)) => code_pairing_paused_text(left, snap.usb_service_reachable),
            (true, None) if older.is_some() => older_paused_text(older.unwrap_or_default()),
            (true, None) => tr("A new iPad on Wi-Fi types it once.").to_string(),
        };
        let (mut rotate, mut resume, mut show) = (false, false, false);
        let open = {
            let now = Instant::now();
            let mut pairing = self.control.shared.pairing.lock();
            if needed && paused.is_none() && widgets::in_front(ui) {
                pairing.code_is_shown(now);
            }
            pairing.code_counts(now)
        };
        widgets::setting_row(ui, tr("Pairing code"), &text, 180.0, |ui| {
            if needed && paused.is_some() {
                resume =
                    widgets::button(ui, Tone::Secondary, None, tr("Show a new code")).clicked();
            } else if needed && !open {
                show = widgets::button(ui, Tone::Secondary, None, tr("Show the code")).clicked();
            } else if needed {
                rotate = widgets::icon_button(ui, Icon::Refresh, tr("New code")).clicked();
                ui.label(mono(format!("{} {}", &code[..3], &code[3..]), 16.0));
            }
        });
        if resume || rotate && older.is_some() {
            self.resume_code_pairing();
        } else if rotate {
            self.new_pairing_code();
        }
        if show {
            let mut pairing = self.control.shared.pairing.lock();
            pairing.code_is_shown(Instant::now());
        }
        widgets::rule(ui);

        let usb = usb_summary(
            platform,
            snap.usb_service_reachable,
            snap.usb_devices,
            &snap.usb_link_state,
            snap.usb_cabled_devices > 0,
            &snap.cable,
        );
        let color = if usb.available { ACCENT } else { TEXT_MUTED };
        let mut fix = false;
        widgets::setting_row(ui, tr("USB connection"), &usb.text, 170.0, |ui| {
            if snap.cable.say != Say::Failed {
                widgets::badge(ui, tr(usb.badge), color);
            } else if widgets::button(ui, Tone::Secondary, None, tr("Fix it")).clicked() {
                fix = true;
            }
        });
        if fix {
            self.fix_a_problem(Some(Problem::Cable));
        }
    }

    // ── Stream ──────────────────────────────────────────────────────────────

    fn stream_rows(&mut self, ui: &mut Ui, snap: &StatsSnapshot, client: &ClientSnapshot) {
        let state = StreamState::of(snap, client);
        let buttons = state.header_commands();
        let width = buttons
            .iter()
            .map(|&button| {
                let (icon, label, _) = header_button(button);
                widgets::button_width(ui, Some(icon), label) + 8.0
            })
            .sum();
        let mut command = None;
        widgets::setting_row(ui, tr("Streaming"), streaming_text(state), width, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for &button in buttons {
                let (icon, label, tone) = header_button(button);
                if widgets::button(ui, tone, Some(icon), label).clicked() {
                    command = Some(button);
                }
            }
        });
        if let Some(command) = command {
            self.run_header_command(command, snap.stream_start_attempt);
        }
        widgets::rule(ui);

        let enabled = self
            .control
            .shared
            .audio_enabled
            .load(std::sync::atomic::Ordering::SeqCst);
        let mut audio = enabled;
        let (text, color) = audio_summary(self.platform, &snap.audio, enabled);
        let (text, note) = if color == WARNING {
            (String::new(), Some(text))
        } else {
            (text, None)
        };
        let title = self.platform.says(tr("PC audio"), tr("Mac audio"));
        let name = self
            .platform
            .says("Stream PC audio", tr("Stream Mac audio"));
        widgets::setting_row(ui, title, &text, 64.0, |ui| {
            widgets::toggle(ui, &mut audio, name);
        });
        if let Some(note) = note {
            if snap.audio.error.is_some() {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    let text = ui.label(muted(note.as_str()).color(WARNING));
                    widgets::automation_id(&text, &note);
                    self.sound_again(ui);
                });
                ui.add_space(8.0);
            } else {
                widgets::row_note(ui, &note, WARNING);
            }
        }
        if audio != enabled {
            self.set_stream_audio(audio);
        }
    }

    // ── This app ────────────────────────────────────────────────────────────

    fn window_drawing_row(&mut self, ui: &mut Ui) {
        let fixed = self.overrides.window.env();
        let status = renderer::status().unwrap_or_default();
        let choices = match self.platform {
            #[cfg(target_os = "linux")]
            Platform::Linux => [
                WindowDrawing::Automatic,
                WindowDrawing::Vulkan,
                WindowDrawing::OpenGl,
                WindowDrawing::Software,
            ],
            _ => [
                WindowDrawing::Automatic,
                WindowDrawing::Dx12,
                WindowDrawing::Vulkan,
                WindowDrawing::Warp,
            ],
        };
        let picked = choice_row(
            ui,
            tr("Window drawing"),
            &env_or(
                self.platform,
                fixed,
                tr("Choose another only if this window stays blank or closes as it opens."),
            ),
            fixed.is_none(),
            self.settings_window_drawing,
            &choices,
            |drawing| window_drawing_label(drawing).to_string(),
        );
        if let Some(drawing) = picked {
            self.set_window_drawing(drawing);
        }
        for line in drawing_status_lines(&status, self.settings_window_drawing) {
            widgets::row_note(ui, &line, TEXT_MUTED);
        }
        if status.avoiding && fixed.is_none() {
            widgets::row_note(
                ui,
                tr("One way of drawing failed at a start and isn't used now."),
                TEXT_MUTED,
            );
            if widgets::quiet_link(ui, tr("Try it again")).clicked() {
                renderer::reset_avoidance();
            }
            ui.add_space(11.0);
        }
        let waiting = self.settings_window_drawing != status.choice || status.reset_pending;
        if fixed.is_none() && waiting && self.restart_app_row(ui) {
            self.restart_now(crate::relaunch::Reason::Settings);
        }
        if self.restart_refused == Some(crate::relaunch::Reason::Settings) {
            self.handoff_line(ui, crate::handoff::Handoff::Update);
        }
    }

    fn reset_row(&mut self, ui: &mut Ui) {
        let reset = tr("Reset");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr("Set everything to Automatic"),
            tr("Each choice under Advanced that has Automatic goes back to it."),
            widgets::button_width(ui, None, reset),
            |ui| {
                clicked = widgets::button(ui, Tone::Secondary, None, reset).clicked();
            },
        );
        if clicked {
            self.reset_advanced();
        }
    }

    fn about(&mut self, ui: &mut Ui) {
        ui.add_space(14.0);
        self.load_logo(ui.ctx());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let (rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
            self.paint_logo(ui.painter(), rect);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(heading(crate::build_identity::NAME));
                widgets::wrapped(ui, tr("Built by Sideband Studio"), muted);
            });
        });
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            widgets::link(ui, "sideband.studio", "https://sideband.studio");
            widgets::link(
                ui,
                tr("Source code"),
                "https://github.com/sidebandstudio/EternalMonitor",
            );
            widgets::link(ui, "hello@sideband.studio", "mailto:hello@sideband.studio");
        });
        ui.add_space(12.0);
        self.star_card(ui);
        ui.add_space(16.0);
    }

    /// A stream change waits for a restart. At the foot of the window, so
    /// the rows someone is working in stay where they are.
    pub(super) fn restart_bar(&mut self, ui: &mut Ui) {
        if !self.restart_pending {
            return;
        }
        let body = tr("Your iPad reconnects by itself.");
        let mut restart = false;
        egui::Panel::bottom("restart")
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(SURFACE_RAISED)
                    .stroke(egui::Stroke::new(1.0, BORDER_STRONG)),
            )
            .show(ui, |ui| {
                let side = super::page_side(ui.available_width());
                let page = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                    let shown = widgets::appear(ui, ui.id().with("restart"), 0.16);
                    ui.set_opacity(shown);
                    let label = tr("Restart now");
                    widgets::setting_row(
                        ui,
                        tr("Restart the stream to use your changes"),
                        body,
                        widgets::button_width(ui, None, label),
                        |ui| {
                            restart = widgets::button(ui, Tone::Primary, None, label).clicked();
                        },
                    );
                });
            });
        if restart {
            self.restart_stream();
        }
    }
}

/// A heading between Advanced's rows.
fn section(ui: &mut Ui, title: &str) {
    widgets::rule(ui);
    ui.add_space(16.0);
    let heading = ui.label(muted(title).family(medium()));
    widgets::automation_id(&heading, title);
    ui.add_space(-2.0);
}

/// A combo box in a row, [`CHOICE`] wide, named by the row's title.
fn combo<R>(
    ui: &mut Ui,
    title: &str,
    shown: &str,
    options: impl FnOnce(&mut Ui) -> Option<R>,
) -> Option<R> {
    let width = CHOICE - 10.0;
    let combo = widgets::combo(ui.id().with(title), shown, width)
        // Every size of a second screen in view, where there is room.
        .height(460.0)
        .show_ui(ui, |ui| {
            ui.set_min_width(width);
            options(ui)
        });
    widgets::name_combo(ui, &combo.response, shown);
    combo.inner.flatten()
}

/// The options of a [`combo`], and the one clicked that wasn't chosen yet.
fn pick<T: Clone>(
    ui: &mut Ui,
    chosen: impl Fn(&T) -> bool,
    options: &[T],
    offered: impl Fn(&T) -> bool,
    label: impl Fn(&T) -> String,
) -> Option<T> {
    let mut picked = None;
    for option in options {
        let label = label(option);
        let entry = ui.add_enabled_ui(offered(option), |ui| {
            let entry = egui::Button::selectable(chosen(option), &label);
            let entry = widgets::menu_item(ui, entry);
            widgets::automation_id(&entry, &label);
            entry
        });
        if entry.inner.clicked() && !chosen(option) {
            picked = Some(option.clone());
        }
    }
    picked
}

/// A row with a [`combo`] of `options`, and the one newly picked.
#[allow(clippy::too_many_arguments)]
fn combo_row<T: Clone>(
    ui: &mut Ui,
    title: &str,
    text: &str,
    enabled: bool,
    chosen: impl Fn(&T) -> bool,
    options: &[T],
    offered: impl Fn(&T) -> bool,
    label: impl Fn(&T) -> String,
) -> Option<T> {
    let shown = options
        .iter()
        .find(|option| chosen(option))
        .map(&label)
        .unwrap_or_default();
    let mut picked = None;
    widgets::setting_row(ui, title, text, CHOICE, |ui| {
        ui.add_enabled_ui(enabled, |ui| {
            picked = combo(ui, title, &shown, |ui| {
                pick(ui, chosen, options, offered, label)
            });
        });
    });
    picked
}

/// [`combo_row`] for a plain value.
fn choice_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    title: &str,
    text: &str,
    enabled: bool,
    current: T,
    options: &[T],
    label: impl Fn(T) -> String,
) -> Option<T> {
    combo_row(
        ui,
        title,
        text,
        enabled,
        |option| *option == current,
        options,
        |_| true,
        |option| label(*option),
    )
}

/// The `offered` values, and the one set if it is another.
fn with_current<T: PartialOrd + Copy, const N: usize>(offered: [T; N], current: T) -> Vec<T> {
    let mut options = offered.to_vec();
    if !options.contains(&current) {
        let at = options.partition_point(|option| *option < current);
        options.insert(at, current);
    }
    options
}

/// `value`, or for the app's own choice "Automatic (value)".
fn automatic_or(automatic: bool, value: String) -> String {
    if automatic {
        trf("Automatic ({value})", &[("value", &value)])
    } else {
        value
    }
}

#[derive(Clone, PartialEq)]
enum SecondScreenSize {
    Ipad,
    Size((u32, u32)),
    /// The driver's own list, of which Windows picks one.
    Windows,
}

fn streaming_text(state: StreamState) -> &'static str {
    match state {
        StreamState::Off | StreamState::ShuttingDown => {
            tr("Off. Your iPad can't connect until you start it.")
        }
        StreamState::Starting | StreamState::Recovering => tr("Starting"),
        StreamState::WaitingForPort => tr("Starts by itself once nothing is in the way."),
        StreamState::Ready => tr("Ready for your iPad"),
        StreamState::Streaming => tr("Your iPad is connected."),
        StreamState::Paused => tr("Paused"),
    }
}

/// The Video encoder choices in words a user knows: the maker of the
/// graphics card, or the processor.
pub(super) fn choice_label(label: &str) -> String {
    match label {
        "Auto" => tr("Automatic"),
        "NVENC" => "NVIDIA",
        "AMF" => "AMD",
        "QSV" => "Intel",
        "x264" => tr("Processor"),
        other => other,
    }
    .into()
}

/// A row's description, or which environment variable fixes its value.
fn env_or(platform: Platform, env: Option<&str>, description: &str) -> String {
    let computer = platform.says("PC", "Mac");
    match env {
        Some(name) => {
            format!("Set by {name} on this {computer}, which wins over this setting.")
        }
        None => description.to_string(),
    }
}

/// `2266 × 1488`, with a common shape's name after it.
fn resolution_label((width, height): (u32, u32)) -> String {
    let size = format!("{width} × {height}");
    let shape = [(16, 9), (16, 10), (4, 3)]
        .into_iter()
        .find(|&(w, h)| width * h == height * w || width * w == height * h);
    match shape {
        Some((w, h)) if height > width => format!("{size} ({h}:{w})"),
        Some((w, h)) => format!("{size} ({w}:{h})"),
        None => size,
    }
}

/// What Second screen size does and when a change applies: a size picked
/// for the iPad at once, on a second screen that has the iPad's sizes and so
/// `turns`. Going to and from Windows' own sizes only when the second screen
/// starts, since the driver reads its sizes then.
pub(super) fn second_screen_size_text(
    matching: bool,
    connected: bool,
    on: bool,
    turns: bool,
) -> &'static str {
    match (matching, connected) {
        _ if on && !(matching && turns) => tr(
            "Match the iPad is sharpest. A change here waits until the second screen starts again.",
        ),
        (false, _) => tr("Match the iPad is sharpest."),
        (true, false) => tr("Connect your iPad to see other sizes."),
        (true, true) => tr("A smaller size makes everything larger. Each iPad keeps its own."),
    }
}

/// What Orientation does and when a change applies: at once on a second
/// screen that `turns`, otherwise at its next start.
pub(super) fn orientation_text(matching: bool, on: bool, turns: bool) -> &'static str {
    if !matching {
        tr("Choose Match the iPad above to use this.")
    } else if on && !turns {
        tr("Portrait is a tall second screen. Used when the second screen starts again.")
    } else {
        tr("Portrait is a tall second screen, for an iPad held upright.")
    }
}

pub(super) struct UsbSummary {
    pub text: String,
    pub badge: &'static str,
    pub available: bool,
}

/// What the USB row says. Something is `cabled`: plugged in, and not reached.
/// That may be an iPad that connects, or that `failed` to, but also one
/// nobody takes, or an iPhone that charges.
pub(super) fn usb_summary(
    platform: Platform,
    reachable: bool,
    devices: usize,
    link_state: &str,
    cabled: bool,
    cable: &cable::View,
) -> UsbSummary {
    if !reachable && platform == Platform::Linux {
        return UsbSummary {
            text: tr("Install and start usbmuxd, then reconnect your iPad. Wi-Fi works without this service.").into(),
            badge: "Unavailable",
            available: false,
        };
    }
    if !reachable && platform == Platform::Mac {
        return UsbSummary {
            text: tr("A cable doesn't work right now. Wi-Fi still does.").into(),
            badge: "Unavailable",
            available: false,
        };
    }
    let failed = cable.say.failed();
    if failed || devices == 0 && cabled && cable.trying {
        let (text, badge) = i18n::about_device(i18n::Device::of(cable.iphone), || {
            if failed {
                (
                    tr("Your iPad is plugged in, but the cable didn't connect."),
                    "Unavailable",
                )
            } else {
                (
                    tr("Your iPad is plugged in. The cable is connecting."),
                    "Checking",
                )
            }
        });
        return UsbSummary {
            text: text.into(),
            badge,
            available: false,
        };
    }
    // Nothing has to run for an iPad that isn't here.
    let link_state = if reachable {
        link_state
    } else {
        "Waiting for an iPad"
    };
    let (text, badge) = match link_state {
        LINK_QUIET => (
            tr("Your iPad is plugged in. Tap Use the cable on it."),
            "Ready",
        ),
        LINK_USED => (tr("Your iPad is connected by cable."), "Connected"),
        LINK_WAITS => (
            tr("Your iPad is plugged in. Open EternalMonitor on it."),
            "Ready",
        ),
        "Waiting for an iPad" => (tr("Plug in your iPad to use a cable."), "Ready"),
        "Checking Apple device service" => (tr("Looking for a cable."), "Checking"),
        other => {
            let plugged = match devices {
                0 => platform
                    .says("no iPad plugged in", "no device plugged in")
                    .to_string(),
                1 => "1 device plugged in".to_string(),
                n => format!("{n} devices plugged in"),
            };
            return UsbSummary {
                text: format!("{other} · {plugged}"),
                badge: "Ready",
                available: true,
            };
        }
    };
    UsbSummary {
        text: text.into(),
        badge,
        available: true,
    }
}

/// What the audio row says, and its tint. An audio failure never claims the
/// video stopped.
pub(super) fn audio_summary(
    platform: Platform,
    audio: &crate::audio::AudioStats,
    enabled: bool,
) -> (String, egui::Color32) {
    if audio.error.is_some() {
        return (tr("The sound stopped working.").into(), WARNING);
    }
    if !enabled {
        let off = platform.says(
            tr("Off. Sound plays on this PC."),
            tr("Off. Sound plays on this Mac."),
        );
        return (off.to_string(), TEXT_MUTED);
    }
    if audio.status == "Streaming" {
        let playing = tr("Playing on your iPad");
        let text = if audio.device.is_empty() {
            playing.to_owned()
        } else {
            format!("{playing} · {}", audio.device)
        };
        return (text, ACCENT);
    }
    if audio.status == crate::audio::DEVICE_IN_USE_STATUS {
        return (
            tr("Another app is using your speakers. The sound comes back when it lets go.").into(),
            WARNING,
        );
    }
    // The audio stage's idle status names the protocol, not the device.
    if audio.status == "Waiting for client" {
        let starts = tr("Starts when your iPad connects.");
        return (starts.into(), TEXT_MUTED);
    }
    if audio.status == "Stopped" {
        return (tr("Stopped").into(), TEXT_MUTED);
    }
    if audio.device.is_empty() {
        (
            super::value_or_unknown(&audio.status).to_string(),
            TEXT_MUTED,
        )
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

/// A card's name without trademark marks, for buttons and short lines.
pub(super) fn short_gpu_name(name: &str) -> String {
    let name = name
        .replace("(TM)", "")
        .replace("(R)", "")
        .replace("(tm)", "");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = name
        .strip_suffix(" Graphics")
        .or_else(|| name.strip_suffix(" GPU"))
        .unwrap_or(&name)
        .trim();
    trimmed.to_string()
}

/// One graphics card choice, naming the card it selects on this PC.
pub(super) fn gpu_option_label(facts: &GpuFacts, preference: Preference) -> String {
    let card = facts
        .card_for(preference)
        .map(|card| short_gpu_name(&card.name));
    match (preference, card) {
        (Preference::Automatic, _) => tr("Automatic").to_string(),
        (Preference::PowerSaving, None) => tr("Power saving").to_string(),
        (Preference::PowerSaving, Some(card)) => trf("Power saving ({card})", &[("card", &card)]),
        (Preference::HighPerformance, None) => tr("High performance").to_string(),
        (Preference::HighPerformance, Some(card)) => {
            trf("High performance ({card})", &[("card", &card)])
        }
    }
}

pub(super) fn graphics_card_description(facts: Option<&GpuFacts>) -> String {
    match facts {
        Some(facts) if facts.has_choice() => tr("The card EternalMonitor runs on. On a laptop, choose the one your screen is connected to.").to_string(),
        Some(facts) if facts.adapters.len() > 1 => tr("Choose it in Windows Settings, under System, Display, Graphics.").to_string(),
        Some(facts) => match facts.running_on() {
            Some(card) => trf(
                "This PC has one graphics card, the {card}, so there is nothing to choose.",
                &[("card", &card.name)],
            ),
            None => tr("Windows didn't list a graphics card.").to_string(),
        },
        None => tr("Windows lists the graphics cards here.").to_string(),
    }
}

/// Which card runs the app now and which card each screen is connected to.
pub(super) fn wiring_lines(facts: &GpuFacts) -> Vec<String> {
    let mut lines = Vec::new();
    if facts.adapters.len() < 2 {
        return lines;
    }
    if let Some(card) = facts.running_on() {
        lines.push(trf(
            "EternalMonitor runs on the {card} now.",
            &[("card", &card.name)],
        ));
    }
    for (screen, _) in &facts.screens {
        if let Some(card) = facts.wired_to(screen) {
            let short = screen.rsplit('\\').next().unwrap_or(screen);
            lines.push(trf(
                "{screen} is connected to the {card}.",
                &[("screen", short), ("card", &card.name)],
            ));
        }
    }
    lines
}

/// A Listen on choice in words, with the address it listens on.
pub(super) fn listen_on_label(choice: &ListenOn, now: &crate::network::ListenChoices) -> String {
    let name = match choice {
        ListenOn::All => return tr("Automatic").to_string(),
        ListenOn::Tailscale => "Tailscale",
        ListenOn::Adapter(name) => name,
    };
    match now.ip(choice) {
        Some(ip) => format!("{name} ({ip})"),
        None => trf("{display} (not connected)", &[("display", name)]),
    }
}

pub(super) fn window_drawing_label(drawing: WindowDrawing) -> &'static str {
    match drawing {
        WindowDrawing::Automatic => tr("Automatic"),
        WindowDrawing::Dx12 => "DirectX 12",
        WindowDrawing::Vulkan => "Vulkan",
        WindowDrawing::Warp => tr("Processor"),
        #[cfg(target_os = "linux")]
        WindowDrawing::OpenGl => "OpenGL",
        #[cfg(target_os = "linux")]
        WindowDrawing::Software => tr("Processor"),
    }
}

/// What the window draws with now and why, under Window drawing.
pub(super) fn drawing_status_lines(status: &renderer::Status, saved: WindowDrawing) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(backend) = &status.backend {
        lines.push(trf("In use: {name}.", &[("name", backend)]));
    }
    if (status.chosen_failed || status.unavailable) && saved == status.choice {
        let words = &[("choice", window_drawing_label(status.choice))];
        lines.push(if status.unavailable {
            trf(
                "{choice} is unavailable. EternalMonitor chose another way to draw the window.",
                words,
            )
        } else {
            trf(
                "{choice} didn't start last time, so EternalMonitor chose by itself.",
                words,
            )
        });
    }
    lines
}

/// Why Choose… for the Wayland monitor can't be used yet. A device that shows
/// only its buttons is connected: it switches to Mirror, as one that shows
/// another mode does.
#[cfg(any(target_os = "linux", test))]
pub(super) fn wayland_choose_note(
    presence: crate::control::Presence,
    live: bool,
) -> Option<&'static str> {
    match presence {
        _ if live => None,
        crate::control::Presence::Nobody => Some(tr("Connect your device to choose a screen.")),
        _ => Some(tr("Switch to Mirror to choose a screen.")),
    }
}
