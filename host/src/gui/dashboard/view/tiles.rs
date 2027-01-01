//! One reading: its name, its value and how it has been going.

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, pos2, text::TextWrapping, vec2, Color32, FontFamily, FontId, Galley, Mesh, Painter, Pos2,
    Rect, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType,
};

use super::super::super::{theme::*, widgets};
use super::{seconds, Preferences, Series, Tile, GAP};

const NONE: &str = "—";

/// `value` with as many decimals as its unit makes use of.
pub(super) fn number(value: f64, unit: &str) -> String {
    let decimals = match unit.trim() {
        "%" | "°C" | "°F" | "FPS" | "fps" | "RPM" | "MHz" | "MB" | "MT/s" => 0,
        "V" => 3,
        "GHz" => 2,
        "GB" | "GiB" | "W" | "ms" | "Mbps" => 1,
        _ if value.abs() < 10.0 => 2,
        _ if value.abs() < 100.0 => 1,
        _ => 0,
    };
    decimal_number(value, decimals)
}

impl Tile {
    fn range(&self, trend: &Trend) -> String {
        let low = self.formatted(trend.low);
        let high = self.formatted(trend.high);
        if low == high {
            low
        } else {
            format!("{low} – {high}")
        }
    }

    fn display_unit(&self) -> &str {
        self.temperature.unit(&self.unit)
    }

    fn formatted(&self, value: f64) -> String {
        let value = self.temperature.display(&self.unit, value);
        match self.decimals {
            Some(precision) => decimal_number(value, usize::from(precision.min(3))),
            None => number(value, self.display_unit()),
        }
    }
}

fn decimal_number(value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    // Rounding can leave a minus in front of nothing.
    match text.strip_prefix('-') {
        Some(rest) if rest.chars().all(|c| matches!(c, '0' | '.')) => rest.to_string(),
        _ => text,
    }
}

/// `text` on one line, cut short with "…" where it does not fit.
fn line(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = TextWrapping::truncate_at_width(width.max(1.0));
    ui.painter().layout_job(job)
}

fn value_line(ui: &Ui, tile: &Tile, size: f32, width: f32) -> Arc<Galley> {
    colored_value(ui, tile, size, width, TEXT)
}

fn colored_value(ui: &Ui, tile: &Tile, size: f32, width: f32, ink: Color32) -> Arc<Galley> {
    let layout = |size: f32| {
        let mut job = match tile.value {
            Some(value) => {
                widgets::value_with_unit(&tile.formatted(value), tile.display_unit(), size)
            }
            None => widgets::value_with_unit(NONE, "", size),
        };
        job.sections[0].format.color = ink;
        job.wrap = TextWrapping::truncate_at_width(width.max(1.0));
        ui.painter().layout_job(job)
    };
    // A long number gets smaller before it loses a digit.
    let whole = layout(size);
    if whole.elided {
        layout(size * 0.7)
    } else {
        whole
    }
}

fn describe(ui: &Ui, rect: Rect, tile: &Tile) -> egui::Response {
    let response = ui.interact(rect, ui.id().with(("reading", &tile.id)), Sense::hover());
    let value = tile.value.map_or(NONE.to_string(), |value| {
        format!("{} {}", tile.formatted(value), tile.display_unit())
    });
    let said = format!("{}: {}", tile.label, value.trim());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &said));
    response
}

pub(super) fn columns(width: f32, count: usize, least: f32, gap: f32) -> usize {
    (((width + gap) / (least + gap)) as usize).clamp(1, count)
}

/// Rows of equal tiles over the width there is. They
/// grow from `low` to `high` to use up `room`.
pub(super) fn grid(
    ui: &mut Ui,
    count: usize,
    columns: usize,
    gap: f32,
    (low, high): (f32, f32),
    room: f32,
    mut draw: impl FnMut(&mut Ui, Rect, usize),
) {
    if count == 0 {
        return;
    }
    let width = ui.available_width();
    let columns = columns.clamp(1, count);
    let rows = count.div_ceil(columns);
    let height = ((room + gap) / rows as f32 - gap).clamp(low, high);
    let tile = vec2((width + gap) / columns as f32 - gap, height);
    let all = vec2(width, rows as f32 * (height + gap) - gap);
    let (area, _) = ui.allocate_exact_size(all, Sense::hover());
    for at in 0..count {
        let place = vec2(
            (at % columns) as f32 * (tile.x + gap),
            (at / columns) as f32 * (tile.y + gap),
        );
        draw(ui, Rect::from_min_size(area.min + place, tile), at);
    }
}

pub(super) struct Drawn<'a> {
    pub prefs: &'a Preferences,
    pub series: Option<&'a Series>,
    /// When the latest sample came, the right end of the trend.
    pub until: Option<Instant>,
    pub fresh: bool,
}

impl Drawn<'_> {
    fn trend(&self, tile: &Tile) -> Option<Trend> {
        Trend::of(self.series?, &tile.unit, self.until?, self.prefs.span())
    }

    fn color(&self, tile: &Tile) -> Color32 {
        if self.fresh && tile.value.is_some() {
            ACCENT
        } else {
            TEXT_FAINT
        }
    }
}

/// One reading per row. The plot and its time scale stay aligned even if
/// the number to the left gains a digit.
pub(super) fn wide_card(ui: &mut Ui, rect: Rect, tile: &Tile, drawn: &Drawn) {
    let response = describe(ui, rect, tile);
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect(
        rect,
        12.0,
        SURFACE,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    let pad = if rect.width() < 480.0 { 14.0 } else { 20.0 };
    let inside = rect.shrink2(vec2(pad, 14.0));
    let width = (inside.width() * 0.27).clamp(116.0, 230.0);
    let label = line(ui, &tile.label, FontId::new(HEADING, medium()), TEXT, width);
    let elided = label.elided;
    painter.galley(inside.min, label, TEXT);
    let foot = inside.bottom() - 14.0;
    let source = line(
        ui,
        &tile.source,
        FontId::proportional(CAPTION),
        TEXT_MUTED,
        width,
    );
    painter.galley(pos2(inside.left(), foot), source, TEXT_MUTED);
    let text_size = (inside.height() * 0.37).clamp(26., 44.);
    let value = value_line(ui, tile, text_size, width);
    let value_y = inside.center().y - value.size().y * 0.5 + 1.0;
    let opacity = if drawn.fresh && tile.value.is_some() {
        1.0
    } else {
        0.55
    };
    painter.galley_at_opacity(opacity, pos2(inside.left(), value_y), value);

    let plot = Rect::from_min_max(
        pos2(inside.left() + width + 12.0, inside.top() + 4.0),
        pos2(inside.right() - 3.0, foot - 10.0),
    );
    for fraction in [0.0, 0.5, 1.0] {
        painter.hline(
            plot.x_range(),
            egui::lerp(plot.y_range(), fraction),
            Stroke::new(1.0, BORDER),
        );
    }
    if let Some(trend) = drawn.trend(tile) {
        let point = trend.paint(painter, plot, drawn.color(tile), response.hover_pos());
        let mono = FontId::new(CAPTION, FontFamily::Monospace);
        let elapsed = format!("−{}", seconds(trend.span.as_secs()));
        let time = line(ui, &elapsed, mono.clone(), TEXT_MUTED, plot.width() * 0.34);
        let left = plot.left() + time.size().x + 8.0;
        painter.galley(pos2(plot.left(), foot), time, TEXT_MUTED);
        let (reading, color) = if let Some((value, ago)) = point {
            (
                format!(
                    "{} {} · −{}",
                    tile.formatted(value),
                    tile.display_unit(),
                    seconds(ago.as_secs())
                ),
                TEXT,
            )
        } else {
            (
                format!("{} {}", tile.range(&trend), tile.display_unit()),
                TEXT_MUTED,
            )
        };
        let range = line(ui, &reading, mono, color, plot.right() - left);
        painter.galley(pos2(plot.right() - range.size().x, foot), range, color);
    }
    if elided {
        response.on_hover_text(&tile.label);
    }
}

pub(super) fn card(ui: &mut Ui, rect: Rect, tile: &Tile, drawn: &Drawn) {
    let response = describe(ui, rect, tile);
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let edge = Stroke::new(1.0, BORDER);
    painter.rect(rect, 12.0, SURFACE, edge, StrokeKind::Inside);
    let inside = rect.shrink2(vec2(14.0, 12.0));
    let sans = |size| FontId::new(size, FontFamily::Proportional);
    let label = line(ui, &tile.label, sans(SMALL), TEXT_MUTED, inside.width());
    let cut = label.elided;
    let mut y = inside.top() + label.size().y + 2.0;
    painter.galley(inside.min, label, TEXT_MUTED);

    let value = value_line(ui, tile, 24.0, inside.width());
    let value_height = value.size().y;
    let painter = ui.painter();
    let faded = if drawn.fresh && tile.value.is_some() {
        1.0
    } else {
        0.55
    };
    painter.galley_at_opacity(faded, pos2(inside.left(), y), value);
    y += value_height + 6.0;

    let trend = drawn.trend(tile);
    let foot = inside.bottom() - 14.0;
    let plot = Rect::from_min_max(pos2(inside.left(), y), pos2(inside.right(), foot - 6.0));
    let mut pointed = None;
    if drawn.prefs.graphs && plot.height() >= 12.0 {
        match &trend {
            Some(trend) => {
                let pointer = response.hover_pos();
                pointed = trend.paint(ui.painter(), plot, drawn.color(tile), pointer);
            }
            None => {
                let base = Stroke::new(1.0, BORDER);
                ui.painter().hline(plot.x_range(), plot.bottom(), base);
            }
        }
    }

    // Under the pointer it says what that point was, else how low and high it
    // has been.
    let source = line(
        ui,
        &tile.source,
        sans(10.5),
        TEXT_FAINT,
        inside.width() / 2.0,
    );
    let source_width = source.size().x;
    let range = match (pointed, &trend) {
        (Some((value, ago)), _) => {
            format!("{} · −{}", tile.formatted(value), seconds(ago.as_secs()))
        }
        (None, Some(trend)) => tile.range(trend),
        (None, None) => String::new(),
    };
    let mono = FontId::new(10.5, FontFamily::Monospace);
    let color = if pointed.is_some() { TEXT } else { TEXT_FAINT };
    let range = line(ui, &range, mono, color, inside.width() - source_width - 8.0);
    let painter = ui.painter();
    painter.galley(pos2(inside.left(), foot), range, color);
    let right = pos2(inside.right() - source_width, foot);
    painter.galley(right, source, TEXT_FAINT);
    if cut {
        response.on_hover_text(&tile.label);
    }
}

/// The overlay's tile: no card of its own, and nothing faint, as anything can
/// be behind it.
pub(super) fn compact(ui: &mut Ui, rect: Rect, tile: &Tile, drawn: &Drawn) {
    let style = &drawn.prefs.style;
    let detail = style.details.get(&tile.id);
    let alarm = drawn.fresh
        && detail
            .and_then(|d| d.limit.as_ref())
            .is_some_and(|limit| limit.reached(tile.value, &tile.unit));
    let response = describe(ui, rect, tile);
    if alarm {
        let label = format!("{} · {}", tile.label, crate::i18n::tr("Outside limit"));
        let value = tile.value.map(|v| tile.formatted(v)).unwrap_or_default();
        let said = format!("{label}: {value} {}", tile.display_unit());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, &said));
    }
    if !ui.is_rect_visible(rect) {
        return;
    }
    let inside = rect.shrink2(vec2(6.0, 2.0));
    let painter = ui.painter();
    let color = detail.and_then(|d| d.color).unwrap_or(style.color);
    let ink = if alarm { DANGER } else { color.ink() };
    // Translated built-in labels already use the display order. User
    // aliases stay in reading order for saving and for accessibility.
    let alias = detail.is_some_and(|d| !d.alias.trim().is_empty());
    let mut name = if alias {
        crate::i18n::bidi::visual_name(&tile.label)
    } else {
        tile.label.clone()
    };
    if alarm {
        name.insert_str(0, "! ");
    }
    let label_color = if alarm { DANGER } else { TEXT_MUTED };
    let show_plot = drawn.prefs.overlay_graphs() && !detail.is_some_and(|d| d.hide_graph);
    let faded = if drawn.fresh && tile.value.is_some() {
        1.0
    } else {
        0.55
    };
    let (cut, plot) = if style.rows {
        let value = colored_value(ui, tile, 15.0, inside.width() * 0.49, ink);
        let at = pos2(
            inside.right() - value.size().x,
            inside.center().y - value.size().y / 2.0,
        );
        // Hold the plot still while the value changes digit count.
        let value_width = (inside.width() * 0.34)
            .clamp(56.0, 84.0)
            .max(value.size().x);
        let plot_right = inside.right() - value_width - 7.0;
        let available = (plot_right - inside.left() + 1.0).max(1.0);
        let label_width = if show_plot {
            (available - 46.0).max(68.0).min(available)
        } else {
            available
        };
        let label = line(
            ui,
            &name,
            FontId::new(12.5, medium()),
            label_color,
            label_width,
        );
        let cut = label.elided;
        // Keep the cards distinguishable in two-column compact layouts.
        // Never split a name the user supplied.
        let model = name.rsplit_once(" · ").filter(|_| {
            (cut || inside.width() < 225.0) && !alias && tile.id.starts_with("windows/card/")
        });
        if let Some((metric, card)) = model {
            let first = line(
                ui,
                metric,
                FontId::new(11.5, medium()),
                label_color,
                label_width,
            );
            let second = line(
                ui,
                card,
                FontId::proportional(10.5),
                TEXT_MUTED,
                label_width,
            );
            let top = inside.center().y - (first.size().y + second.size().y) / 2.0;
            let next = top + first.size().y;
            painter.galley(pos2(inside.left(), top), first, label_color);
            painter.galley(pos2(inside.left(), next), second, TEXT_MUTED);
        } else {
            let left = pos2(inside.left(), inside.center().y - label.size().y / 2.0);
            painter.galley(left, label, label_color);
        }
        painter.galley_at_opacity(faded, at, value);
        let plot = Rect::from_min_max(
            pos2(inside.left() + label_width + 4.0, inside.top() + 4.0),
            pos2(plot_right, inside.bottom() - 4.0),
        );
        (cut, plot)
    } else {
        let label = line(
            ui,
            &name,
            FontId::new(11.5, medium()),
            label_color,
            inside.width(),
        );
        let cut = label.elided;
        let value = colored_value(ui, tile, 19.0, inside.width(), ink);
        let y = inside.top() + label.size().y;
        let below = y + value.size().y + 1.0;
        painter.galley(inside.min, label, label_color);
        painter.galley_at_opacity(faded, pos2(inside.left(), y), value);
        (
            cut,
            Rect::from_min_max(pos2(inside.left(), below), inside.max),
        )
    };
    if show_plot && plot.height() >= 8.0 && plot.width() >= 22.0 {
        if let Some(trend) = drawn.trend(tile) {
            let color = if alarm {
                DANGER
            } else if !drawn.fresh || ink == TEXT {
                drawn.color(tile)
            } else {
                ink
            };
            trend.paint(painter, plot, color, None);
        }
    }
    if cut || alarm {
        response.on_hover_text(&name);
    }
}

trait Faded {
    fn galley_at_opacity(&self, opacity: f32, at: Pos2, galley: Arc<Galley>);
}

impl Faded for Painter {
    /// Draws `galley` in its own colors, at `opacity`.
    fn galley_at_opacity(&self, opacity: f32, at: Pos2, galley: Arc<Galley>) {
        let shape = egui::epaint::TextShape::new(at, galley, TEXT);
        self.add(shape.with_opacity_factor(opacity));
    }
}

/// A sensor's values within the time shown.
pub(super) struct Trend {
    /// Unbroken stretches, each point as how long before the end it was.
    runs: Vec<Vec<(Duration, f64)>>,
    pub low: f64,
    pub high: f64,
    /// What the bottom and the top of the plot stand for.
    pub bounds: (f64, f64),
    filled: bool,
    pub(super) span: Duration,
}

impl Trend {
    pub(super) fn of(series: &Series, unit: &str, until: Instant, span: Duration) -> Option<Self> {
        let mut runs: Vec<Vec<(Duration, f64)>> = Vec::new();
        let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut before: Option<Instant> = None;
        for (at, value) in &series.points {
            let ago = until.saturating_duration_since(*at);
            if ago > span || value.is_nan() {
                before = None;
                continue;
            }
            (low, high) = (low.min(*value), high.max(*value));
            let joined = before.is_some_and(|before| at.duration_since(before) <= GAP);
            match runs.last_mut().filter(|_| joined) {
                Some(run) => run.push((ago, *value)),
                None => runs.push(vec![(ago, *value)]),
            }
            before = Some(*at);
        }
        if runs.is_empty() {
            return None;
        }
        // A percentage fills the plot from 0 to 100. Anything else is a line
        // between its own low and high, which isn't filled: its bottom is not
        // zero.
        let filled = unit.trim() == "%" && low >= 0.0 && high <= 100.0;
        let bounds = if filled {
            (0.0, 100.0)
        } else {
            let middle = (low + high) / 2.0;
            // A one-degree change at idle should not fill a tiny graph.
            // These floors are equivalent in both temperature units.
            let minimum = match unit.trim() {
                "°C" => 5.0,
                "°F" => 9.0,
                _ => (high.abs() * 0.025).max(0.01),
            };
            let half = ((high - low) / 2.0).max(minimum) * 1.15;
            (middle - half, middle + half)
        };
        // During startup show only the time we have actually collected,
        // with a small initial scale. Never imply older readings exist.
        let oldest = runs[0][0].0;
        let span = span.min(oldest.max(Duration::from_secs(5)));
        Some(Self {
            runs,
            low,
            high,
            bounds,
            filled,
            span,
        })
    }

    #[cfg(test)]
    pub(super) fn run_lengths(&self) -> Vec<usize> {
        self.runs.iter().map(Vec::len).collect()
    }

    /// Returns the value nearest to `pointer`, and how long ago it was.
    fn paint(
        &self,
        painter: &Painter,
        plot: Rect,
        color: Color32,
        pointer: Option<Pos2>,
    ) -> Option<(f64, Duration)> {
        let (bottom, top) = self.bounds;
        let place = |(ago, value): (Duration, f64)| {
            let part = 1.0 - ago.as_secs_f32() / self.span.as_secs_f32();
            let up = ((value - bottom) / (top - bottom)) as f32;
            pos2(
                egui::lerp(plot.x_range().min..=plot.x_range().max, part),
                egui::lerp(plot.bottom()..=plot.top(), up),
            )
        };
        painter.hline(plot.x_range(), plot.bottom(), Stroke::new(1.0, BORDER));
        for run in &self.runs {
            let points: Vec<Pos2> = run.iter().copied().map(place).collect();
            if let [only] = points[..] {
                painter.circle_filled(only, 1.8, color);
                continue;
            }
            if self.filled {
                let mut mesh = Mesh::default();
                for (i, point) in points.iter().enumerate() {
                    mesh.colored_vertex(*point, color.gamma_multiply(0.2));
                    mesh.colored_vertex(pos2(point.x, plot.bottom()), color.gamma_multiply(0.02));
                    if i > 0 {
                        let base = i as u32 * 2;
                        mesh.add_triangle(base - 2, base - 1, base);
                        mesh.add_triangle(base - 1, base + 1, base);
                    }
                }
                painter.add(Shape::mesh(mesh));
            }
            painter.add(Shape::line(points, Stroke::new(1.5, color)));
        }
        if let Some(&latest) = self.runs.last().and_then(|run| run.last()) {
            if latest.0.is_zero() && plot.height() >= 24.0 {
                painter.circle_filled(place(latest), 2.6, color);
            }
        }
        let pointer = pointer.filter(|pointer| plot.contains(*pointer))?;
        let nearest = self.runs.iter().flatten().copied().min_by(|a, b| {
            let away = |point| (place(point).x - pointer.x).abs();
            away(*a).total_cmp(&away(*b))
        })?;
        let at = place(nearest);
        painter.vline(at.x, plot.y_range(), Stroke::new(1.0, BORDER_STRONG));
        painter.circle(at, 3.0, color, Stroke::new(1.5, SURFACE));
        Some((nearest.1, nearest.0))
    }
}
