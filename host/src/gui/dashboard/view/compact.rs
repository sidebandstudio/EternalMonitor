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
use super::tiles::{self, Drawn};
use super::{Preferences, Sample, View};
use crate::i18n::tr;

const BAR: f32 = 30.0;
const EDGE: f32 = 8.0;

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
        widgets::truncated(&mut start, said, muted);

        let shown = self.tiles(prefs, sample, true);
        let mut part = ui.new_child(UiBuilder::new().max_rect(body));
        part.set_clip_rect(body.intersect(ui.clip_rect()));
        if shown.is_empty() {
            let text = match warnings.first() {
                Some(warning) => warning,
                None if prefs.reads_nothing() => tr("Nothing is being read"),
                None if self.last.is_none() => return,
                None if sample.readings.is_empty() => tr("No readings"),
                None => tr("No readings chosen"),
            };
            widgets::wrapped(&mut part, text, muted);
            return;
        }
        let fresh = self.fresh(now, prefs);
        let low = if prefs.graphs { 54.0 } else { 40.0 };
        const LEAST: f32 = 116.0;
        // Two 54 pt rows fit even with the host panel's 8 pt margins.
        const GAP: f32 = 5.0;
        let columns = tiles::columns(body.width(), shown.len(), LEAST, GAP);
        let rows = shown.len().div_ceil(columns);
        // A scroll area can report an extra fraction of a point. Only
        // give it drags if the rows really don't fit at minimum height.
        let overflows = rows as f32 * (low + GAP) - GAP > body.height();
        ScrollArea::vertical()
            .auto_shrink(false)
            .scroll_source(ScrollSource {
                drag: if overflows && !prefs.locked {
                    DragScroll::Always
                } else {
                    DragScroll::Never
                },
                ..Default::default()
            })
            .show(&mut part, |ui| {
                let (count, size) = (shown.len(), (low, 120.0));
                tiles::grid(
                    ui,
                    count,
                    LEAST,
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
