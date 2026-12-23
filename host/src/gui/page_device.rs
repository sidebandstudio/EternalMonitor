//! The connected iPad's page: its own settings, shown and changed from here.
//!
//! The iPad keeps them ([`crate::device_settings`]). While it is away the page
//! shows how they were, and nothing on it can be changed.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, vec2, Align, Frame, Layout, Margin, Rect, Sense, Shape, Stroke, Ui, WidgetInfo,
};
use eternal_wire::v2::control::{
    clean_name, COMMAND_CONTROL, COMMAND_WINDOWS, DEVICE_COMMAND_KEY, DEVICE_DRAWING_AREA,
    DEVICE_DRAWING_MODE, DEVICE_DRAW_WITH, DEVICE_FRAME_RATE, DEVICE_LIVE_NUMBERS, DEVICE_NAME,
    DEVICE_ON, DEVICE_SCREEN_ON, DEVICE_TOUCH, DRAW_FINGER, DRAW_PENCIL, FEATURE_DEVICE_SETTINGS,
};

use super::desk::{self, Shows};
use super::home::{problem_card, title};
use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, Dot, GAP, ROW_INSET};
use super::{AnalyzerApp, ClientSnapshot, ScreenMode};
use crate::device_settings::{value_of, Failure, Why};
use crate::i18n::{tr, trf};
use crate::settings::KnownSetting;

/// A change of mode, or of Drawing mode, ends the session and starts another:
/// the iPad is still there.
const SAME_VISIT: Duration = Duration::from_secs(4);
/// A row changed on the iPad lights up for this long.
const LIT: Duration = Duration::from_millis(1600);
/// What the iPad itself lets one choose, in percent.
const AREAS: std::ops::RangeInclusive<u8> = 20..=100;
/// Longer names don't fit anywhere they are shown.
const NAME_LENGTH: usize = 40;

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
    failure: Option<Failure>,
    /// The new name, while it is typed.
    naming: Option<String>,
    /// The name's field gets the keyboard once.
    naming_starts: bool,
    advanced_open: bool,
}

impl DevicePage {
    /// The page was left: what it said about the past was seen.
    pub(super) fn close(&mut self) {
        self.changed.clear();
        self.failure = None;
        self.naming = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stands {
    Live,
    Away,
    /// Its app is from before this page.
    Older,
}

/// The iPad this page is about.
pub(super) struct Device {
    name: String,
    stands: Stands,
    settings: Vec<KnownSetting>,
    last_seen: Option<u64>,
}

impl Device {
    fn value(&self, kind: u8) -> Option<u8> {
        let setting = self.settings.iter().find(|setting| setting.kind == kind)?;
        setting.value.first().copied()
    }

    fn on(&self, kind: u8) -> bool {
        self.value(kind) == Some(DEVICE_ON)
    }

    fn live(&self) -> bool {
        self.stands == Stands::Live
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
        let mut went = false;
        let mut failures = shared.device_settings.take_failures();
        // What was clicked isn't so.
        for failure in &failures {
            if let Some(is) = &failure.is {
                self.note_setting(failure.kind, is);
            }
        }
        if let Some(failure) = failures.pop() {
            went = failure.why == Why::Left;
            // Of several the last is the one that was just clicked.
            self.device.failure = (self.page == super::Page::Device).then_some(failure);
        }
        let said = client
            .session_id
            .zip(client.info.as_ref())
            .and_then(|(session, info)| {
                let settings = shared.device_settings.shown(session)?;
                Some((session, info, settings))
            });
        let Some((session, info, settings)) = said else {
            if self.device.session.take().is_some() {
                self.device.left = Some(Instant::now());
                self.seen_now();
            }
            if went {
                self.device.left = None;
            }
            return;
        };
        self.remember_ipad(info);
        let first = self.device.session.replace(session) != Some(session);
        let again = self
            .device
            .left
            .take()
            .is_some_and(|left| left.elapsed() < SAME_VISIT);
        if first && !again {
            self.device.changed.clear();
            self.seen_now();
        }
        let Some(known) = &mut self.last_ipad else {
            return;
        };
        let settings: Vec<_> = settings
            .into_iter()
            .map(|setting| KnownSetting {
                kind: setting.kind,
                value: setting.value,
            })
            .collect();
        if known.settings == settings {
            return;
        }
        for setting in &settings {
            let before = known.settings.iter().find(|old| old.kind == setting.kind);
            if before.is_none_or(|before| before.value == setting.value) {
                continue;
            }
            if first && !again {
                self.device.changed.insert(setting.kind);
            } else {
                self.device.lit.insert(setting.kind, Instant::now());
            }
        }
        known.settings = settings;
        self.settings_dirty_at = Some(Instant::now());
    }

    fn seen_now(&mut self) {
        if let Some(known) = &mut self.last_ipad {
            known.last_seen = Some(now_unix());
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    /// The iPad that has a page now, connected or not. One that isn't paired
    /// has none.
    pub(super) fn device(&self, client: &ClientSnapshot) -> Option<Device> {
        let known = self.last_ipad.as_ref()?;
        let shown = client
            .session_id
            .and_then(|session| self.control.shared.device_settings.shown(session));
        let stands = match &client.info {
            Some(_) if shown.is_some() => Stands::Live,
            Some(info) if info.feature_caps & FEATURE_DEVICE_SETTINGS == 0 => Stands::Older,
            _ if known.settings.is_empty() => return None,
            _ if self
                .device
                .left
                .is_some_and(|left| left.elapsed() < SAME_VISIT) =>
            {
                Stands::Live
            }
            // It says its settings in a moment, or this PC may not have them.
            Some(info) if info.connected_at.elapsed() >= SAME_VISIT => return None,
            _ => Stands::Away,
        };
        // A new one shows before the iPad has answered.
        let chosen = shown
            .as_deref()
            .and_then(|settings| value_of(settings, DEVICE_NAME))
            .and_then(|name| String::from_utf8(name.clone()).ok())
            .filter(|name| !name.is_empty());
        Some(Device {
            name: match &client.info {
                Some(info) if stands == Stands::Older => info.device_name.clone(),
                _ => chosen.unwrap_or_else(|| known.name.clone()),
            },
            stands,
            settings: known.settings.clone(),
            last_seen: known.last_seen,
        })
    }

    fn want(&mut self, kind: u8, value: Vec<u8>) {
        self.device.failure = None;
        self.device.changed.remove(&kind);
        // This window's own change isn't news.
        self.note_setting(kind, &value);
        self.control.shared.device_settings.choose(kind, value);
    }

    fn note_setting(&mut self, kind: u8, value: &[u8]) {
        let known = self.last_ipad.as_mut();
        let setting = known.and_then(|known| known.settings.iter_mut().find(|s| s.kind == kind));
        if let Some(setting) = setting {
            setting.value = value.to_vec();
            self.settings_dirty_at = Some(Instant::now());
        }
    }

    pub(super) fn device_page(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let Some(device) = self.device(client) else {
            // Forgotten, or another one connected.
            self.page = super::Page::Home;
            self.device.close();
            ui.ctx().request_repaint();
            return;
        };
        self.device_head(ui, client, &device);
        self.device_card(ui, &device);
        ui.add_enabled_ui(device.stands != Stands::Away, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            if device.stands != Stands::Older {
                widgets::group(ui, tr("Everyday"), |ui| self.device_everyday(ui, &device));
            }
            widgets::group(ui, tr("Picture"), |ui| self.device_picture(ui, client));
            if device.stands != Stands::Older {
                widgets::group(ui, tr("Drawing"), |ui| self.device_drawing(ui, &device));
                ui.add_space(GAP);
                self.device_advanced(ui, &device);
            }
        });
        ui.add_space(4.0);
        let foot = if device.stands == Stands::Older {
            tr("Language, help and how it connects stay on the iPad.")
        } else {
            tr("Your iPad keeps these settings, so they are the same on every computer you use it with. Language, help and how it connects stay on the iPad.")
        };
        widgets::wrapped(ui, foot, faint);
        ui.add_space(8.0);
        if device.live() {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    // ── Its name, and how it is connected ───────────────────────────────────

    fn device_head(&mut self, ui: &mut Ui, client: &ClientSnapshot, device: &Device) {
        let away = device.stands == Stands::Away;
        let screens = self.control.shared.desk.screens();
        let shows = match self.screen_mode() {
            _ if away => Shows::Outline,
            ScreenMode::Tablet => Shows::Drawing,
            ScreenMode::Second => Shows::Second { zoom: 1.0 },
            ScreenMode::Mirror => Shows::Mirror,
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            let (picture, _) = ui.allocate_exact_size(vec2(104.0, 78.0), Sense::hover());
            desk::portrait(ui, picture.shrink(2.0), &screens, shows, !away);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), 78.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    ui.add_space(13.0);
                    self.device_name(ui, device);
                    let (color, dot, text) = if away {
                        (TEXT_MUTED, Dot::Idle, not_connected(device.last_seen))
                    } else if client.on_usb() {
                        (ACCENT, Dot::Live, tr("Connected by cable").to_owned())
                    } else {
                        (ACCENT, Dot::Live, tr("Connected over Wi-Fi").to_owned())
                    };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (at, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                        widgets::status_dot(ui, at.center(), color, 4.0, dot);
                        widgets::wrapped(ui, &text, muted);
                    });
                },
            );
        });
    }

    fn device_name(&mut self, ui: &mut Ui, device: &Device) {
        let can = device.live() && device.settings.iter().any(|s| s.kind == DEVICE_NAME);
        let Some(mut typed) = self.device.naming.take().filter(|_| can) else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let room = ui.available_width() - 40.0;
                ui.scope(|ui| {
                    ui.set_max_width(room);
                    widgets::truncated(ui, &device.name, title);
                });
                if can && widgets::icon_button(ui, Icon::Pencil, tr("Rename")).clicked() {
                    self.device.naming = Some(device.name.clone());
                    self.device.naming_starts = true;
                }
            });
            return;
        };
        let focus = std::mem::take(&mut self.device.naming_starts);
        match widgets::name_field(ui, &mut typed, tr("Name of this iPad"), NAME_LENGTH, focus) {
            None => self.device.naming = Some(typed),
            Some(false) => {}
            Some(true) => {
                let name = clean_name(&typed);
                if name != device.name {
                    self.want(DEVICE_NAME, name.into_bytes());
                }
            }
        }
    }

    // ── What is to know before anything can be changed ──────────────────────

    fn device_card(&mut self, ui: &mut Ui, device: &Device) {
        let named = [("device", device.name.as_str())];
        if let Some(failure) = &self.device.failure {
            let heading = match (failure.kind, failure.value.first()) {
                (DEVICE_TOUCH, Some(&DEVICE_ON)) => tr("Touch was not turned on"),
                (DEVICE_TOUCH, _) => tr("Touch was not turned off"),
                _ => tr("That change didn't work"),
            };
            let body = match failure.why {
                Why::Left => trf("{device} went away first. Nothing changed on it.", &named),
                Why::Kept => trf("{device} stays as it was.", &named),
            };
            ui.add_space(6.0);
            problem_card(ui, heading, &body, |_| {});
        }
        match device.stands {
            Stands::Live => {}
            Stands::Away => info_card(
                ui,
                tr("Open EternalMonitor on your iPad to change these"),
                tr("This is how they were last time."),
            ),
            Stands::Older => info_card(
                ui,
                tr("Update EternalMonitor on your iPad to change more here"),
                tr("Until then, touch and drawing are in its own Settings."),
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
            widgets::row_note(ui, tr("Changed since last time, not on this PC"), ACCENT);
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
        let before = device.on(kind);
        let mut on = before;
        self.device_row(ui, kind, name, text, 64.0, |ui| {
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
            widgets::segmented(ui, ("device", kind), &mut chosen, options);
        });
        if chosen != before {
            self.want(kind, vec![chosen]);
        }
    }

    fn device_everyday(&mut self, ui: &mut Ui, device: &Device) {
        let name = tr("Touch controls this PC");
        // The graphics tablet and Drawing mode are made of it.
        let reason = if self.tablet_mode() {
            Some(tr("Graphics tablet needs it."))
        } else if device.on(DEVICE_DRAWING_MODE) {
            Some(tr(
                "Drawing mode is on, so your fingers do nothing on the picture.",
            ))
        } else {
            None
        };
        let text = reason.unwrap_or(tr("Tap to click, drag to move, two fingers to scroll."));
        ui.add_enabled_ui(reason.is_none(), |ui| {
            self.device_switch(ui, device, DEVICE_TOUCH, name, text)
        });
        widgets::rule(ui);
        let text = tr("While you use this PC.");
        self.device_switch(ui, device, DEVICE_SCREEN_ON, tr("Keep the screen on"), text);
    }

    fn device_picture(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        self.picture_row(ui, client);
        let shared = self.control.shared.clone();
        let sizes = (client.info.is_some() && self.second_screen_shapes())
            .then(|| crate::capture::vdd_resolution_menu(&shared))
            .flatten()
            .and_then(|menu| Some((menu.current, menu.text_sizes()?)));
        let Some((current, sizes)) = sizes else {
            return;
        };
        widgets::rule(ui);
        let chosen = sizes.iter().position(|size| *size == current);
        let text = [
            tr("More room for windows."),
            tr("Normal."),
            tr("Bigger and easier to tap."),
        ];
        let text = chosen.map_or("", |chosen| text[chosen]);
        let names = [tr("More room"), tr("Normal"), tr("Bigger text")];
        widgets::setting_row(ui, tr("Text size"), text, 114.0, |ui| {
            if let Some(picked) = widgets::letter_sizes(ui, chosen, names) {
                crate::capture::click_vdd_resolution(&shared, sizes[picked]);
            }
        });
    }

    fn device_drawing(&mut self, ui: &mut Ui, device: &Device) {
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
        widgets::rule(ui);
        self.device_area(ui, device);
        widgets::rule(ui);
        let name = tr("Drawing mode");
        let text = tr("Draw in Windows apps, with pressure and tilt.");
        self.device_switch(ui, device, DEVICE_DRAWING_MODE, name, text);
        if device.on(DEVICE_DRAWING_MODE) {
            let note = tr("The PC's sound is off meanwhile. In Clip Studio Paint, choose Preferences > Tablet > Tablet PC.");
            widgets::row_note(ui, note, TEXT_MUTED);
        }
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

    fn device_advanced(&mut self, ui: &mut Ui, device: &Device) {
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let open = self.device.advanced_open;
            let text = tr("Frame rate, live numbers, ⌘ key.");
            if widgets::fold_row(ui, tr("Advanced"), text, open).clicked() {
                self.device.advanced_open = !open;
            }
            widgets::fold(ui, "device-advanced", self.device.advanced_open, |ui| {
                widgets::rule(ui);
                let options = [(0, tr("Automatic")), (30, "30"), (60, "60"), (120, "120")];
                let text = tr("Automatic is right for most people.");
                self.device_choice(
                    ui,
                    device,
                    DEVICE_FRAME_RATE,
                    tr("Frame rate"),
                    text,
                    &options,
                );
                widgets::rule(ui);
                let text = tr("In a corner of the iPad.");
                self.device_switch(
                    ui,
                    device,
                    DEVICE_LIVE_NUMBERS,
                    tr("Show live numbers"),
                    text,
                );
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
            });
        });
    }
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
