//! The overlay: a few readings, small and on top of everything else.

use std::time::Instant;

use eframe::egui::{
    containers::scroll_area::{DragScroll, ScrollSource},
    pos2, vec2, Align, Layout, PointerButton, Rect, ScrollArea, Sense, Ui, UiBuilder,
    ViewportCommand,
};

use super::super::super::{
    icons::{self, Icon},
    theme::*,
    widgets,
};
use super::full::{status, warnings};
use super::options::Panel;
use super::style::{Preset, Statistic};
use super::tiles::{self, Drawn};
use super::{Preferences, Sample, Tile, View};
use crate::i18n::{tr, trf};

const BAR: f32 = 30.0;
const EDGE: f32 = 8.0;
const GAP: f32 = 5.0;

impl View {
    pub(super) fn compact(
        &mut self,
        ui: &mut Ui,
        prefs: &mut Preferences,
        sample: &Sample,
        now: Instant,
    ) {
        let room = ui.max_rect();
        // Under everything else, so that the buttons keep their clicks.
        if !prefs.locked {
            let held = ui.interact(room, ui.id().with("move"), Sense::drag());
            if held.drag_started_by(PointerButton::Primary) {
                prefs.position = super::super::position::Position::Free;
                ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
            }
        }
        let inside = room.shrink(EDGE);
        let (bar, body) = inside.split_top_bottom_at_y(inside.top() + BAR);

        let right = Layout::right_to_left(Align::Center);
        let mut end = ui.new_child(UiBuilder::new().max_rect(bar).layout(right));
        end.spacing_mut().item_spacing.x = 2.0;
        if prefs.locked {
            // Clicks go through, so a button would only look like one.
            let (rect, _) = end.allocate_exact_size(vec2(20.0, 14.0), Sense::hover());
            icons::paint(end.painter(), rect, Icon::Lock, TEXT_MUTED);
        } else {
            let restore = tr("Restore dashboard window");
            if widgets::icon_button(&mut end, Icon::Fit, restore).clicked() {
                prefs.overlay = false;
            }
            let lock = tr("Pass clicks through the overlay. Unlock it in EternalMonitor.");
            if widgets::icon_button(&mut end, Icon::Lock, lock).clicked() {
                prefs.locked = true;
            }
            if widgets::icon_button(&mut end, Icon::Gear, tr("Overlay options")).clicked() {
                let mut panel = Panel::of(ui.ctx());
                panel.open = true;
                panel.overlay = true;
                panel.keep(ui.ctx());
                prefs.overlay = false;
            }
        }
        let warnings = warnings(sample);
        if !warnings.is_empty() {
            let (rect, response) = end.allocate_exact_size(vec2(22.0, 15.0), Sense::hover());
            icons::paint(end.painter(), rect, Icon::Warning, WARNING);
            response.on_hover_text(warnings.join("\n"));
        }

        let left = end.min_rect().left() - 8.0;
        let across = Layout::left_to_right(Align::Center);
        let rest = Rect::from_min_max(bar.min, pos2(left, bar.max.y));
        let mut start = ui.new_child(UiBuilder::new().max_rect(rest).layout(across));
        let (said, color) = status(self, prefs, now);
        let (dot, _) = start.allocate_exact_size(vec2(12.0, 8.0), Sense::hover());
        start.painter().circle_filled(dot.center(), 3.0, color);
        let shown = self.tiles(prefs, sample, true);
        let summarizes = shown.iter().any(|tile| {
            prefs
                .style
                .details
                .get(&tile.id)
                .is_some_and(|d| d.statistic != Statistic::Latest)
        });
        if summarizes && self.fresh(now, prefs) {
            let span = trf("{number} min", &[("number", &prefs.minutes.to_string())]);
            widgets::truncated(&mut start, &format!("{said} · {span}"), muted);
        } else {
            widgets::truncated(&mut start, said, muted);
        }

        self.overlay_body(ui, body, prefs, sample, now, &shown);
    }

    pub(super) fn preview(&self, ui: &mut Ui, prefs: &Preferences, sample: &Sample, now: Instant) {
        widgets::wrapped(ui, tr("Overlay preview"), strong);
        let width = ui.available_width();
        let shown = self.tiles(prefs, sample, true);
        let count = shown.len().max(1);
        let cols = prefs.columns_for(width - EDGE * 2.0, count);
        let height = (count.div_ceil(cols) as f32 * (prefs.row_height() + GAP) + 2.0 * EDGE)
            .clamp(98.0, 360.0);
        let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        ui.painter().rect_filled(area, 12.0, SURFACE);
        self.overlay_body(ui, area.shrink(EDGE), prefs, sample, now, &shown);
        for text in warnings(sample) {
            widgets::wrapped(ui, text, |s| muted(s).color(WARNING));
        }
        ui.add_space(8.0);
    }

    fn overlay_body(
        &self,
        ui: &mut Ui,
        body: Rect,
        prefs: &Preferences,
        sample: &Sample,
        now: Instant,
        shown: &[Tile],
    ) {
        let mut part = ui.new_child(UiBuilder::new().max_rect(body));
        part.set_clip_rect(body.intersect(ui.clip_rect()));
        if shown.is_empty() {
            let warnings = warnings(sample);
            let text = match warnings.first() {
                Some(warning) => warning,
                None if prefs.reads_nothing() => tr("Nothing is being read"),
                None if self.last.is_none() => return,
                None if prefs.style.preset == Preset::Thermals
                    && prefs.overlay_readings.is_none() =>
                {
                    tr("Choose temperature, power or fan sensors in HWiNFO.")
                }
                None if sample.readings.is_empty() => tr("No readings"),
                None => tr("No readings chosen"),
            };
            widgets::wrapped(&mut part, text, muted);
            return;
        }
        let fresh = self.fresh(now, prefs);
        let low = prefs.row_height();
        let columns = prefs.columns_for(body.width(), shown.len());
        let rows = shown.len().div_ceil(columns);
        // A scroll area can report an extra fraction of a point. Only
        // give it drags if the rows really don't fit at minimum height.
        let overflows = rows as f32 * (low + GAP) - GAP > body.height();
        ScrollArea::vertical()
            .auto_shrink(false)
            .scroll_source(ScrollSource {
                drag: if overflows && (!prefs.overlay || !prefs.locked) {
                    DragScroll::Always
                } else {
                    DragScroll::Never
                },
                ..Default::default()
            })
            .show(&mut part, |ui| {
                let high = if prefs.style.rows { 55.0 } else { 120.0 };
                let (count, size) = (shown.len(), (low, high));
                tiles::grid(
                    ui,
                    count,
                    columns,
                    GAP,
                    size,
                    body.height(),
                    |ui, rect, at| {
                        let tile = &shown[at];
                        let drawn = Drawn {
                            prefs,
                            series: self.series.get(&tile.id),
                            until: self.last,
                            fresh,
                        };
                        tiles::compact(ui, rect, tile, &drawn);
                    },
                );
            });
    }
}

impl Preferences {
    fn row_height(&self) -> f32 {
        match (self.style.rows, self.overlay_graphs()) {
            (true, _) => 28.0,
            (false, true) => 54.0,
            (false, false) => 40.0,
        }
    }

    fn overlay_columns(&self, width: f32) -> usize {
        let maximum = if self.style.columns == 0 {
            usize::MAX
        } else {
            self.style.columns.into()
        };
        let least = if self.style.rows { 188.0 } else { 116.0 };
        tiles::columns(width, maximum, least, GAP)
    }

    fn columns_for(&self, available: f32, count: usize) -> usize {
        // A wide editor must not show more columns than the actual overlay.
        // A user-resized floating overlay still uses all its own width.
        let width = if self.overlay {
            available
        } else {
            available.min(self.overlay_width() - 2.0 * EDGE)
        };
        let cols = self.overlay_columns(width).min(count);
        if self.style.columns == 0 && count == 4 && cols == 3 {
            2
        } else {
            cols
        }
    }

    fn overlay_width(&self) -> f32 {
        match (self.style.rows, self.style.columns) {
            (true, 1) => 290.0,
            (false, 1) => 260.0,
            (false, 2) => 310.0,
            (false, 4) => 520.0,
            _ => 420.0,
        }
    }

    /// Keep common selections visible without scrolling, including after
    /// locking. A change in the live sensor count never moves the window.
    pub(crate) fn overlay_size(&self) -> eframe::egui::Vec2 {
        let max = if self.style.preset == Preset::Gaming {
            8
        } else {
            6
        };
        let count = self
            .overlay_readings
            .as_ref()
            .map_or(max, |items| items.len().max(1));
        let width = self.overlay_width();
        let columns = self.overlay_columns(width - 2.0 * EDGE);
        let rows = count.div_ceil(columns);
        let height = (self.row_height() + GAP) * rows as f32 + 2.0 * EDGE + BAR - GAP + 16.0;
        vec2(width, height.clamp(100.0, 510.0))
    }
}

#[cfg(test)]
mod tests {
    use super::Preferences;

    #[test]
    fn a_wide_preview_follows_the_floating_layout() {
        let mut prefs = Preferences::default();
        assert_eq!(prefs.columns_for(600.0, 6), 3);
        assert_eq!(prefs.columns_for(600.0, 4), 2);
        prefs.style.columns = 4;
        assert_eq!(prefs.columns_for(600.0, 6), 4);
        prefs.style.rows = true;
        assert_eq!(prefs.columns_for(600.0, 6), 2);
        assert_eq!(prefs.columns_for(245.0, 6), 1);
        prefs.overlay = true;
        prefs.style.rows = false;
        prefs.style.columns = 0;
        assert_eq!(prefs.columns_for(600.0, 6), 5);
    }
}
