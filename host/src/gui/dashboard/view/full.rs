//! The hardware window: a bar, the readings, and their options beside or
//! over them.

use std::time::Instant;

use eframe::egui::{
    self, pos2, vec2, Align, Color32, Frame, Layout, Margin, Rect, ScrollArea, Sense, Stroke, Ui,
    UiBuilder,
};

use super::super::super::{
    icons::{self, Icon},
    theme::*,
    widgets::{self, Tone},
};
use super::options::{self, Panel};
use super::tiles::{self, Drawn};
use super::{Preferences, Sample, View};
use crate::i18n::tr;

const BAR: f32 = 54.0;
const OPTIONS: f32 = 330.0;
/// Narrower, the options take the place of the readings.
const BESIDE: f32 = 700.0;

/// What the status says, and its dot's color.
pub(super) fn status(view: &View, prefs: &Preferences, now: Instant) -> (&'static str, Color32) {
    if prefs.reads_nothing() {
        (tr("Off"), TEXT_FAINT)
    } else if view.last.is_none() {
        (tr("Waiting for readings"), TEXT_FAINT)
    } else if view.fresh(now, prefs) {
        (tr("Live"), ACCENT)
    } else {
        (tr("No new readings"), WARNING)
    }
}

/// The warnings, each once.
pub(super) fn warnings(sample: &Sample) -> Vec<&'static str> {
    let mut each: Vec<&str> = Vec::new();
    for warning in &sample.warnings {
        let warning = warning.text();
        if !each.contains(&warning) {
            each.push(warning);
        }
    }
    each
}

impl View {
    pub(super) fn full(
        &mut self,
        ui: &mut Ui,
        prefs: &mut Preferences,
        sample: &Sample,
        now: Instant,
    ) {
        let mut panel = Panel::of(ui.ctx());
        let room = ui.max_rect();
        let (bar, body) = room.split_top_bottom_at_y(room.top() + BAR);
        self.bar(ui, bar, prefs, &mut panel, now);
        ui.painter()
            .hline(room.x_range(), bar.bottom(), Stroke::new(1.0, BORDER));
        let beside = room.width() >= BESIDE;
        let (readings, options) = if panel.open && beside {
            let (readings, options) = body.split_left_right_at_x(body.right() - OPTIONS);
            ui.painter()
                .vline(options.left(), body.y_range(), Stroke::new(1.0, BORDER));
            (Some(readings), Some(options))
        } else if panel.open {
            (None, Some(body))
        } else {
            (Some(body), None)
        };
        if let Some(rect) = readings {
            within(ui, rect, "readings", |ui| {
                if panel.open && panel.overlay {
                    self.preview(ui, prefs, sample, now);
                    options::overlay_window(ui, prefs);
                } else {
                    self.readings(ui, rect.height(), prefs, sample, &mut panel, now);
                }
            });
        }
        if let Some(rect) = options {
            within(ui, rect, "options", |ui| {
                if !beside && panel.overlay {
                    self.preview(ui, prefs, sample, now);
                }
                options::show(ui, prefs, sample, &mut panel, beside);
            });
        }
        panel.keep(ui.ctx());
    }

    fn bar(
        &self,
        ui: &mut Ui,
        rect: Rect,
        prefs: &mut Preferences,
        panel: &mut Panel,
        now: Instant,
    ) {
        let inside = rect.shrink2(vec2(16.0, 0.0));
        let right = Layout::right_to_left(Align::Center);
        let mut buttons = ui.new_child(UiBuilder::new().max_rect(inside).layout(right));
        let (icon, label) = if panel.open {
            (Icon::Cross, tr("Close the options"))
        } else {
            (Icon::Gear, tr("Dashboard options"))
        };
        if widgets::icon_button(&mut buttons, icon, label).clicked() {
            panel.open = !panel.open;
        }
        let overlay = if rect.width() < 520.0 {
            widgets::icon_button(&mut buttons, Icon::Display, tr("Show as overlay"))
        } else {
            let icon = Some(Icon::Display);
            widgets::button(&mut buttons, Tone::Secondary, icon, tr("Show as overlay"))
        };
        if overlay.clicked() {
            prefs.overlay = true;
        }

        let left = buttons.min_rect().left() - 12.0;
        let middle = Rect::from_min_max(inside.min, pos2(left, inside.max.y));
        let across = Layout::left_to_right(Align::Center);
        let mut text = ui.new_child(UiBuilder::new().max_rect(middle).layout(across));
        widgets::truncated(&mut text, tr("Hardware dashboard"), heading);
        let (said, color) = status(self, prefs, now);
        // With no room for both, the dot still says it.
        let whole = widgets::text_width(&text, said, muted) + 14.0;
        let (dot, _) = text.allocate_exact_size(vec2(8.0, 8.0), Sense::hover());
        text.painter().circle_filled(dot.center(), 3.5, color);
        if text.available_width() >= whole {
            let label = text.label(muted(said));
            widgets::automation_id(&label, said);
        }
    }

    fn readings(
        &self,
        ui: &mut Ui,
        height: f32,
        prefs: &mut Preferences,
        sample: &Sample,
        panel: &mut Panel,
        now: Instant,
    ) {
        let top = ui.cursor().top();
        for warning in warnings(sample) {
            note(ui, warning);
        }
        let shown = self.tiles(prefs, sample, false);
        if shown.is_empty() {
            self.nothing(ui, prefs, sample, panel);
            return;
        }
        let used = ui.cursor().top() - top;
        // With only a few readings on a wide screen,
        // give each a full timeline next to its number. Denser selections
        // retain the grid, as do narrow views and the numbers-only mode.
        let wide = prefs.graphs && shown.len() <= 3 && ui.available_width() >= 360.0;
        let size = if wide {
            (112.0, 240.0)
        } else if prefs.graphs {
            (118.0, 210.0)
        } else {
            (84.0, 84.0)
        };
        let drawn = |id: &str| Drawn {
            prefs,
            series: self.series.get(id),
            until: self.last,
            fresh: self.fresh(now, prefs),
        };
        let room = height - used - 2.0 * f32::from(EDGE);
        let least = if wide { ui.available_width() } else { 158.0 };
        let columns = tiles::columns(ui.available_width(), shown.len(), least, 12.0);
        // Spread the last row across the space, e.g. 3+3 instead of 4+2.
        // Give the four Windows readings two full chart rows when they fit.
        let mut rows = shown.len().div_ceil(columns);
        if prefs.graphs && shown.len() == 4 && room >= 2.0 * size.0 + 12.0 {
            rows = rows.max(2);
        }
        let columns = shown.len().div_ceil(rows);
        tiles::grid(
            ui,
            shown.len(),
            columns,
            12.0,
            size,
            room,
            |ui, rect, at| {
                let tile = &shown[at];
                if wide {
                    tiles::wide_card(ui, rect, tile, &drawn(&tile.id));
                } else {
                    tiles::card(ui, rect, tile, &drawn(&tile.id));
                }
            },
        );
    }

    fn nothing(&self, ui: &mut Ui, prefs: &mut Preferences, sample: &Sample, panel: &mut Panel) {
        ui.add_space(12.0);
        if prefs.reads_nothing() {
            let (title, hint) = (
                tr("Nothing is being read"),
                tr("Turn on a source to see readings."),
            );
            widgets::empty_state(ui, Icon::Activity, title, hint);
            ui.vertical_centered(|ui| {
                ui.set_max_width(460.0);
                widgets::list_card().show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    options::sources(ui, prefs);
                });
            });
            return;
        }
        if self.last.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                widgets::spinner(ui, 20.0);
                ui.add_space(6.0);
                widgets::wrapped(ui, tr("Waiting for readings"), muted);
            });
            return;
        }
        let (title, hint, action) = if sample.readings.is_empty() {
            (
                tr("No readings"),
                tr("Your sources aren’t reporting any readings yet."),
                tr("Choose sources"),
            )
        } else {
            (
                tr("No readings chosen"),
                tr("Choose what you want to see here."),
                tr("Choose readings"),
            )
        };
        widgets::empty_state(ui, Icon::Activity, title, hint);
        ui.vertical_centered(|ui| {
            if widgets::button(ui, Tone::Secondary, None, action).clicked() {
                panel.open = true;
                panel.overlay = false;
            }
        });
    }
}

const EDGE: i8 = 16;

/// A scrolling part of the window.
fn within(ui: &mut Ui, rect: Rect, id: &str, content: impl FnOnce(&mut Ui)) {
    let mut part = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    part.set_clip_rect(rect.intersect(ui.clip_rect()));
    ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink(false)
        .show(&mut part, |ui| {
            Frame::new()
                .inner_margin(Margin::same(EDGE))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    content(ui);
                    widgets::follow_focus(ui);
                });
        });
}

/// Not a [`widgets::banner`]: the main window counts those as its own.
fn note(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(tint(WARNING))
        .stroke(Stroke::new(1.0, tint_border(WARNING)))
        .corner_radius(10.0)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                let (rect, _) = ui.allocate_exact_size(vec2(15.0, 16.0), Sense::hover());
                icons::paint(ui.painter(), rect, Icon::Warning, WARNING);
                ui.vertical(|ui| {
                    widgets::wrapped(ui, text, |text| {
                        egui::RichText::new(text).size(SMALL).color(TEXT)
                    });
                });
            });
        });
}
