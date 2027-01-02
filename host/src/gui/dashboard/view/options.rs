//! What there is to choose: where readings come from, which are shown and in
//! what order, and how they look.

use std::ops::RangeInclusive;

use eframe::egui::{
    self, vec2, Align, Color32, Context, Layout, Margin, RichText, Sense, Stroke, TextEdit, Ui,
    WidgetInfo, WidgetType,
};

use super::super::super::{
    icons::{self, Icon},
    theme::*,
    widgets::{self, Tone},
};
use super::super::position::Position;
use super::style::{Color, Limit, Preset, Statistic};
use super::{
    display_name, pick, seconds, Pick, Preferences, Reading, Sample, Temperature, OPACITY,
};
use crate::i18n::{tr, trf};

/// Which options are open. The parent starts a new [`super::View`] when the
/// sources change, which must not close them, so egui keeps it.
#[derive(Clone, Default)]
pub(super) struct Panel {
    pub open: bool,
    /// Whose readings are being chosen: the overlay's, or the window's.
    pub overlay: bool,
    search: String,
    editing: Option<String>,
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

pub(super) fn show(
    ui: &mut Ui,
    prefs: &mut Preferences,
    sample: &Sample,
    panel: &mut Panel,
    beside: bool,
) {
    widgets::card_header(ui, tr("Readings"), |ui| {
        let modes = [(false, tr("Window")), (true, tr("Overlay"))];
        widgets::segmented(ui, "readings-of", &mut panel.overlay, &modes);
    });
    if panel.overlay {
        overlay_controls(ui, prefs, panel);
    } else {
        widgets::group(ui, tr("Sources"), |ui| sources(ui, prefs));
    }
    readings(ui, prefs, sample, panel);
    if panel.overlay {
        widgets::group(ui, tr("Sources"), |ui| sources(ui, prefs));
    }
    ui.add_space(8.0);
    widgets::group(ui, tr("Trends"), |ui| {
        if !panel.overlay {
            let title = tr("Show graphs");
            widgets::setting_row(ui, title, "", widgets::SWITCH.x, |ui| {
                let old = prefs.graphs;
                if widgets::toggle(ui, &mut prefs.graphs, title).changed() {
                    prefs.style.graphs.get_or_insert(old);
                    for layout in &mut prefs.other_presets {
                        layout.style.graphs.get_or_insert(old);
                    }
                }
            });
            widgets::rule(ui);
        }
        let title = tr("Time shown");
        choice(ui, title, &mut prefs.minutes, &[1, 5], |minutes| {
            trf("{number} min", &[("number", &minutes.to_string())])
        });
        widgets::rule(ui);
        choice(
            ui,
            tr("Temperature unit"),
            &mut prefs.temperature,
            &[
                Temperature::Automatic,
                Temperature::Celsius,
                Temperature::Fahrenheit,
            ],
            |unit| {
                match unit {
                    Temperature::Automatic => tr("Automatic"),
                    Temperature::Celsius => "°C",
                    Temperature::Fahrenheit => "°F",
                }
                .to_owned()
            },
        );
        widgets::rule(ui);
        let rates = [500, 1000, 2000, 5000];
        choice(ui, tr("Read every"), &mut prefs.interval_ms, &rates, |ms| {
            seconds(ms as f32 / 1000.0)
        });
    });
    ui.add_space(8.0);
    if !panel.overlay || !beside {
        overlay_window(ui, prefs);
    }
    ui.add_space(14.0);
    let again = if panel.overlay {
        tr("Reset this preset")
    } else {
        tr("Reset the dashboard")
    };
    if widgets::button(ui, Tone::Secondary, Some(Icon::Undo), again).clicked() {
        if panel.overlay {
            prefs.reset_preset();
        } else {
            prefs.reset();
        }
        panel.search.clear();
        panel.editing = None;
    }
    widgets::wrapped(ui, tr("Your sources stay as they are."), faint);
}

pub(super) fn overlay_window(ui: &mut Ui, prefs: &mut Preferences) {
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
        choice(
            ui,
            tr("Placement"),
            &mut prefs.position,
            &Position::ALL,
            |p| p.name().to_owned(),
        );
        widgets::rule(ui);
        // In steps: a slider would move from under the pointer as it scales.
        let scales = [0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
        choice(ui, tr("Overlay size"), &mut prefs.scale, &scales, percent);
        widgets::rule(ui);
        slider(ui, tr("Opacity"), &mut prefs.opacity, OPACITY);
    });
}

fn overlay_controls(ui: &mut Ui, prefs: &mut Preferences, panel: &mut Panel) {
    widgets::group(ui, tr("Overlay options"), |ui| {
        let mut preset = prefs.style.preset;
        choice(ui, tr("Preset"), &mut preset, &Preset::ALL, |p| {
            p.name().to_owned()
        });
        if preset != prefs.style.preset {
            prefs.select_preset(preset);
            panel.search.clear();
            panel.editing = None;
        }
        widgets::rule(ui);
        let rows = tr("Compact rows");
        widgets::setting_row(ui, rows, "", widgets::SWITCH.x, |ui| {
            widgets::toggle(ui, &mut prefs.style.rows, rows);
        });
        widgets::rule(ui);
        let columns: &[u8] = if prefs.style.rows {
            &[0, 1, 2]
        } else {
            &[0, 1, 2, 3, 4]
        };
        if prefs.style.rows && prefs.style.columns > 2 {
            prefs.style.columns = 2;
        }
        choice(ui, tr("Columns"), &mut prefs.style.columns, columns, |c| {
            if c == 0 {
                tr("Automatic").to_owned()
            } else {
                c.to_string()
            }
        });
        widgets::rule(ui);
        let mut graphs = prefs.overlay_graphs();
        let title = tr("Show graphs");
        widgets::setting_row(ui, title, "", widgets::SWITCH.x, |ui| {
            if widgets::toggle(ui, &mut graphs, title).changed() {
                prefs.style.graphs = Some(graphs);
            }
        });
        widgets::rule(ui);
        choice(
            ui,
            tr("Value color"),
            &mut prefs.style.color,
            &Color::ALL,
            |c| c.name().to_owned(),
        );
    });
    if prefs.overlay_readings.is_none() {
        let hint = match prefs.style.preset {
            Preset::Gaming if !prefs.sources.rtss => {
                Some(tr("Turn on RTSS in Sources for game FPS and frame times."))
            }
            Preset::Streaming if !prefs.sources.stream => Some(tr(
                "Turn on EternalMonitor in Sources to see stream readings.",
            )),
            Preset::Thermals
                if !prefs.sources.hwinfo
                    && !(prefs.sources.native && prefs.sources.gpu_sensors) =>
            {
                Some(tr("Choose temperature, power or fan sensors in HWiNFO."))
            }
            _ => None,
        };
        if let Some(hint) = hint {
            widgets::wrapped(ui, hint, muted);
        }
    }
}

/// Only the overlay gets a nickname and a visual limit. Keep the original
/// reading and its units intact for the dashboard, sampling and history.
fn details(ui: &mut Ui, prefs: &mut Preferences, pick: &Pick, live: Option<&Reading>) {
    let default_graphs = prefs.overlay_graphs();
    let mut edit = prefs
        .style
        .details
        .get(&pick.id)
        .cloned()
        .unwrap_or_default();
    ui.add_space(6.0);
    let label = tr("Short name");
    let field = ui.add(
        TextEdit::singleline(&mut edit.alias)
            .hint_text(label)
            .margin(Margin::symmetric(8, 6))
            .desired_width(f32::INFINITY)
            .char_limit(32),
    );
    widgets::automation_id_as(&field, "overlay-alias", label);
    if field.changed() {
        draw_names(ui.ctx(), &[&edit.alias]);
    }
    choice(
        ui,
        tr("Value shown"),
        &mut edit.statistic,
        &Statistic::ALL,
        |s| s.name().to_owned(),
    );
    if edit.statistic != Statistic::Latest {
        widgets::wrapped(
            ui,
            &trf(
                "Last {number} min",
                &[("number", &prefs.minutes.to_string())],
            ),
            muted,
        );
    }
    choice(
        ui,
        tr("Decimal places"),
        &mut edit.decimals,
        &[None, Some(0), Some(1), Some(2), Some(3)],
        |d| d.map_or_else(|| tr("Automatic").to_owned(), |n| n.to_string()),
    );
    let colors = [
        None,
        Some(Color::White),
        Some(Color::Lime),
        Some(Color::Cyan),
        Some(Color::Amber),
    ];
    choice(ui, tr("Value color"), &mut edit.color, &colors, |c| {
        c.map_or_else(|| tr("Automatic"), Color::name).to_owned()
    });
    if default_graphs {
        let mut show = !edit.hide_graph;
        let graph = tr("Show graph");
        widgets::setting_row(ui, graph, "", widgets::SWITCH.x, |ui| {
            widgets::toggle(ui, &mut show, graph);
        });
        edit.hide_graph = !show;
    }
    let unit = live.map(|r| r.unit.as_str());
    // A threshold in a different unit is inactive. Leave the saved
    // choice intact if this is a temporary change at the provider.
    let mismatched = edit
        .limit
        .as_ref()
        .is_some_and(|limit| unit.is_some_and(|u| u != limit.unit));
    let mut mode = edit
        .limit
        .as_ref()
        .filter(|_| !mismatched)
        .map(|limit| limit.below);
    let before = mode;
    ui.add_enabled_ui(unit.is_some() || mode.is_some(), |ui| {
        choice(
            ui,
            tr("Highlight"),
            &mut mode,
            &[None, Some(false), Some(true)],
            |mode| {
                match mode {
                    None => tr("Off"),
                    Some(false) => tr("Greater than"),
                    Some(true) => tr("Less than"),
                }
                .to_owned()
            },
        );
    });
    if mode != before {
        edit.limit = mode.map(|below| {
            if let Some(old) = edit.limit.take().filter(|_| !mismatched) {
                Limit { below, ..old }
            } else {
                Limit::new(below, unit.unwrap_or_default())
            }
        });
    }
    if mismatched && mode.is_none() {
        widgets::wrapped(ui, tr("Unit changed. Set a new limit."), muted);
        if widgets::button(ui, Tone::Ghost, Some(Icon::Undo), tr("Reset")).clicked() {
            edit.limit = None;
        }
    } else if let Some(limit) = &mut edit.limit {
        let label = tr("Limit");
        widgets::setting_row(ui, label, "", 112.0, |ui| {
            let mut shown = prefs.temperature.display(&limit.unit, limit.value);
            let value = egui::DragValue::new(&mut shown)
                .speed(0.25)
                .range(-1e9..=1e9)
                .max_decimals(3)
                .suffix(format!(" {}", prefs.temperature.unit(&limit.unit)));
            let response = ui.add(value);
            if response.changed() {
                limit.value = prefs.temperature.to_source(&limit.unit, shown);
            }
            widgets::automation_id(&response, label);
        });
    }
    ui.add_space(6.0);
    if edit == Default::default() {
        prefs.style.details.remove(&pick.id);
    } else if prefs.style.details.get(&pick.id) != Some(&edit) {
        prefs.style.details.insert(pick.id.clone(), edit);
    }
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
    let gpu_sensors = &mut on.gpu_sensors;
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
        if name == "Windows" && *on {
            widgets::rule(ui);
            let title = tr("GPU sensors");
            let description = tr("Temperature, fan speed, power and memory clock when available.");
            widgets::setting_row(ui, title, description, widgets::SWITCH.x, |ui| {
                widgets::toggle(ui, gpu_sensors, title);
            });
        }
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
    let available = (ui.available_width() - 160.0).clamp(96.0, 180.0);
    let width = (widgets::text_width(ui, &shown, muted) + 42.0).clamp(96.0, available);
    widgets::setting_row(ui, title, "", width, |ui| {
        let combo = widgets::combo(title, &shown, width).show_ui(ui, |ui| {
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
    let overlay = panel.overlay;
    let chosen = prefs.picks(overlay).is_some();
    let picks = match prefs.picks(overlay) {
        Some(picks) => picks.clone(),
        None => prefs.suggested(sample, overlay),
    };
    let mut edit = None;
    if chosen {
        if widgets::button(ui, Tone::Ghost, Some(Icon::Undo), tr("Choose for me")).clicked() {
            *prefs.picks_mut(overlay) = None;
            panel.search.clear();
            panel.editing = None;
            return;
        }
    } else if overlay {
        widgets::wrapped(
            ui,
            tr("Each preset remembers which readings to show and where."),
            muted,
        );
    } else {
        widgets::wrapped(ui, tr("Chosen for you until you change them."), muted);
    }
    if !picks.is_empty() {
        widgets::list_card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            for (at, pick) in picks.iter().enumerate() {
                let live = sample.readings.iter().find(|r| r.id == pick.id);
                let name = &display_name(&pick.id, live.map_or(&pick.label, |r| &r.label));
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
                        if overlay && act(ui, Mark::Edit, tr("Edit reading"), name, true) {
                            panel.editing =
                                (panel.editing.as_ref() != Some(&pick.id)).then(|| pick.id.clone());
                        }
                    });
                    if overlay && panel.editing.as_ref() == Some(&pick.id) {
                        details(ui, prefs, pick, live);
                    }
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
                        let name = &display_name(&reading.id, &reading.label);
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
        let color = if here { TEXT } else { TEXT_FAINT };
        if let Some((metric, model)) = name.split_once(" · ").filter(|_| source == "Windows") {
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.add_space(2.0);
                widgets::truncated(ui, metric, |s| strong(s).color(color)).on_hover_text(name);
                widgets::truncated(ui, model, muted).on_hover_text(name);
            });
        } else {
            ui.label(faint(source));
            ui.add_space(6.0);
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                widgets::truncated(ui, name, |s| strong(s).color(color)).on_hover_text(name);
            });
        }
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Up,
    Edit,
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
        Mark::Edit => {
            icons::paint(
                ui.painter(),
                rect.shrink2(vec2(5.0, 7.0)),
                Icon::Pencil,
                color,
            );
            &[]
        }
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
