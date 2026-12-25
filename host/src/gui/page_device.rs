//! The iPad's page: its own settings, shown and changed from here, and how
//! this PC's picture looks on it. A Mac can't do all of it, and shows less.
//!
//! The iPad keeps its settings ([`crate::device_settings`]), so the page shows
//! and saves what the iPad said. While it is away they can only be read. The
//! picture is this PC's own and can be changed at any time.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, vec2, Align, Frame, Layout, Margin, Rect, RichText, Sense, Shape, Stroke, Ui, WidgetInfo,
};
use eternal_wire::name;
use eternal_wire::v2::control::{
    COMMAND_CONTROL, COMMAND_WINDOWS, DEVICE_COMMAND_KEY, DEVICE_DRAWING_AREA, DEVICE_DRAWING_MODE,
    DEVICE_DRAW_WITH, DEVICE_FINGERS, DEVICE_FRAME_RATE, DEVICE_LIVE_NUMBERS, DEVICE_NAME,
    DEVICE_ON, DEVICE_SCREEN_ON, DEVICE_TOUCH, DRAW_FINGER, DRAW_PENCIL, FEATURE_DEVICE_SETTINGS,
    FINGERS_MOUSE, FINGERS_TOUCHSCREEN, MAX_NAME_LEN,
};

use super::desk::{self, Shows};
use super::home::{about, problem_card};
use super::icons::{self, Icon};
use super::settings_advanced::section;
use super::theme::*;
use super::widgets::{self, Dot, GAP, ROW_INSET};
use super::{AnalyzerApp, ClientSnapshot, Platform, ScreenMode};
use crate::agents::tools::device::AREAS;
use crate::control::VddStatus;
use crate::device_settings::Failure;
use crate::i18n::{self, tr, trf};
use crate::input::Touch;
use crate::picture::{Instead, Picture};
use crate::settings::KnownSetting;
use crate::transport::session::ClientInfo;
use crate::vdd_settings::TextSize;

/// A change of mode, or of Drawing mode, ends the session and starts another:
/// the iPad is still there.
const SAME_VISIT: Duration = Duration::from_secs(4);
/// A row changed on the iPad lights up for this long.
const LIT: Duration = Duration::from_millis(1600);
/// A change that is on its way for longer than this looks like it.
const ON_ITS_WAY: Duration = Duration::from_millis(400);

/// The pencil behind the name, with the space before it.
const PENCIL: f32 = 40.0;

/// What the page keeps between frames.
#[derive(Default)]
pub(super) struct DevicePage {
    /// The session that said its settings.
    session: Option<u32>,
    /// It ended then.
    left: Option<Instant>,
    /// Changed since the iPad was here last, until someone has seen it.
    changed: BTreeSet<u8>,
    /// Changed on the iPad just now.
    lit: BTreeMap<u8, Instant>,
    /// What was chosen here last, so that it is no news when the iPad has it.
    chosen: BTreeMap<u8, Vec<u8>>,
    failure: Option<Failure>,
    /// The new name, while it is typed.
    naming: Option<widgets::Typing>,
    /// It was typed: the pencil gets the keyboard back.
    named: bool,
    advanced_open: bool,
}

impl DevicePage {
    /// The page was left: what it said about the past was seen.
    pub(super) fn close(&mut self) {
        self.changed.clear();
        self.failure = None;
        self.naming = None;
        self.named = false;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stands {
    Live,
    /// It says its settings in a moment, or it left a moment ago: a change of
    /// Drawing mode starts a new session.
    Between,
    Away,
    /// It shows its buttons and no picture, and keeps its settings to itself
    /// meanwhile.
    Buttons,
    /// This PC isn't paired with it.
    NotPaired,
    /// Its app is from before this page.
    Older,
}

/// The iPad this page is about.
pub(super) struct Device {
    name: String,
    stands: Stands,
    /// What it said last.
    settings: Vec<KnownSetting>,
    /// What it is asked for now, and since when.
    wishes: BTreeMap<u8, (Vec<u8>, Instant)>,
    last_seen: Option<u64>,
}

impl Device {
    /// What its control shows: what is on its way there, else what it said.
    fn value(&self, kind: u8) -> Option<u8> {
        if let Some((value, _)) = self.wishes.get(&kind) {
            return value.first().copied();
        }
        let setting = self.settings.iter().find(|setting| setting.kind == kind)?;
        setting.value.first().copied()
    }

    /// The iPad said that it is on.
    fn is_on(&self, kind: u8) -> bool {
        let mut settings = self.settings.iter();
        settings.any(|setting| setting.kind == kind && setting.value == [DEVICE_ON])
    }

    /// A control whose change takes the iPad long looks like it.
    fn dim_on_its_way(&self, ui: &mut Ui, kind: u8) {
        let wish = self.wishes.get(&kind);
        if wish.is_some_and(|(_, since)| since.elapsed() > ON_ITS_WAY) {
            ui.multiply_opacity(0.5);
        }
    }

    fn live(&self) -> bool {
        self.stands == Stands::Live
    }

    /// There are settings of its own to show.
    fn has_settings(&self) -> bool {
        !self.settings.is_empty() && !matches!(self.stands, Stands::Older | Stands::NotPaired)
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl AnalyzerApp {
    /// Keeps what the connected iPad says, whichever page is open.
    pub(super) fn follow_device(&mut self, client: &ClientSnapshot) {
        let shared = self.control.shared.clone();
        if let Some(failure) = shared.device_settings.take_failures().pop() {
            // Of several the last is the one that was just clicked.
            self.device.failure = (self.page == super::Page::Device).then_some(failure);
        }
        if let Some(info) = &client.info {
            self.remember_ipad(info);
        }
        let said = client
            .session_id
            .filter(|_| client.info.is_some())
            .and_then(|session| Some((session, shared.device_settings.said(session)?)));
        let Some((session, said)) = said.filter(|(_, said)| said.allows) else {
            if self.device.session.take().is_some() {
                self.device.left = Some(Instant::now());
                self.seen_now();
            }
            return;
        };
        let first = self.device.session.replace(session) != Some(session);
        let left = self.device.left.take();
        let again = left.is_some_and(|left| left.elapsed() < SAME_VISIT);
        if first && !again {
            self.device.changed.clear();
            self.seen_now();
        }
        let Some(known) = &mut self.last_ipad else {
            return;
        };
        let settings: Vec<_> = said
            .settings
            .into_iter()
            .map(|setting| KnownSetting {
                kind: setting.kind,
                value: setting.value,
            })
            .collect();
        for setting in &settings {
            let KnownSetting { kind, value } = setting;
            // It came about after all.
            let failure = self.device.failure.as_ref();
            if failure.is_some_and(|failure| (failure.kind, &failure.value) == (*kind, value)) {
                self.device.failure = None;
            }
            if said.wishes.contains_key(kind) {
                continue;
            }
            // The iPad writes a name its own way.
            let chosen = self.device.chosen.remove(kind);
            let ours = chosen.is_some_and(|chosen| chosen == *value || *kind == DEVICE_NAME);
            let before = known.settings.iter().find(|old| old.kind == *kind);
            if ours || before.is_none_or(|before| before.value == *value) {
                continue;
            }
            if first && !again {
                self.device.changed.insert(*kind);
            } else {
                self.device.lit.insert(*kind, Instant::now());
            }
        }
        if known.settings != settings {
            known.settings = settings;
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    fn seen_now(&mut self) {
        if let Some(known) = &mut self.last_ipad {
            known.last_seen = Some(now_unix());
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    fn device_known(&self, client: &ClientSnapshot) -> Option<Device> {
        let known = self.last_ipad.as_ref()?;
        let said = client
            .session_id
            .and_then(|session| self.control.shared.device_settings.said(session));
        let left = self.device.left;
        let stands = match (&client.info, &said) {
            (Some(info), _) if info.only_deck() => Stands::Buttons,
            (Some(_), Some(said)) if said.allows => Stands::Live,
            (Some(_), Some(_)) => Stands::NotPaired,
            (Some(info), None) if info.feature_caps & FEATURE_DEVICE_SETTINGS == 0 => Stands::Older,
            (Some(_), None) => Stands::Between,
            (None, _) if left.is_some_and(|left| left.elapsed() < SAME_VISIT) => Stands::Between,
            (None, _) => Stands::Away,
        };
        let wishes = said.map_or_else(BTreeMap::new, |said| said.wishes);
        let named = wishes
            .get(&DEVICE_NAME)
            .and_then(|(name, _)| String::from_utf8(name.clone()).ok())
            .filter(|name| !name.is_empty());
        Some(Device {
            name: named.unwrap_or_else(|| known.name.clone()),
            stands,
            settings: known.settings.clone(),
            wishes,
            last_seen: known.last_seen,
        })
    }

    pub(super) fn device_stands(&self, client: &ClientSnapshot) -> Option<Stands> {
        self.device_known(client).map(|device| device.stands)
    }

    pub(super) fn want(&mut self, kind: u8, value: Vec<u8>) {
        self.device.failure = None;
        self.device.changed.remove(&kind);
        self.device.chosen.insert(kind, value.clone());
        self.control.shared.device_settings.choose(kind, value);
    }

    pub(super) fn device_page(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let Some(device) = self.device_known(client) else {
            info_card(
                ui,
                tr("Open EternalMonitor on your iPad to see its settings here"),
                tr("You can change the picture at any time."),
            );
            widgets::group(ui, tr("Picture"), |ui| self.picture_rows(ui, client, None));
            ui.add_space(GAP);
            self.device_more(ui, None);
            ui.add_space(4.0);
            self.device_foot(ui, None);
            return;
        };
        self.device_head(ui, client, &device);
        self.device_card(ui, &device);
        let picture = |app: &mut Self, ui: &mut Ui| {
            widgets::group(ui, tr("Picture"), |ui| {
                app.picture_rows(ui, client, Some(&device))
            })
        };
        let beside = !device.has_settings() && widgets::has_two_columns(ui);
        let more = |app: &mut Self, ui: &mut Ui| {
            ui.add_space(GAP);
            // It has no heading, and stands beside a card that has one.
            if beside {
                ui.add_space(widgets::heading_height(ui) - GAP);
            }
            app.device_more(ui, Some(&device));
        };
        if !device.has_settings() {
            widgets::in_columns(ui, [0, 1], |ui, part| match part {
                0 => picture(self, ui),
                _ => more(self, ui),
            });
        } else if self.platform == Platform::Windows {
            widgets::in_columns(ui, [0, 1, 0, 1], |ui, part| match part {
                0 => self.device_group(ui, &device, tr("Everyday"), Self::device_everyday),
                1 => picture(self, ui),
                // For the graphics tablet and for Windows apps.
                2 => self.device_group(ui, &device, tr("Drawing"), Self::device_drawing),
                _ => more(self, ui),
            });
        } else {
            widgets::in_columns(ui, [0, 1, 1], |ui, part| match part {
                0 => self.device_group(ui, &device, tr("Everyday"), Self::device_everyday),
                1 => picture(self, ui),
                _ => more(self, ui),
            });
        }
        ui.add_space(4.0);
        self.device_foot(ui, Some(&device));
        if matches!(device.stands, Stands::Live | Stands::Between) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    /// What only the device itself can change, while it is there.
    fn device_group(
        &mut self,
        ui: &mut Ui,
        device: &Device,
        title: &str,
        rows: impl FnOnce(&mut Self, &mut Ui, &Device),
    ) {
        ui.add_enabled_ui(device.live(), |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            widgets::group(ui, title, |ui| rows(self, ui, device));
        });
    }

    /// Another iPad uses this PC too. It is so for a PC that can't say.
    pub(super) fn several_ipads(&self) -> bool {
        let with_keys = match crate::transport::v3::paired(&self.control.shared) {
            None => 0,
            Some(Ok(devices)) => devices.len(),
            Some(Err(_)) => return true,
        };
        let pairing = self.control.shared.pairing.lock();
        with_keys + pairing.ipads.not_moved(crate::ipads::now_s()) > 1
    }

    /// What is behind the name of a row that counts for every iPad, once
    /// there is more than one.
    fn for_all(&self) -> Option<&'static str> {
        self.several_ipads().then(|| tr("All iPads"))
    }

    /// Where these settings are kept, and what counts for whom.
    fn device_foot(&self, ui: &mut Ui, device: Option<&Device>) {
        let platform = self.platform;
        let mut lines = Vec::new();
        if self.several_ipads() {
            lines.push(platform.says(
                tr("Marked rows are the same for every device that uses this PC."),
                tr("Marked rows are the same for every device that uses this Mac."),
            ));
            if device.is_some() {
                lines.push(platform.says(
                    tr("Text size and second screen size are kept on this PC, for this iPad only."),
                    tr("Text size is kept on this Mac, for this iPad only."),
                ));
            }
        } else {
            lines.push(platform.says(
                tr("This PC keeps the picture, the second screen and both limits."),
                tr("This Mac keeps the picture and both limits."),
            ));
        }
        lines.push(if device.is_some_and(Device::has_settings) {
            tr("Your iPad keeps the rest itself, the same on every computer you use it with. Language, help and how it connects stay on the iPad.")
        } else {
            tr("Language, help and how it connects stay on the iPad.")
        });
        widgets::wrapped(ui, &i18n::join(&lines), faint);
        ui.add_space(8.0);
    }

    // ── Its name, and how it is connected ───────────────────────────────────

    /// One line, or two where the name and the status don't fit beside each
    /// other: the same height either way.
    fn device_head(&mut self, ui: &mut Ui, client: &ClientSnapshot, device: &Device) {
        let away = client.info.is_none();
        let screens = self.control.shared.desk.screens();
        let shows = match self.screen_mode() {
            _ if away => Shows::Outline,
            _ if device.stands == Stands::Buttons => Shows::Buttons,
            ScreenMode::Tablet => Shows::Drawing,
            ScreenMode::Second => Shows::Second { zoom: 1.0 },
            ScreenMode::Mirror => Shows::Mirror,
        };
        let (color, dot, text) = if away {
            (TEXT_MUTED, Dot::Idle, not_connected(device.last_seen))
        } else if client.on_usb() {
            (ACCENT, Dot::Live, tr("Connected by cable").to_owned())
        } else {
            (ACCENT, Dot::Live, tr("Connected over Wi-Fi").to_owned())
        };
        let status = |ui: &mut Ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (at, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                widgets::status_dot(ui, at.center(), color, 4.0, dot);
                widgets::wrapped(ui, &text, muted);
            });
        };
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let (picture, _) = ui.allocate_exact_size(vec2(54.0, 41.0), Sense::hover());
            desk::portrait(ui, picture.shrink(1.0), &screens, shows, !away);
            let typing = self.device.naming.as_ref().filter(|_| device.live());
            if let Some(typing) = typing {
                let full = is_full(&typing.name);
                ui.vertical(|ui| {
                    self.device_name(ui, device);
                    if full {
                        widgets::wrapped(ui, tr("It can't be longer than this."), muted);
                    }
                });
                return;
            }
            let beside = widgets::text_width(ui, &text, muted) + 16.0;
            let room = ui.available_width() - beside - 14.0;
            let name = widgets::text_width(ui, &i18n::bidi::visual_name(&device.name), head);
            if room >= (name + PENCIL).min(220.0) {
                ui.allocate_ui_with_layout(
                    vec2(room.min(name + PENCIL), 41.0),
                    Layout::left_to_right(Align::Center),
                    |ui| self.device_name(ui, device),
                );
                status(ui);
            } else {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    self.device_name(ui, device);
                    status(ui);
                });
            }
        });
    }

    fn device_name(&mut self, ui: &mut Ui, device: &Device) {
        let can = device.live() && device.settings.iter().any(|s| s.kind == DEVICE_NAME);
        // A name half typed waits while the iPad is gone for a moment.
        let naming = if can { self.device.naming.take() } else { None };
        let typed = naming.as_ref().map(|typing| typing.name.as_str());
        let names: Vec<_> = typed.into_iter().chain([device.name.as_str()]).collect();
        draw_names(ui.ctx(), &names);
        let Some(mut typing) = naming else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let room = ui.available_width() - PENCIL;
                ui.scope(|ui| {
                    ui.set_max_width(room);
                    let name = &device.name;
                    let label = widgets::truncated(ui, &i18n::bidi::visual_name(name), head);
                    ui.ctx()
                        .accesskit_node_builder(label.id, |node| node.set_value(name.as_str()));
                });
                if can {
                    let pencil = widgets::icon_button(ui, Icon::Pencil, tr("Rename"));
                    if std::mem::take(&mut self.device.named) {
                        pencil.request_focus();
                    }
                    if pencil.clicked() {
                        self.device.naming = Some(widgets::Typing::new(device.name.clone()));
                    }
                }
            });
            return;
        };
        let label = tr("Name of this iPad");
        let answer = widgets::name_field(ui, &mut typing, widgets::Named::As(label));
        self.device.named = answer.is_some();
        match answer {
            None => {
                let typed = &mut typing.name;
                typed.truncate(typed.floor_char_boundary(MAX_NAME_LEN));
                self.device.naming = Some(typing);
            }
            Some(false) => {}
            Some(true) => {
                let name = name::clean(&typing.name, Some(MAX_NAME_LEN));
                if name != device.name {
                    self.want(DEVICE_NAME, name.into_bytes());
                }
            }
        }
    }

    // ── What is to know before anything can be changed ──────────────────────

    fn device_card(&mut self, ui: &mut Ui, device: &Device) {
        let platform = self.platform;
        if let Some(failure) = &self.device.failure {
            let heading = match (failure.kind, failure.value.first()) {
                (DEVICE_TOUCH, Some(&DEVICE_ON)) => tr("Touch was not turned on"),
                (DEVICE_TOUCH, _) => tr("Touch was not turned off"),
                _ => tr("That change didn't work"),
            };
            let body = about(
                &device.name,
                |device| trf("{device} stays as it was.", device),
                || tr("Your iPad stays as it was."),
            );
            ui.add_space(6.0);
            problem_card(ui, heading, &body, |_| {});
        }
        match device.stands {
            Stands::Live | Stands::Between => {}
            Stands::Away if device.has_settings() => info_card(
                ui,
                tr("Open EternalMonitor on your iPad to change these"),
                tr("This is how they were last time. You can change the picture at any time."),
            ),
            Stands::Away => info_card(
                ui,
                tr("Open EternalMonitor on your iPad to see its settings here"),
                tr("You can change the picture at any time."),
            ),
            Stands::Buttons => info_card(
                ui,
                &about(
                    &device.name,
                    |device| trf("{device} has your buttons", device),
                    || tr("Your iPad has your buttons"),
                ),
                tr("To change its settings here, open the menu on it and choose \"Show the screen here\"."),
            ),
            Stands::NotPaired => {
                let (heading, body) = match platform {
                    Platform::Windows => (
                        tr("Touch and drawing are in this iPad's own Settings"),
                        trf(
                            "To change them here, turn on \"{setting}\" under \"This app\". Then connect the iPad again.",
                            &[("setting", tr("Ask new iPads for a code"))],
                        ),
                    ),
                    Platform::Mac => (
                        tr("Touch is in this device's own Settings"),
                        trf(
                            "To change it here, turn on \"{setting}\" under \"This app\". Then connect your iPad again.",
                            &[("setting", tr("Ask new devices for a code"))],
                        ),
                    ),
                };
                info_card(ui, heading, &body);
            }
            Stands::Older => info_card(
                ui,
                tr("Update EternalMonitor on your iPad to change more here"),
                platform.says(
                    tr("Until then, touch and drawing are in its own Settings."),
                    tr("Until then, touch is in its own Settings."),
                ),
            ),
        }
    }

    // ── Rows ────────────────────────────────────────────────────────────────

    /// A row of the iPad's. It lights up when the iPad changed it.
    fn device_row(
        &mut self,
        ui: &mut Ui,
        kind: u8,
        name: &str,
        text: &str,
        width: f32,
        control: impl FnOnce(&mut Ui),
    ) {
        let light = ui.painter().add(Shape::Noop);
        let top = ui.cursor().top();
        widgets::setting_row(ui, name, text, width, control);
        if self.device.changed.contains(&kind) {
            let note = self.platform.says(
                tr("Changed since last time, not on this PC"),
                tr("Changed since last time, not on this Mac"),
            );
            widgets::row_note(ui, note, ACCENT);
        }
        let Some(since) = self.device.lit.get(&kind) else {
            return;
        };
        let part = since.elapsed().as_secs_f32() / LIT.as_secs_f32();
        if part >= 1.0 {
            self.device.lit.remove(&kind);
            return;
        }
        let row = Rect::from_x_y_ranges(
            ui.max_rect().x_range().expand(f32::from(ROW_INSET) - 1.0),
            top..=ui.cursor().top(),
        );
        let color = ACCENT.gamma_multiply(0.14 * (1.0 - part * part));
        ui.painter().set(light, Shape::rect_filled(row, 8.0, color));
        ui.ctx().request_repaint();
    }

    fn device_switch(&mut self, ui: &mut Ui, device: &Device, kind: u8, name: &str, text: &str) {
        let before = device.value(kind) == Some(DEVICE_ON);
        let mut on = before;
        self.device_row(ui, kind, name, text, 64.0, |ui| {
            device.dim_on_its_way(ui, kind);
            widgets::toggle(ui, &mut on, name);
        });
        if on != before {
            self.want(kind, vec![on.into()]);
        }
    }

    fn device_choice(
        &mut self,
        ui: &mut Ui,
        device: &Device,
        kind: u8,
        name: &str,
        text: &str,
        options: &[(u8, &str)],
    ) {
        let before = device.value(kind).unwrap_or(0);
        let mut chosen = before;
        let labels: Vec<_> = options.iter().map(|(_, label)| *label).collect();
        let width = widgets::segmented_width(ui, &labels);
        self.device_row(ui, kind, name, text, width, |ui| {
            device.dim_on_its_way(ui, kind);
            widgets::segmented(ui, ("device", kind), &mut chosen, options);
        });
        if chosen != before {
            self.want(kind, vec![chosen]);
        }
    }

    fn device_everyday(&mut self, ui: &mut Ui, device: &Device) {
        let platform = self.platform;
        let name = platform.says(tr("Touch controls this PC"), tr("Touch controls this Mac"));
        // The graphics tablet and Drawing mode are made of it.
        let reason = if self.tablet_mode() {
            Some(tr("Graphics tablet needs it."))
        } else if device.is_on(DEVICE_DRAWING_MODE) {
            Some(tr(
                "Drawing mode is on, so your fingers do nothing on the picture.",
            ))
        } else {
            None
        };
        // Only a Windows PC has a touchscreen to give, and an older app
        // doesn't have the setting.
        let fingers = (platform == Platform::Windows && !self.tablet_mode())
            .then(|| device.value(DEVICE_FINGERS))
            .flatten();
        let mouse = tr("Tap to click, drag to move, two fingers to scroll.");
        let text = reason.unwrap_or(match fingers {
            Some(_) => tr("Use your fingers on the picture."),
            None => mouse,
        });
        ui.add_enabled_ui(reason.is_none(), |ui| {
            self.device_switch(ui, device, DEVICE_TOUCH, name, text)
        });
        if let Some(fingers) = fingers {
            widgets::rule(ui);
            let text = if fingers != FINGERS_TOUCHSCREEN {
                mouse
            } else if self.control.shared.input.touch() == Touch::Refused {
                tr("Windows didn't allow a touchscreen, so your fingers work as a mouse.")
            } else {
                tr("Scroll and pinch as on a tablet, and tap the small bar for the controls.")
            };
            let options = [
                (FINGERS_MOUSE, tr("Mouse")),
                (FINGERS_TOUCHSCREEN, tr("Touchscreen")),
            ];
            let name = tr("Fingers work as");
            ui.add_enabled_ui(reason.is_none() && device.is_on(DEVICE_TOUCH), |ui| {
                self.device_choice(ui, device, DEVICE_FINGERS, name, text, &options)
            });
        }
        widgets::rule(ui);
        let text = platform.says(tr("While you use this PC."), tr("While you use this Mac."));
        self.device_switch(ui, device, DEVICE_SCREEN_ON, tr("Keep the screen on"), text);
    }

    fn picture_row(&mut self, ui: &mut Ui, client: &ClientSnapshot, device: Option<&Device>) {
        let fixed = self.overrides.target_fps.env();
        let current = self.picture().filter(|_| fixed.is_none());
        let instead = self.control.shared.picture.lock().instead();
        let second = *self.control.shared.vdd_status.lock() == VddStatus::Active;
        let ipad = client.info.as_ref().filter(|info| !info.only_deck());
        let live = device.is_some_and(Device::live);
        let text = picture_text(self.platform, current, ipad, live, instead, second);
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

    fn picture_rows(&mut self, ui: &mut Ui, client: &ClientSnapshot, device: Option<&Device>) {
        let all = self.for_all();
        widgets::tagged(ui, all, |ui| self.picture_row(ui, client, device));
        if device.is_some() {
            self.text_size_row(ui, client);
        }
        if self.platform == Platform::Windows && !self.tablet_mode() {
            widgets::rule(ui);
            widgets::tagged(ui, all, |ui| self.monitor_row(ui));
        }
    }

    fn text_size_row(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let shared = self.control.shared.clone();
        let shown = client.info.as_ref().is_some_and(|info| !info.only_deck());
        let menu = (shown && self.second_screen_shapes())
            .then(|| crate::capture::vdd_resolution_menu(&shared))
            .flatten();
        let Some(menu) = menu.filter(|menu| menu.text_sizes().is_some()) else {
            return;
        };
        widgets::rule(ui);
        let chosen = menu.text.map(|text| text as usize);
        let text = [
            tr("More room for windows."),
            tr("Normal."),
            tr("Bigger and easier to tap."),
        ];
        let text = chosen.map_or("", |chosen| text[chosen]);
        let names = [tr("More room"), tr("Normal"), tr("Bigger text")];
        widgets::setting_row(ui, tr("Text size"), text, 114.0, |ui| {
            let picked = widgets::letter_sizes(ui, chosen, names).map(|at| TextSize::ALL[at]);
            if let Some(picked) = picked {
                crate::capture::pick_text_size(&shared, picked);
            }
        });
    }

    fn device_drawing(&mut self, ui: &mut Ui, device: &Device) {
        // An iPhone without a Pencil doesn't say these two.
        if device.value(DEVICE_DRAW_WITH).is_some() {
            self.device_tool(ui, device);
            widgets::rule(ui);
        }
        self.device_area(ui, device);
        if device.value(DEVICE_DRAWING_MODE).is_none() {
            return;
        }
        widgets::rule(ui);
        let name = tr("Drawing mode");
        let text = tr("Draw in Windows apps, with pressure and tilt.");
        self.device_switch(ui, device, DEVICE_DRAWING_MODE, name, text);
        if device.is_on(DEVICE_DRAWING_MODE) {
            let note = tr("The PC's sound is off meanwhile. In Clip Studio Paint, choose Preferences > Tablet > Tablet PC.");
            widgets::row_note(ui, note, TEXT_MUTED);
        }
    }

    fn device_tool(&mut self, ui: &mut Ui, device: &Device) {
        let finger = device.value(DEVICE_DRAW_WITH) == Some(DRAW_FINGER);
        let text = if finger {
            tr("Touch to click, drag to draw.")
        } else {
            tr("Your hand can rest on the screen.")
        };
        let options = [(DRAW_PENCIL, "Apple Pencil"), (DRAW_FINGER, tr("Finger"))];
        self.device_choice(
            ui,
            device,
            DEVICE_DRAW_WITH,
            tr("Draw with"),
            text,
            &options,
        );
    }

    fn device_area(&mut self, ui: &mut Ui, device: &Device) {
        let before = device.value(DEVICE_DRAWING_AREA).unwrap_or(100);
        let mut area = before;
        let name = tr("Drawing area");
        let text = if before >= 100 {
            tr("The whole iPad.")
        } else {
            tr("Smaller, so your hand moves less.")
        };
        self.device_row(ui, DEVICE_DRAWING_AREA, name, text, 190.0, |ui| {
            device.dim_on_its_way(ui, DEVICE_DRAWING_AREA);
            ui.spacing_mut().slider_width = 118.0;
            ui.spacing_mut().item_spacing.x = 16.0;
            let slider = ui
                .scope(|ui| {
                    let visuals = ui.visuals_mut();
                    visuals.selection.bg_fill = ACCENT;
                    let widgets = &mut visuals.widgets;
                    for state in [
                        &mut widgets.inactive,
                        &mut widgets.hovered,
                        &mut widgets.active,
                    ] {
                        state.bg_fill = ACCENT;
                        state.fg_stroke = Stroke::NONE;
                    }
                    ui.add(
                        egui::Slider::new(&mut area, AREAS)
                            .show_value(false)
                            .handle_shape(egui::style::HandleShape::Circle),
                    )
                })
                .inner;
            let enabled = ui.is_enabled();
            slider.widget_info(|| WidgetInfo::slider(enabled, f64::from(area), name));
            widgets::automation_id(&slider, name);
            widgets::focus_ring(ui, &slider, slider.rect.expand(3.0), 9.0);
            let (rect, _) = ui.allocate_exact_size(vec2(44.0, 33.0), Sense::hover());
            ui.painter().rect(
                rect,
                5.0,
                CANVAS,
                Stroke::new(2.0, BORDER_STRONG),
                egui::StrokeKind::Inside,
            );
            let inside = rect.shrink(5.0);
            let part =
                Rect::from_center_size(inside.center(), inside.size() * (f32::from(area) / 100.0));
            ui.painter()
                .rect_filled(part, 2.0, ACCENT.gamma_multiply(0.12));
            desk::paint_dashes(ui.painter(), part, 2.0, Stroke::new(1.0, ACCENT));
        });
        if area != before {
            self.want(DEVICE_DRAWING_AREA, vec![area]);
        }
    }

    /// What is seldom needed: the second screen and the limits, which are
    /// this PC's, and what the iPad itself has under Advanced.
    fn device_more(&mut self, ui: &mut Ui, device: Option<&Device>) {
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let open = self.device.advanced_open;
            let windows = self.platform == Platform::Windows;
            let text = self.platform.says(
                tr("Second screen size, orientation, limits, live numbers."),
                tr("Limits and live numbers."),
            );
            if widgets::fold_row(ui, tr("More"), text, open).clicked() {
                self.device.advanced_open = !open;
            }
            widgets::fold(ui, "device-more", self.device.advanced_open, |ui| {
                let all = self.for_all();
                let own = device.filter(|device| device.has_settings());
                if windows {
                    section(ui, tr("Second screen"));
                    self.second_screen_size_row(ui);
                    widgets::rule(ui);
                    widgets::tagged(ui, all, |ui| self.orientation_row(ui));
                }
                section(ui, tr("Limits"));
                widgets::tagged(ui, all, |ui| self.frame_rate_row(ui));
                widgets::rule(ui);
                if let Some(device) = own {
                    ui.add_enabled_ui(device.live(), |ui| self.device_frame_rate(ui, device));
                    widgets::rule(ui);
                }
                widgets::tagged(ui, all, |ui| self.limit_row(ui));
                let Some(device) = own else {
                    return;
                };
                section(ui, tr("On the iPad"));
                ui.add_enabled_ui(device.live(), |ui| self.device_seldom(ui, device));
            });
        });
    }

    /// Beside this PC's limit, which it can only lower.
    fn device_frame_rate(&mut self, ui: &mut Ui, device: &Device) {
        let options = [(0, tr("Automatic")), (30, "30"), (60, "60"), (120, "120")];
        let text = i18n::join(&[
            tr("The lower one counts."),
            tr("Automatic is right for most people."),
        ]);
        self.device_choice(
            ui,
            device,
            DEVICE_FRAME_RATE,
            tr("Frame rate on this iPad"),
            &text,
            &options,
        );
    }

    fn device_seldom(&mut self, ui: &mut Ui, device: &Device) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let text = tr("In a corner of the iPad.");
        self.device_switch(
            ui,
            device,
            DEVICE_LIVE_NUMBERS,
            tr("Show live numbers"),
            text,
        );
        // There it is Command, whatever this says.
        if self.platform == Platform::Mac {
            return;
        }
        widgets::rule(ui);
        let options = [(COMMAND_CONTROL, "Ctrl"), (COMMAND_WINDOWS, "Win")];
        let text = tr("On a keyboard at the iPad.");
        self.device_choice(
            ui,
            device,
            DEVICE_COMMAND_KEY,
            tr("⌘ key acts as"),
            text,
            &options,
        );
    }
}

/// The iPad's name at the top.
fn head(name: String) -> RichText {
    strong(name).family(semibold()).size(16.0)
}

fn info_card(ui: &mut Ui, heading: &str, body: &str) {
    ui.add_space(6.0);
    Frame::new()
        .fill(SURFACE_RAISED)
        .stroke(Stroke::new(1.0, BORDER_STRONG))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let (icon, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                icons::paint(ui.painter(), icon, Icon::Tablet, ACCENT);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    widgets::wrapped(ui, heading, strong);
                    widgets::wrapped(ui, body, muted);
                });
            });
        });
}

/// When the iPad was here last, as this PC writes a time and a date.
fn not_connected(last_seen: Option<u64>) -> String {
    let Some((today, time, date)) = last_seen.and_then(crate::local_time::day_and_time) else {
        return tr("Not connected").to_owned();
    };
    if today {
        trf("Not connected. Last seen today, {time}", &[("time", &time)])
    } else {
        trf("Not connected. Last seen on {date}", &[("date", &date)])
    }
}

/// The name has as many letters as it can have, or as much of a message.
fn is_full(name: &str) -> bool {
    name.chars().count() >= name::MAX_CHARS || name.len() + 4 > MAX_NAME_LEN
}

/// What the chosen picture does, and what keeps the connected iPad from
/// showing it. `has_frame_rate`: the iPad's own frame rate is on this page.
/// `second`: it shows the second screen, not one of the PC's.
fn picture_text(
    platform: Platform,
    picture: Option<Picture>,
    ipad: Option<&ClientInfo>,
    has_frame_rate: bool,
    instead: Option<Instead>,
    second: bool,
) -> String {
    let instead = instead.filter(|_| ipad.is_some());
    let text = match picture {
        None => tr("Your own limits, from More. Choosing one here replaces them."),
        Some(Picture::Automatic) => tr("Picks the best for your Wi-Fi or cable."),
        Some(Picture::Smoother) if ipad.is_some_and(|ipad| (1..120).contains(&ipad.refresh_hz)) => {
            tr("The screen of this iPad can't show it, so it looks like Automatic.")
        }
        Some(Picture::Smoother)
            if ipad.is_some_and(|ipad| (1..120).contains(&ipad.preferred_fps)) =>
        {
            if has_frame_rate {
                tr("Under More, set Frame rate on this iPad to Automatic or 120.")
            } else {
                tr("On your iPad, open EternalMonitor's Settings and set Frame rate to Automatic or 120.")
            }
        }
        Some(_) if instead == Some(Instead::Connection) => {
            tr("Your connection is too slow for this right now, so your iPad gets Automatic.")
        }
        Some(Picture::Sharper) => tr("Crisper text. Best on a cable or strong Wi-Fi."),
        Some(Picture::Smoother) => match instead {
            Some(Instead::Screen(hz)) => {
                let hz = hz.to_string();
                let count = [("count", hz.as_str())];
                return match platform {
                    Platform::Windows if second => trf("Your second screen shows {count} pictures a second, so your iPad can't show more.", &count),
                    Platform::Windows => trf("Your monitor shows {count} pictures a second, so your iPad can't show more.", &count),
                    Platform::Mac => trf("Your screen shows {count} pictures a second, so your iPad can't show more.", &count),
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
