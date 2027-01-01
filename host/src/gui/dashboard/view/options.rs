//! What there is to choose: where readings come from, which are shown and in
//! what order, and how they look.

use std::ops::RangeInclusive;

use eframe::egui::{
    self, vec2, Align, Color32, Context, Layout, Margin, RichText, Sense, Stroke, TextEdit, Ui,
    WidgetInfo, WidgetType,
};

use super::super::super::{
    icons::Icon,
    theme::*,
    widgets::{self, Tone},
};
use super::{automatic, display_name, pick, seconds, Pick, Preferences, Sample, OPACITY};
use crate::i18n::{tr, trf};

/// Which options are open. The parent starts a new [`super::View`] when the
/// sources change, which must not close them, so egui keeps it.
#[derive(Clone, Default)]
pub(super) struct Panel {
    pub open: bool,
    /// Whose readings are being chosen: the overlay's, or the window's.
    pub overlay: bool,
    search: String,
}

impl Panel {
    fn id() -> egui::Id {
        egui::Id::new("hardware-dashboard-options")
    }

    pub(super) fn of(ctx: &Context) -> Self {
        ctx.data(|data| data.get_temp(Self::id()))
            .unwrap_or_default()
    }

    pub(super) fn keep(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp(Self::id(), self));
    }
}

pub(super) fn show(ui: &mut Ui, prefs: &mut Preferences, sample: &Sample, panel: &mut Panel) {
    widgets::group(ui, tr("Sources"), |ui| sources(ui, prefs));
    ui.add_space(8.0);
    readings(ui, prefs, sample, panel);
    ui.add_space(8.0);
    widgets::group(ui, tr("Trends"), |ui| {
        let title = tr("Show graphs");
        widgets::setting_row(ui, title, "", widgets::SWITCH.x, |ui| {
            widgets::toggle(ui, &mut prefs.graphs, title);
        });
        widgets::rule(ui);
        let title = tr("Time shown");
        choice(ui, title, &mut prefs.minutes, &[1, 5], |minutes| {
            trf("{number} min", &[("number", &minutes.to_string())])
        });
        widgets::rule(ui);
        let rates = [500, 1000, 2000, 5000];
        choice(ui, tr("Read every"), &mut prefs.interval_ms, &rates, |ms| {
            seconds(ms as f32 / 1000.0)
        });
    });
    ui.add_space(8.0);
    widgets::group(ui, tr("Overlay"), |ui| {
        let title = tr("Show as overlay");
        let what = tr("Small, and on top of other windows.");
        widgets::setting_row(ui, title, what, widgets::SWITCH.x, |ui| {
            widgets::toggle(ui, &mut prefs.overlay, title);
        });
        widgets::rule(ui);
        let title = tr("Lock the overlay");
        let what = tr("Clicks go through it. Unlock it in EternalMonitor.");
        widgets::setting_row(ui, title, what, widgets::SWITCH.x, |ui| {
            widgets::toggle(ui, &mut prefs.locked, title);
        });
        widgets::rule(ui);
        // In steps: a slider would move from under the pointer as it scales.
        let scales = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
        choice(ui, tr("Overlay size"), &mut prefs.scale, &scales, percent);
        widgets::rule(ui);
        slider(ui, tr("Opacity"), &mut prefs.opacity, OPACITY);
    });
    ui.add_space(14.0);
    let again = tr("Reset the dashboard");
    if widgets::button(ui, Tone::Secondary, Some(Icon::Undo), again).clicked() {
        prefs.reset();
        panel.search.clear();
    }
    widgets::wrapped(ui, tr("Your sources stay as they are."), faint);
}

fn percent(part: f32) -> String {
    trf(
        "{percent}%",
        &[("percent", &format!("{:.0}", part * 100.0))],
    )
}

/// Sources of readings, as rows of a card.
pub(super) fn sources(ui: &mut Ui, prefs: &mut Preferences) {
    let on = &mut prefs.sources;
    let rows = [
        (
            "Windows",
            tr("What Windows itself measures."),
            &mut on.native,
        ),
        (
            "HWiNFO",
            tr("Temperatures, fans and more, while HWiNFO is running."),
            &mut on.hwinfo,
        ),
        (
            "RTSS",
            tr("Frame rates, while RivaTuner Statistics Server is running."),
            &mut on.rtss,
        ),
        (
            "EternalMonitor",
            tr("Frame rate, bandwidth and encode time while streaming."),
            &mut on.stream,
        ),
    ];
    for (at, (name, what, on)) in rows.into_iter().enumerate() {
        if at > 0 {
            widgets::rule(ui);
        }
        widgets::setting_row(ui, name, what, widgets::SWITCH.x, |ui| {
            widgets::toggle(ui, on, name);
        });
    }
}

/// A row with a list of values.
fn choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    title: &str,
    value: &mut T,
    options: &[T],
    name: impl Fn(T) -> String,
) {
    let shown = name(*value);
    widgets::setting_row(ui, title, "", 96.0, |ui| {
        let combo = widgets::combo(title, &shown, 96.0).show_ui(ui, |ui| {
            for option in options {
                let item = egui::Button::selectable(*value == *option, name(*option));
                if widgets::menu_item(ui, item).clicked() {
                    *value = *option;
                }
            }
        });
        widgets::name_combo(ui, &combo.response, &shown);
    });
}

fn slider(ui: &mut Ui, title: &str, value: &mut f32, range: RangeInclusive<f32>) {
    widgets::setting_row(ui, title, "", 150.0, |ui| {
        let shown = percent(*value);
        let place = Layout::right_to_left(Align::Center);
        ui.allocate_ui_with_layout(vec2(40.0, 32.0), place, |ui| {
            ui.label(mono(shown, SMALL).color(TEXT_MUTED));
        });
        ui.spacing_mut().slider_width = 100.0;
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
                    egui::Slider::new(value, range)
                        .step_by(0.05)
                        .show_value(false)
                        .handle_shape(egui::style::HandleShape::Circle),
                )
            })
            .inner;
        slider.widget_info(|| WidgetInfo::slider(true, f64::from(*value), title));
        widgets::automation_id(&slider, title);
        widgets::focus_ring(ui, &slider, slider.rect.expand(3.0), 9.0);
    });
}

enum Edit {
    Swap(usize, usize),
    Remove(usize),
    Add(Pick),
}

/// The chosen readings in their order, then all others there are.
fn readings(ui: &mut Ui, prefs: &mut Preferences, sample: &Sample, panel: &mut Panel) {
    ui.add_space(8.0);
    widgets::card_header(ui, tr("Readings"), |ui| {
        let modes = [(false, tr("Window")), (true, tr("Overlay"))];
        widgets::segmented(ui, "readings-of", &mut panel.overlay, &modes);
    });
    let overlay = panel.overlay;
    let chosen = prefs.picks(overlay).is_some();
    let picks = match prefs.picks(overlay) {
        Some(picks) => picks.clone(),
        None => automatic(&sample.readings, overlay),
    };
    let mut edit = None;
    if chosen {
        if widgets::button(ui, Tone::Ghost, Some(Icon::Undo), tr("Choose for me")).clicked() {
            *prefs.picks_mut(overlay) = None;
            return;
        }
    } else {
        widgets::wrapped(ui, tr("Chosen for you until you change them."), muted);
    }
    if !picks.is_empty() {
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            for (at, pick) in picks.iter().enumerate() {
                let live = sample.readings.iter().find(|r| r.id == pick.id);
                let name = display_name(&pick.id, live.map_or(&pick.label, |r| &r.label));
                ui.push_id(&pick.id, |ui| {
                    row(ui, name, &pick.source, live.is_some(), |ui| {
                        if act(ui, Mark::Remove, tr("Hide"), name, true) {
                            edit = Some(Edit::Remove(at));
                        }
                        let last = at + 1 == picks.len();
                        if act(ui, Mark::Down, tr("Move down"), name, !last) {
                            edit = Some(Edit::Swap(at, at + 1));
                        }
                        if act(ui, Mark::Up, tr("Move up"), name, at > 0) {
                            edit = Some(Edit::Swap(at - 1, at));
                        }
                    });
                });
            }
        });
    }

    let others: Vec<_> = sample
        .readings
        .iter()
        .filter(|reading| picks.iter().all(|pick| pick.id != reading.id))
        .collect();
    if !others.is_empty() {
        let field = ui.add(
            TextEdit::singleline(&mut panel.search)
                .hint_text(RichText::new(tr("Find a reading to add")).color(TEXT_FAINT))
                .margin(Margin::symmetric(10, 7))
                .desired_width(f32::INFINITY)
                .char_limit(60),
        );
        widgets::automation_id_as(&field, "find-reading", tr("Find a reading to add"));
        let wanted = panel.search.trim().to_lowercase();
        let found: Vec<_> = others
            .into_iter()
            .filter(|r| {
                format!("{} {}", display_name(&r.id, &r.label), r.source)
                    .to_lowercase()
                    .contains(&wanted)
            })
            .collect();
        if found.is_empty() {
            widgets::wrapped(ui, tr("No reading has that name."), muted);
        } else {
            widgets::list_card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 0.0;
                for (at, reading) in found.into_iter().enumerate() {
                    ui.push_id(("add", at, &reading.id), |ui| {
                        let name = display_name(&reading.id, &reading.label);
                        row(ui, name, reading.source, true, |ui| {
                            if act(ui, Mark::Add, tr("Show"), name, true) {
                                edit = Some(Edit::Add(pick(reading)));
                            }
                        });
                    });
                }
            });
        }
    }

    if let Some(edit) = edit {
        let mut picks = picks;
        match edit {
            Edit::Swap(a, b) => picks.swap(a, b),
            Edit::Remove(at) => drop(picks.remove(at)),
            Edit::Add(pick) => picks.push(pick),
        }
        *prefs.picks_mut(overlay) = Some(picks);
    }
}

fn row(ui: &mut Ui, name: &str, source: &str, here: bool, buttons: impl FnOnce(&mut Ui)) {
    let size = vec2(ui.available_width(), 38.0);
    let ends = Layout::right_to_left(Align::Center);
    ui.allocate_ui_with_layout(size, ends, |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        buttons(ui);
        ui.add_space(6.0);
        ui.label(faint(source));
        ui.add_space(6.0);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let color = if here { TEXT } else { TEXT_FAINT };
            widgets::truncated(ui, name, |name| strong(name).color(color));
        });
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Up,
    Down,
    Add,
    Remove,
}

/// A small button for the reading `name`. A screen reader says which one.
fn act(ui: &mut Ui, mark: Mark, label: &str, name: &str, enabled: bool) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(26.0, 30.0), sense);
    let said = format!("{label}: {name}");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, &said));
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 7.0, SURFACE_RAISED);
    }
    let color: Color32 = match (enabled, response.hovered()) {
        (false, _) => BORDER_STRONG,
        (true, false) => TEXT_MUTED,
        (true, true) => TEXT,
    };
    let lines: &[[(f32, f32); 3]] = match mark {
        Mark::Up => &[[(-4.0, 2.0), (0.0, -2.0), (4.0, 2.0)]],
        Mark::Down => &[[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]],
        Mark::Add => &[
            [(-4.5, 0.0), (0.0, 0.0), (4.5, 0.0)],
            [(0.0, -4.5), (0.0, 0.0), (0.0, 4.5)],
        ],
        Mark::Remove => &[
            [(-3.5, -3.5), (0.0, 0.0), (3.5, 3.5)],
            [(3.5, -3.5), (0.0, 0.0), (-3.5, 3.5)],
        ],
    };
    for line in lines {
        let points = line.map(|(x, y)| rect.center() + vec2(x, y)).to_vec();
        ui.painter()
            .add(egui::Shape::line(points, Stroke::new(1.45, color)));
    }
    widgets::focus_ring(ui, &response, rect, 7.0);
    let clicked = response.clicked();
    if enabled {
        response
            .on_hover_text(label)
            .on_hover_cursor(egui::CursorIcon::PointingHand);
    }
    clicked
}
