//! An in-place editor. Moving the preview never reconfigures a display.
//! Apply sends the preview to the display owner. Switching off fine
//! placement restores the simple layout on the live side.

use super::*;
use crate::arrangement::{Position, EDGES};
use crate::i18n::trf;
use widgets::Tone;

/// One edit belongs to one connected display and one desktop geometry.
pub(crate) struct Editor {
    device: u64,
    monitors: Vec<Screen>,
    original: Screen,
    original_side: Side,
    at: Position,
    drag: Option<(Position, Pos2, Option<Side>)>,
    snap: bool,
    reset: Option<Side>,
    expanded: bool,
    saved: Option<Placement>,
}

fn toggle(ui: &mut Ui, on: bool) -> bool {
    let text = tr("Fine placement");
    let switch = widgets::switch(ui, on, text);
    widgets::automation_id(&switch, text);
    let label = ui
        .add(egui::Label::new(strong(text)).sense(Sense::CLICK))
        .on_hover_cursor(CursorIcon::PointingHand);
    switch.clicked() || label.clicked()
}

/// Keep the switch on the live desk, within reach even in a short window.
pub(super) fn open(ui: &mut Ui, outer: Rect) -> bool {
    let rect = Rect::from_min_size(
        outer.left_bottom() + vec2(14.0, -39.0),
        vec2(outer.width() - 28.0, 32.0),
    );
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("open-fine")
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    toggle(&mut row, false)
}

fn edge(side: Side) -> &'static str {
    match side {
        Side::Left => tr("Left"),
        Side::Right => tr("Right"),
        Side::Above => tr("Above"),
        Side::Below => tr("Below"),
    }
}

fn monitor_name(index: usize) -> String {
    trf("Monitor {number}", &[("number", &(index + 1).to_string())])
}

impl Editor {
    pub(super) fn new(
        device: u64,
        layout: &FineLayout,
        saved: Option<Placement>,
        expanded: bool,
    ) -> Self {
        let at = match saved {
            Some(Placement::Fine(anchor)) => {
                layout.resolve(anchor).filter(|p| p.tablet == layout.tablet)
            }
            _ => None,
        }
        .unwrap_or_else(|| layout.current());
        Self {
            device,
            monitors: layout.monitors.clone(),
            original: layout.tablet,
            original_side: at.side,
            at,
            drag: None,
            snap: true,
            reset: None,
            expanded,
            saved,
        }
    }

    pub(super) fn still_valid(
        &self,
        device: u64,
        layout: &FineLayout,
        saved: Option<Placement>,
    ) -> bool {
        self.device == device
            && self.original == layout.tablet
            && self.monitors == layout.monitors
            && self.saved == saved
    }

    fn set(&mut self, at: Position) {
        self.at = at;
        self.reset = None;
    }

    fn move_along(&mut self, layout: &FineLayout, offset: i32) {
        if let Some(next) = layout.on(self.at.monitor, self.at.side, offset) {
            self.set(next);
        }
    }

    fn choose(&mut self, layout: &FineLayout, monitor: Screen, side: Side) {
        let middle = (side.length(monitor) - side.length(self.original)) / 2;
        if let Some(at) = layout.on(monitor, side, middle) {
            self.set(at);
        }
    }

    fn select_monitor(&mut self, layout: &FineLayout, monitor: Screen) {
        let choices = std::iter::once(self.at.side).chain(EDGES);
        if let Some(side) = choices
            .into_iter()
            .find(|&side| layout.on(monitor, side, 0).is_some())
        {
            self.choose(layout, monitor, side);
        }
    }

    fn pick_edge(&mut self, ui: &mut Ui, layout: &FineLayout) {
        ui.horizontal_wrapped(|ui| {
            let index = self
                .monitors
                .iter()
                .position(|&m| m == self.at.monitor)
                .unwrap_or(0);
            let title = monitor_name(index);
            let selected = format!(
                "{title}  ·  {} × {}",
                self.at.monitor.width, self.at.monitor.height
            );
            let combo = widgets::combo("fine-monitor", &selected, 218.0)
                .show_ui(ui, |ui| {
                    for (i, &m) in layout.monitors.iter().enumerate() {
                        let name = format!("{}  ·  {} × {}", monitor_name(i), m.width, m.height);
                        let available = EDGES.iter().any(|&edge| layout.on(m, edge, 0).is_some());
                        ui.add_enabled_ui(available, |ui| {
                            if ui.selectable_label(m == self.at.monitor, name).clicked()
                                && m != self.at.monitor
                            {
                                self.select_monitor(layout, m);
                            }
                        });
                    }
                })
                .response;
            widgets::name_combo(ui, &combo, &selected);
            for side in EDGES {
                let available = layout.on(self.at.monitor, side, 0).is_some();
                ui.add_enabled_ui(available, |ui| {
                    if widgets::chip(ui, self.at.side == side, edge(side)).clicked()
                        && self.at.side != side
                    {
                        self.choose(layout, self.at.monitor, side);
                    }
                });
            }
        });
    }

    fn offset(&mut self, ui: &mut Ui, layout: &FineLayout, units: &str) {
        let horizontal = self.at.side.horizontal();
        ui.horizontal_wrapped(|ui| {
            let title = if horizontal {
                tr("From left")
            } else {
                tr("From top")
            };
            let label = ui.label(muted(title));
            let mut value = self.at.offset();
            let numeric = ui
                .add_sized(
                    [96.0, 32.0],
                    egui::DragValue::new(&mut value)
                        .speed(1.0)
                        .suffix(format!(" {units}")),
                )
                .labelled_by(label.id);
            widgets::automation_id(&numeric, title);
            widgets::focus_ring(ui, &numeric, numeric.rect, 6.0);
            if numeric.changed() {
                self.move_along(layout, value);
            }
            let names = if horizontal {
                [tr("Left"), tr("Center"), tr("Right")]
            } else {
                [tr("Top"), tr("Center"), tr("Bottom")]
            };
            for (label, target) in names.into_iter().zip(self.at.alignments()) {
                let can = layout
                    .on(self.at.monitor, self.at.side, target)
                    .is_some_and(|p| p.offset() == target);
                ui.add_enabled_ui(can, |ui| {
                    if widgets::chip(ui, self.at.offset() == target, label).clicked() {
                        self.move_along(layout, target);
                    }
                });
            }
            ui.checkbox(&mut self.snap, tr("Snap to guides"));
        });
    }

    fn drag(&mut self, ui: &Ui, response: &Response, layout: &FineLayout, scale: f32) {
        if response.clicked() || response.drag_started() {
            response.request_focus();
        }
        if response.drag_started() {
            if let Some(start) = ui.input(|i| i.pointer.press_origin()) {
                self.drag = Some((self.at, start, self.reset));
            }
        }
        if let Some((old, start, reset)) = self.drag {
            if ui.input(|i| i.key_pressed(Key::Escape) || !i.focused) {
                self.at = old;
                self.reset = reset;
                self.drag = None;
                return;
            }
            if let Some(held) = response.interact_pointer_pos() {
                let delta = (held - start) / scale;
                let snap = if self.snap {
                    (5.0 / scale).round() as i32
                } else {
                    0
                };
                self.set(layout.nearest(
                    old.tablet.left + delta.x.round() as i32,
                    old.tablet.top + delta.y.round() as i32,
                    snap,
                    Some(self.at),
                ));
            }
            if response.drag_stopped() || !response.dragged() {
                self.drag = None;
            }
            ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        } else if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        if !response.has_focus() {
            return;
        }
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        let delta = ui.input_mut(|input| {
            let keys = if self.at.side.horizontal() {
                [Key::ArrowLeft, Key::ArrowRight]
            } else {
                [Key::ArrowUp, Key::ArrowDown]
            };
            let mut amount = 0;
            for (key, sign) in keys.into_iter().zip([-1, 1]) {
                if input.consume_key(egui::Modifiers::SHIFT, key) {
                    amount += sign * 10;
                } else if input.consume_key(egui::Modifiers::NONE, key) {
                    amount += sign;
                }
            }
            amount
        });
        if delta != 0 {
            self.set(layout.nudge(self.at, delta));
        }
    }

    fn diagram(&mut self, ui: &mut Ui, layout: &FineLayout, units: &str, height: f32) -> Rect {
        let width = ui.available_width();
        let (canvas, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let paint = ui.painter_at(canvas);
        paint.rect_filled(canvas, 10.0, Color32::from_rgb(11, 11, 13));
        for x in (12..width as i32).step_by(16) {
            for y in (12..height as i32).step_by(16) {
                paint.circle_filled(canvas.min + vec2(x as f32, y as f32), 0.85, BORDER_STRONG);
            }
        }
        // In the editor leave room for a tablet on every edge. In the small
        // diagram, fit the saved desk and make room only as the user drags
        // past its margins. Always measure the drag at the original scale.
        let bounds = around(&layout.monitors.iter().map(desktop).collect::<Vec<_>>());
        let original = if self.expanded {
            bounds.expand2(desktop(&layout.tablet).size())
        } else {
            bounds.union(desktop(&layout.tablet))
        };
        let space = canvas.shrink(11.0);
        let fit = |r: Rect| (space.width() / r.width()).min(space.height() / r.height());
        let scale = fit(original);
        let visible = Rect::from_center_size(original.center(), space.size() / scale);
        let projection = |ipad: Screen| {
            let preview = desktop(&ipad);
            let total = if visible.contains_rect(preview) {
                original
            } else {
                visible.union(preview)
            };
            let zoom = fit(total);
            move |screen: Screen| {
                let raw = desktop(&screen);
                Rect::from_center_size(
                    space.center() + (raw.center() - total.center()) * zoom,
                    raw.size() * zoom,
                )
            }
        };
        let id = ui.id().with("placement");
        let current = projection(self.at.tablet);
        let hit = current(self.at.tablet);
        let response = ui.interact(
            Rect::from_center_size(hit.center(), hit.size().max(Vec2::splat(24.0))),
            id,
            Sense::click_and_drag(),
        );
        let before = self.at;
        let dragging = self.drag.is_some();
        self.drag(ui, &response, layout, scale);
        let rect = projection(self.at.tablet);
        for (i, &monitor) in layout.monitors.iter().enumerate() {
            let screen = rect(monitor);
            let active = monitor == self.at.monitor;
            let name = monitor_name(i);
            let button = ui.interact(screen.shrink(1.0), id.with(monitor.id), Sense::click());
            button.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, true, active, &name)
            });
            if button.clicked() && !active {
                self.select_monitor(layout, monitor);
            }
            let screen = screen.shrink(1.0);
            let zoom = (screen.width().min(screen.height()) / 80.0).clamp(0.2, 1.0);
            paint_monitor(&paint, screen, zoom, false);
            if active || button.hovered() {
                paint.rect_stroke(
                    screen,
                    5.0,
                    Stroke::new(1.5, if active { TEXT } else { TEXT_MUTED }),
                    StrokeKind::Inside,
                );
            }
            if screen.width().min(screen.height()) > 18.0 {
                paint.circle_filled(screen.center(), 10.0, Color32::from_black_alpha(216));
                paint.text(
                    screen.center(),
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    FontId::new(12.0, semibold()),
                    TEXT,
                );
            }
            widgets::focus_ring(ui, &button, screen, 6.0);
        }
        if response.clicked()
            || self.drag.is_none()
                && (before != self.at || dragging)
                && !ui.input(|i| i.key_pressed(Key::Escape) || !i.focused)
        {
            self.expanded = true;
            ui.ctx().request_repaint();
        }
        let tablet = rect(self.at.tablet);
        let inside = tablet.shrink(2.0);
        paint.rect(
            inside,
            6.0,
            tint(ACCENT),
            Stroke::new(1.5, ACCENT),
            StrokeKind::Inside,
        );
        if inside.width() > 32.0 && inside.height() > 18.0 {
            let size = (inside.height() * 0.38).clamp(12.0, 24.0);
            icons::paint(
                &paint,
                Rect::from_center_size(inside.center(), Vec2::splat(size)),
                Icon::Tablet,
                ACCENT,
            );
        }
        widgets::focus_ring(ui, &response, tablet.expand(2.0), 6.0);
        let monitor = rect(self.at.monitor);
        if self.snap && self.drag.is_some() {
            let positions = self.at.alignments();
            if let Some(index) = positions
                .iter()
                .position(|&value| value == self.at.offset())
            {
                let axis = [0.0, 0.5, 1.0][index];
                let both = monitor.union(tablet).expand(7.0);
                let guide = if self.at.side.horizontal() {
                    let x = monitor.lerp_inside(vec2(axis, 0.0)).x;
                    [pos2(x, both.top()), pos2(x, both.bottom())]
                } else {
                    let y = monitor.lerp_inside(vec2(0.0, axis)).y;
                    [pos2(both.left(), y), pos2(both.right(), y)]
                };
                paint.extend(Shape::dashed_line(&guide, Stroke::new(1.5, TEXT), 4.0, 4.0));
            }
        }
        let at = match self.at.side {
            Side::Above => monitor.top(),
            Side::Below => monitor.bottom(),
            Side::Right => monitor.right(),
            Side::Left => monitor.left(),
        };
        let crossing = if self.at.side.horizontal() {
            [
                pos2(monitor.left().max(tablet.left()), at),
                pos2(monitor.right().min(tablet.right()), at),
            ]
        } else {
            [
                pos2(at, monitor.top().max(tablet.top())),
                pos2(at, monitor.bottom().min(tablet.bottom())),
            ]
        };
        paint.line_segment(crossing, Stroke::new(3.0, ACCENT));
        for p in crossing {
            paint.circle_filled(p, 4.0, ACCENT);
            paint.circle_filled(p, 1.5, ON_ACCENT);
        }
        let label = tr("Where your iPad sits. Use the arrow keys.");
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, label));
        widgets::automation_id(&response, label);
        let value = format!(
            "{} · {} · {} {units}",
            monitor_name(
                layout
                    .monitors
                    .iter()
                    .position(|m| *m == self.at.monitor)
                    .unwrap_or(0)
            ),
            edge(self.at.side),
            self.at.offset()
        );
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_value(value));
        tablet
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        desk: &Desk<'_>,
        layout: &FineLayout,
        scale: f32,
    ) -> (Shown, bool) {
        let mut close = false;
        let mut put = None;
        let units = desk.platform.says("px", "pt");
        let dragging = self.drag.is_some();
        let frame = egui::Frame::new()
            .fill(SURFACE)
            .inner_margin(14)
            .corner_radius(16)
            .stroke(Stroke::new(1.0, BORDER));
        let body = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(7.0, 8.0);
            let (header, _) =
                ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
            let status = status(
                ui,
                ui.painter(),
                desk,
                header.left_center() + vec2(4.0, 0.0),
            );
            let expanded = self.expanded;
            let compact = ((CANVAS.y + 2.0) * scale - 100.0).max(100.0);
            let height = if expanded {
                (ui.available_width() * 0.34).clamp(190.0, 306.0)
            } else {
                compact
            };
            let tablet = self.diagram(ui, layout, units, height);
            ui.horizontal_wrapped(|ui| {
                if toggle(ui, true) {
                    if matches!(self.saved, Some(Placement::Fine(_))) {
                        put = Some(Placement::Reset(self.original_side));
                    }
                    close = true;
                }
                if !expanded
                    && widgets::button(ui, Tone::Ghost, Some(Icon::Pencil), tr("Adjust position"))
                        .clicked()
                {
                    self.expanded = true;
                    ui.ctx().request_repaint();
                }
                let span = format!("{} {units}", self.at.crossing());
                ui.label(muted(trf("Pointer crossing · {span}", &[("span", &span)])));
            });
            if !expanded {
                return (status, tablet);
            }
            ui.label(muted(tr(
                "Drag to an edge. Use arrow keys for 1 unit or Shift + arrow for 10.",
            )));
            self.pick_edge(ui, layout);
            self.offset(ui, layout, units);
            widgets::rule(ui);
            ui.horizontal_wrapped(|ui| {
                if widgets::button(ui, Tone::Ghost, Some(Icon::Undo), tr("Reset")).clicked() {
                    let side = self.at.side;
                    if let Some((x, y)) = crate::arrangement::spot(desk.screens, side) {
                        self.at = layout.nearest(x, y, 0, None);
                        self.reset = Some(side);
                    }
                }
                if widgets::button(ui, Tone::Secondary, None, tr("Cancel")).clicked() {
                    close = true;
                }
                if widgets::button(ui, Tone::Primary, Some(Icon::Check), tr("Apply")).clicked() {
                    put = Some(if let Some(side) = self.reset {
                        Placement::Reset(side)
                    } else {
                        self.at.placement()
                    });
                    close = true;
                }
            });
            (status, tablet)
        });
        if !dragging
            && !egui::Popup::is_any_open(ui.ctx())
            && !ui.ctx().text_edit_focused()
            && ui.input(|i| i.key_pressed(Key::Escape))
        {
            close = true;
        }
        let (status, ipad) = body.inner;
        (
            Shown {
                outer: body.response.rect,
                ipad,
                status,
                put,
                rename: None,
                picked: None,
            },
            close,
        )
    }
}
