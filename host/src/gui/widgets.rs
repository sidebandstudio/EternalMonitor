//! Components for the host window. Every interactive piece reports a role
//! and label through AccessKit, so UI Automation and the snapshot harness
//! address them by their visible text. Whatever shows translated text also
//! carries its English text as its AutomationId ([`automation_id`]), the
//! same in every language.

use eframe::egui::{
    self, pos2, text::LayoutJob, vec2, Align, Color32, CursorIcon, FontFamily, FontId,
    FontSelection, Frame, Label, Layout, Margin, Mesh, Pos2, Rect, Response, RichText, Sense,
    Shape, Stroke, StrokeKind, TextFormat, TextWrapMode, Ui, WidgetInfo, WidgetText, WidgetType,
};

use crate::i18n::{self, tr};

use super::icons::{self, Icon};
use super::theme::*;

pub const GAP: f32 = 16.0;
const BUTTON_HEIGHT: f32 = 34.0;

// ── Motion ──────────────────────────────────────────────────────────────────

/// 0 → 1 over `seconds` from the frame something first shows (or shows again
/// after a frame away), eased out. Pages and notices fade and settle in with
/// it. Nothing repaints once it reaches 1.
pub fn appear(ui: &Ui, id: egui::Id, seconds: f32) -> f32 {
    let ctx = ui.ctx();
    let seconds = moving(ctx, seconds);
    let frame = ctx.cumulative_frame_nr();
    let last_shown = ctx.data_mut(|d| d.get_temp::<u64>(id));
    ctx.data_mut(|d| d.insert_temp(id, frame));
    if last_shown.is_none_or(|shown| shown + 1 < frame) {
        // Start from invisible; a new id would otherwise snap to 1.
        ctx.animate_bool_with_time(id, false, 0.0);
    }
    ctx.animate_bool_with_time_and_easing(id, true, seconds, egui::emath::easing::cubic_out)
}

fn still_id() -> egui::Id {
    egui::Id::new("reduced-motion")
}

/// Windows' "Animation effects" is off: things go where they go at once.
pub fn set_reduced_motion(ctx: &egui::Context, reduced: bool) {
    ctx.data_mut(|data| data.insert_temp(still_id(), reduced));
}

fn reduced_motion(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp(still_id())).unwrap_or(false)
}

/// How long a movement of `seconds` takes: no time with reduced motion.
pub fn moving(ctx: &egui::Context, seconds: f32) -> f32 {
    if reduced_motion(ctx) {
        0.0
    } else {
        seconds
    }
}

/// A turning ring: something is on its way. With reduced motion it stands.
pub fn spinner(ui: &mut Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let radius = size / 2.0 - 1.0;
    let painter = ui.painter();
    painter.circle_stroke(rect.center(), radius, Stroke::new(2.0, BORDER_STRONG));
    let turn = if reduced_motion(ui.ctx()) {
        0.0
    } else {
        ui.ctx().request_repaint();
        (ui.input(|input| input.time) / 0.8).fract() as f32
    };
    let points = (0..=16)
        .map(|step| {
            let angle = (turn + step as f32 / 16.0 * 0.27) * std::f32::consts::TAU;
            rect.center() + vec2(angle.cos(), angle.sin()) * radius
        })
        .collect();
    painter.add(Shape::line(points, Stroke::new(2.0, ACCENT)));
}

// ── Containers ──────────────────────────────────────────────────────────────

pub fn card() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12.0)
        .inner_margin(Margin::same(20))
}

/// How far a list card's rows are from its edges.
pub const ROW_INSET: i8 = 16;

/// Card of rows that carry their own vertical padding, with [`rule`]s
/// between them.
pub fn list_card() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(ROW_INSET, 0))
}

fn group_heading(title: String) -> RichText {
    RichText::new(title)
        .family(semibold())
        .size(14.0)
        .color(TEXT)
}

/// How far under its top the card of a [`group`] begins.
pub fn heading_height(ui: &Ui) -> f32 {
    let line = wrapped_galley(ui, "", f32::INFINITY, group_heading)
        .size()
        .y;
    8.0 + line + ui.spacing().item_spacing.y - 3.0
}

/// A heading and the [`list_card`] under it.
pub fn group(ui: &mut Ui, title: &str, rows: impl FnOnce(&mut Ui)) {
    ui.add_space(8.0);
    let heading = ui.label(group_heading(title.to_owned()));
    automation_id(&heading, title);
    ui.add_space(-3.0);
    list_card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        rows(ui);
    });
}

/// Parts of a page under each other, and in two columns where one would be
/// stretched. `columns` says for each part which one it is in, 0 or 1.
pub fn in_columns<const N: usize>(
    ui: &mut Ui,
    columns: [usize; N],
    part: impl FnMut(&mut Ui, usize),
) {
    columns_apart(ui, COLUMNS_APART, columns, part);
}

/// [`in_columns`] for the rows of one [`list_card`], with a line between the
/// two.
pub fn in_card_columns<const N: usize>(
    ui: &mut Ui,
    columns: [usize; N],
    part: impl FnMut(&mut Ui, usize),
) {
    if let Some(both) = columns_apart(ui, 2.0 * f32::from(ROW_INSET), columns, part) {
        let line = Stroke::new(1.0, BORDER);
        ui.painter().vline(both.center().x, both.y_range(), line);
    }
}

/// Whether [`in_columns`] has room for two.
pub fn has_two_columns(ui: &Ui) -> bool {
    ui.available_width() >= 2.0 * LEAST_COLUMN + COLUMNS_APART
}

/// Where both are, if there are two.
fn columns_apart<const N: usize>(
    ui: &mut Ui,
    apart: f32,
    columns: [usize; N],
    mut part: impl FnMut(&mut Ui, usize),
) -> Option<Rect> {
    // The same in both, so nothing in a part starts anew when they change.
    let id = |ui: &Ui, n: usize| egui::UiBuilder::new().id(ui.id().with(("part", n)));
    if !has_two_columns(ui) {
        for n in 0..N {
            let id = id(ui, n);
            ui.scope_builder(id, |ui| part(ui, n));
        }
        return None;
    }
    let room = ui.available_rect_before_wrap();
    let width = (room.width() - apart) / 2.0;
    let mut below = [room.top(); 2];
    let space = ui.spacing().item_spacing.y;
    for (n, column) in columns.into_iter().enumerate() {
        let left = room.left() + column as f32 * (width + apart);
        let place =
            Rect::from_min_max(pos2(left, below[column]), pos2(left + width, room.bottom()));
        let mut inside = ui.new_child(id(ui, n).max_rect(place));
        part(&mut inside, n);
        below[column] = inside.min_rect().bottom() + space;
    }
    let bottom = below[0].max(below[1]) - space;
    let both = room.with_max_y(bottom);
    ui.advance_cursor_after_rect(both);
    Some(both)
}

/// The line between two rows of a [`list_card`], from edge to edge.
pub fn rule(ui: &mut Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range().expand(f32::from(ROW_INSET)),
        rect.center().y,
        Stroke::new(1.0, BORDER),
    );
}

/// A line of a row that needs saying in `color`, under its text.
pub fn row_note(ui: &mut Ui, text: &str, color: Color32) {
    wrapped(ui, text, |text| {
        RichText::new(text).size(SMALL).color(color)
    });
    ui.add_space(11.0);
}

/// The least a column of settings gets.
const LEAST_COLUMN: f32 = 480.0;
/// Between two of them.
const COLUMNS_APART: f32 = 24.0;

/// The row that shows and hides the [`fold`] under it. A screen reader says
/// which it is.
pub fn fold_row(ui: &mut Ui, title: &str, description: &str, open: bool) -> Response {
    let top = ui.cursor().top();
    let chevron = ui
        .scope(|ui| {
            let mut chevron = Rect::NOTHING;
            setting_row(ui, title, description, 16.0, |ui| {
                chevron = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover()).0;
            });
            chevron
        })
        .inner;
    let rect = Rect::from_x_y_ranges(
        ui.max_rect().x_range().expand(f32::from(ROW_INSET)),
        top..=ui.cursor().top(),
    );
    let response = ui.interact(rect, ui.id().with(("fold", title)), Sense::click());
    let color = fold_state(ui, &response, title, open);
    fold_arrow(ui, &response, chevron.center(), color, open);
    focus_ring(ui, &response, rect.shrink(4.0), 9.0);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// A [`fold_row`] in the middle of other text: the words, and the arrow right
/// behind them.
pub fn fold_line(ui: &mut Ui, title: &str, family: FontFamily, open: bool) -> Response {
    let galley = ui
        .painter()
        .layout_no_wrap(title.to_owned(), FontId::new(BODY, family), TEXT);
    let size = galley.size() + vec2(20.0, 0.0);
    let (line, _) = ui.allocate_exact_size(size, Sense::hover());
    // As high as the gaps around it allow.
    let rect = line.expand2(vec2(4.0, 4.0));
    let response = ui.interact(rect, ui.id().with(("fold", title)), Sense::click());
    let color = fold_state(ui, &response, title, open);
    ui.painter().galley(line.min, galley, TEXT);
    let arrow = pos2(line.right() - 7.0, line.center().y + 0.5);
    fold_arrow(ui, &response, arrow, color, open);
    focus_ring(ui, &response, rect.shrink2(vec2(0.0, 2.0)), 5.0);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Tells a screen reader what opens there and whether it is open. Returns the
/// arrow's colour, brighter under the mouse.
fn fold_state(ui: &Ui, response: &Response, title: &str, open: bool) -> Color32 {
    response.widget_info(|| WidgetInfo::labeled(WidgetType::CollapsingHeader, true, title));
    automation_id(response, title);
    // Not `set_expanded`: accesskit has no expand and collapse for Windows, and
    // takes the click away from a control that has it. Narrator could read
    // the row but not open it.
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_toggled(open.into()));
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    TEXT_MUTED.lerp_to_gamma(TEXT, hover)
}

fn fold_arrow(ui: &Ui, response: &Response, center: Pos2, color: Color32, open: bool) {
    let turn =
        ui.ctx()
            .animate_bool_with_time(response.id.with("chevron"), open, moving(ui.ctx(), 0.14));
    let (sin, cos) = (turn * std::f32::consts::PI).sin_cos();
    let points = [(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]
        .map(|(x, y)| center + vec2(x * cos - y * sin, x * sin + y * cos));
    ui.painter()
        .add(Shape::line(points.to_vec(), Stroke::new(1.45, color)));
}

/// What opens downwards under a [`fold_row`] and closes again. Only what is
/// under it moves, and a click while it moves turns it around from where it
/// is.
pub fn fold(ui: &mut Ui, id: &str, open: bool, content: impl FnOnce(&mut Ui)) {
    let id = ui.id().with(id);
    let shown = glide(ui, id.with("shown"), open, 0.18);
    if shown == 0.0 && !open {
        return;
    }
    // Its height as last drawn. The first time, one frame to measure it.
    let full = ui.data(|data| data.get_temp::<f32>(id));
    let height = match full {
        Some(full) => full * shown,
        None if shown < 1.0 => {
            ui.ctx().request_repaint();
            0.0
        }
        None => f32::INFINITY,
    };
    let top = ui.available_rect_before_wrap();
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(top).layout(*ui.layout()));
    if shown < 1.0 {
        let mut clip = ui.clip_rect();
        clip.max.y = clip.max.y.min(top.top() + height);
        inner.set_clip_rect(clip);
        inner.set_opacity(shown);
    }
    content(&mut inner);
    let drawn = inner.min_rect().height();
    ui.data_mut(|data| data.insert_temp(id, drawn));
    ui.advance_cursor_after_rect(Rect::from_min_size(
        top.min,
        vec2(inner.min_rect().width(), drawn.min(height)),
    ));
}

/// 1 for `on` and 0 for off, and in between for `seconds` after it changes:
/// quick at first, and from wherever it is when it changes on the way.
fn glide(ui: &Ui, id: egui::Id, on: bool, seconds: f32) -> f32 {
    #[derive(Clone, Copy)]
    struct Way {
        on: bool,
        from: f32,
        since: f64,
    }
    let now = ui.input(|input| input.time);
    let there = f32::from(u8::from(on));
    let seconds = moving(ui.ctx(), seconds);
    let at = |way: Way| {
        let part = (now - way.since) as f32 / seconds;
        if seconds == 0.0 || part >= 1.0 {
            f32::from(u8::from(way.on))
        } else {
            egui::lerp(
                way.from..=f32::from(u8::from(way.on)),
                egui::emath::easing::cubic_out(part),
            )
        }
    };
    let mut way = ui.data(|data| data.get_temp(id)).unwrap_or(Way {
        on,
        from: there,
        since: now,
    });
    if way.on != on {
        way = Way {
            on,
            from: at(way),
            since: now,
        };
    }
    ui.data_mut(|data| data.insert_temp(id, way));
    let value = at(way);
    if value != there {
        ui.ctx().request_repaint();
    }
    value
}

/// Title on the left, optional controls on the right, on one 34-point row.
pub fn card_header(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, BUTTON_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            let response = ui.label(heading(title));
            automation_id(&response, title);
            ui.with_layout(Layout::right_to_left(Align::Center), right);
        },
    );
}

pub fn divider(ui: &mut Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(1.0, BORDER));
}

/// Wrapped text that fills the available width.
pub fn paragraph(ui: &mut Ui, text: RichText) -> Response {
    ui.add(Label::new(text).wrap())
}

/// Gives a widget that shows `shown`, a translation, its English text as
/// its AutomationId (AccessKit `author_id`), and as its name the text in
/// reading order: Arabic is drawn reordered (see `i18n::bidi`), a screen
/// reader needs it as written. Call it after egui has described the widget
/// (`Response::widget_info`, or adding an egui widget), which would replace
/// the name again. Never for a text field: what someone typed is theirs.
pub fn automation_id(response: &Response, shown: &str) {
    if let Some(names) = i18n::automation(shown) {
        set_automation(response, &names.id, &names.name);
    }
}

/// The node's AutomationId `id`, and `name` where egui put its text: a
/// label's or a combo box's value, any other widget's label.
fn set_automation(response: &Response, id: &str, name: &str) {
    use egui::accesskit::Role;
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_author_id(id);
        match node.role() {
            Role::Label | Role::ComboBox => node.set_value(name),
            _ => node.set_label(name),
        }
    });
}

/// `shown` in `style`, wrapped to the available width. Arabic is broken into
/// lines in reading order before each line is reordered for drawing (see
/// `i18n::bidi`); egui would otherwise wrap the reordered text.
pub fn wrapped(ui: &mut Ui, shown: &str, style: impl Fn(String) -> RichText) -> Response {
    let label = match right_to_left_lines(ui, shown, ui.available_width(), &style) {
        Some(lines) => Label::new(style(lines)).extend(),
        None => Label::new(style(shown.to_string())).wrap(),
    };
    let response = ui.add(label);
    automation_id(&response, shown);
    response
}

/// Tells a screen reader that `ui`, inside a modal, is the dialog `title`.
pub fn dialog(ui: &Ui, title: &str) {
    // Screen readers put right-to-left text in order themselves.
    let title = i18n::logical(title).unwrap_or(title);
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(egui::accesskit::Role::Dialog);
        node.set_label(title);
    });
}

/// How wide `shown` is on one line.
pub fn text_width(ui: &Ui, shown: &str, style: impl Fn(String) -> RichText) -> f32 {
    WidgetText::from(style(shown.to_string()))
        .into_galley(
            ui,
            Some(TextWrapMode::Extend),
            f32::INFINITY,
            FontSelection::Default,
        )
        .size()
        .x
}

/// [`wrapped`] text laid out `width` wide, to paint.
pub fn wrapped_galley(
    ui: &Ui,
    shown: &str,
    width: f32,
    style: impl Fn(String) -> RichText,
) -> std::sync::Arc<egui::Galley> {
    let (text, wrap) = match right_to_left_lines(ui, shown, width, &style) {
        Some(lines) => (lines, TextWrapMode::Extend),
        None => (shown.to_string(), TextWrapMode::Wrap),
    };
    WidgetText::from(style(text)).into_galley(ui, Some(wrap), width, FontSelection::Default)
}

/// `shown` broken into lines for `width` when it is drawn reordered.
fn right_to_left_lines(
    ui: &Ui,
    shown: &str,
    width: f32,
    style: &impl Fn(String) -> RichText,
) -> Option<String> {
    let logical = i18n::reading_order(shown)?;
    Some(i18n::bidi::wrap(&logical, width - 1.0, |line| {
        WidgetText::from(style(line.to_string()))
            .into_galley(
                ui,
                Some(TextWrapMode::Extend),
                f32::INFINITY,
                FontSelection::Default,
            )
            .size()
            .x
    }))
}

/// `shown` in `style` on one line, cut short with "…" where it does not fit.
/// Arabic is cut at the end of its sentence before it is reordered (see
/// [`fit_line`]); egui would cut the drawn right end, its start.
pub fn truncated(ui: &mut Ui, shown: &str, style: impl Fn(String) -> RichText) -> Response {
    let text = fit_line(ui, shown, ui.available_width() - 1.0, &style);
    let response = ui.add(Label::new(style(text)).truncate());
    automation_id(&response, shown);
    response
}

/// Whether the person has this window in front. A test's window doesn't say.
pub fn in_front(ui: &Ui) -> bool {
    ui.input(|input| input.viewport().focused != Some(false))
}

/// `shown` cut to `width` at the end of its sentence where it holds
/// right-to-left text drawn reordered: a translation, or a status line of
/// parts joined with " · " left to right, which keeps the parts that fit and
/// cuts the first that does not. Other text is left for egui to cut.
pub(super) fn fit_line(
    ui: &Ui,
    shown: &str,
    width: f32,
    style: &impl Fn(String) -> RichText,
) -> String {
    let measure = |text: &str| {
        WidgetText::from(style(text.to_string()))
            .into_galley(
                ui,
                Some(TextWrapMode::Extend),
                f32::INFINITY,
                FontSelection::Default,
            )
            .size()
            .x
    };
    if !i18n::is_rtl() || measure(shown) <= width {
        return shown.to_string();
    }
    if let Some(logical) = i18n::reading_order(shown) {
        return i18n::bidi::truncate(&logical, width, measure);
    }
    let mut kept = String::new();
    for part in shown.split_inclusive('·') {
        let joined = format!("{kept}{part}");
        if measure(&joined) <= width {
            kept = joined;
            continue;
        }
        let core = part.trim_end_matches('·').trim();
        let Some(logical) = i18n::reading_order(core) else {
            return joined;
        };
        let before = format!("{kept}{}", &part[..part.find(core).unwrap_or(0)]);
        let rest = i18n::bidi::truncate(&logical, width - measure(&before), measure);
        return before + &rest;
    }
    kept
}

// ── Buttons ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Primary,
    Secondary,
    Danger,
    Ghost,
}

pub fn button(ui: &mut Ui, tone: Tone, icon: Option<Icon>, label: &str) -> Response {
    button_ex(ui, tone, icon, label, true, 0.0)
}

/// The width [`button`] gives `label`, with `icon`, in the language shown.
pub fn button_width(ui: &Ui, icon: Option<Icon>, label: &str) -> f32 {
    let (galley, icon_width) = button_content(ui, icon, label);
    icon_width + galley.size().x + 28.0
}

/// Room for these buttons side by side in a banner or a row.
pub fn buttons_width(ui: &Ui, labels: &[&str]) -> f32 {
    let widths = labels
        .iter()
        .map(|label| button_width(ui, None, label) + 8.0);
    widths.sum()
}

/// The answers to the question before Remove, from the right.
pub fn remove_or_cancel(ui: &mut Ui) -> Option<bool> {
    let remove = button(ui, Tone::Danger, None, i18n::tr("Remove")).clicked();
    ui.add_space(8.0);
    let cancel = button(ui, Tone::Secondary, None, i18n::tr("Cancel")).clicked();
    (remove || cancel).then_some(remove)
}

/// A button's label laid out, and the room its icon takes.
fn button_content(ui: &Ui, icon: Option<Icon>, label: &str) -> (std::sync::Arc<egui::Galley>, f32) {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(13.0, medium()),
        Color32::PLACEHOLDER,
    );
    let icon_width = if icon.is_some() { 16.0 + 7.0 } else { 0.0 };
    (galley, icon_width)
}

/// `min_width` > 0 stretches the button, e.g. to fill a dialog.
pub fn button_ex(
    ui: &mut Ui,
    tone: Tone,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
    min_width: f32,
) -> Response {
    let (galley, icon_width) = button_content(ui, icon, label);
    let content_width = icon_width + galley.size().x;
    let size = vec2((content_width + 28.0).max(min_width), BUTTON_HEIGHT);
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    automation_id(&response, label);

    if ui.is_rect_visible(rect) {
        let hovered = enabled && response.hovered();
        let pressed = enabled && response.is_pointer_button_down_on();
        // Hover colours fade in and out; a press is immediate.
        let hover = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), hovered, 0.12);
        let (rest, hovered_fill, pressed_fill, stroke, text) = match tone {
            Tone::Primary => (
                ACCENT,
                ACCENT_HOVER,
                ACCENT_PRESSED,
                Stroke::NONE,
                ON_ACCENT,
            ),
            Tone::Secondary => (
                SURFACE_RAISED,
                SURFACE_HOVER,
                mix(SURFACE_HOVER, TEXT, 4),
                Stroke::new(
                    1.0,
                    BORDER_STRONG.lerp_to_gamma(mix(BORDER_STRONG, TEXT, 12), hover),
                ),
                TEXT,
            ),
            Tone::Danger => (
                tint(DANGER),
                mix(SURFACE, DANGER, 15),
                mix(SURFACE, DANGER, 22),
                Stroke::new(1.0, tint_border(DANGER)),
                mix(DANGER, TEXT, 25),
            ),
            Tone::Ghost => (
                Color32::TRANSPARENT,
                SURFACE_RAISED,
                SURFACE_HOVER,
                Stroke::NONE,
                TEXT_MUTED.lerp_to_gamma(TEXT, hover),
            ),
        };
        let fill = if pressed {
            pressed_fill
        } else {
            rest.lerp_to_gamma(hovered_fill, hover)
        };
        let alpha = if enabled { 1.0 } else { 0.45 };
        let painter = ui.painter();
        painter.rect(
            rect,
            8.0,
            fill.gamma_multiply(alpha),
            Stroke::new(stroke.width, stroke.color.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );
        focus_ring(ui, &response, rect, 8.0);
        let text = text.gamma_multiply(alpha);
        let mut x = rect.center().x - content_width / 2.0;
        if let Some(icon) = icon {
            icons::paint(
                painter,
                Rect::from_center_size(pos2(x + 8.0, rect.center().y), vec2(15.0, 15.0)),
                icon,
                text,
            );
            x += icon_width;
        }
        painter.galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            text,
        );
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// Square icon-only button. `label` is its tooltip and accessible name.
pub fn icon_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    automation_id(&response, label);
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let pressed = response.is_pointer_button_down_on();
        let hover = ui
            .ctx()
            .animate_bool_with_time(response.id.with("hover"), hovered, 0.12);
        let fill = if pressed {
            SURFACE_HOVER
        } else {
            Color32::TRANSPARENT.lerp_to_gamma(SURFACE_RAISED, hover)
        };
        ui.painter().rect_filled(rect, 8.0, fill);
        focus_ring(ui, &response, rect, 8.0);
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(15.0, 15.0)),
            icon,
            TEXT_MUTED.lerp_to_gamma(TEXT, hover),
        );
    }
    response
        .on_hover_text(label)
        .on_hover_cursor(CursorIcon::PointingHand)
}

/// Text link that opens `url` in the browser.
pub fn link(ui: &mut Ui, label: &str, url: &str) -> Response {
    let response = link_like(ui, label, Icon::External, WidgetType::Link);
    if response.clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
    response.on_hover_text(url)
}

fn link_like(ui: &mut Ui, label: &str, icon: Icon, role: WidgetType) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(SMALL, medium()),
        Color32::PLACEHOLDER,
    );
    let size = galley.size() + vec2(16.0 + 5.0, 0.0);
    let (rect, response) = ui.allocate_exact_size(vec2(size.x, size.y.max(20.0)), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(role, true, label));
    automation_id(&response, label);
    if ui.is_rect_visible(rect) {
        let hover =
            ui.ctx()
                .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
        let color = ACCENT.lerp_to_gamma(ACCENT_HOVER, hover);
        let text_pos = pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
        let text_width = galley.size().x;
        ui.painter().galley(text_pos, galley, color);
        icons::paint(
            ui.painter(),
            Rect::from_center_size(
                pos2(rect.left() + text_width + 5.0 + 6.0, rect.center().y),
                vec2(11.0, 11.0),
            ),
            icon,
            color,
        );
        focus_ring(ui, &response, rect.expand(3.0), 6.0);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Brings something new into view where the window is too low for all of it.
pub fn scroll_to(ui: &Ui, rect: Rect) {
    let still = moving(ui.ctx(), 1.0) == 0.0;
    let animation = if still {
        egui::style::ScrollAnimation::none()
    } else {
        ui.style().scroll_animation
    };
    ui.scroll_to_rect_animation(rect, None, animation);
}

/// Brings the control the keyboard has just come to into view, which egui
/// leaves to its user. Call it at the end of what a scroll area holds.
pub fn follow_focus(ui: &Ui) {
    let focused = ui.memory(|memory| memory.focused());
    let last = ui.id().with("followed");
    let before = ui.data_mut(|data| {
        std::mem::replace(
            data.get_temp_mut_or_default::<Option<egui::Id>>(last),
            focused,
        )
    });
    let Some(id) = focused.filter(|_| focused != before) else {
        return;
    };
    // `read_response` would take the focus back from what a click has just
    // given it to.
    let control = ui
        .ctx()
        .viewport(|viewport| viewport.this_pass.widgets.get(id).copied());
    if let Some(control) = control.filter(|control| control.layer_id == ui.layer_id()) {
        // With its ring.
        scroll_to(ui, control.rect.expand(8.0));
    }
}

pub fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: f32) {
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.5),
            radius + 2.5,
            Stroke::new(1.5, mix(CANVAS, ACCENT, 70)),
            StrokeKind::Outside,
        );
    }
}

// ── Inputs ──────────────────────────────────────────────────────────────────

pub const SWITCH: egui::Vec2 = vec2(40.0, 22.0);

/// On/off switch. `label` is its accessible name in English. In a row
/// whose title is translated it is named by that title as a screen reader
/// reads it, so a switch reads in the same language as its row. Its
/// AutomationId is its row's title in English, or `label` outside a row.
pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(SWITCH, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    draw_switch(ui, rect, &response, *on, label);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// As [`toggle`], for what a click only asks for: it shows `on` until that
/// has changed.
pub fn switch(ui: &mut Ui, on: bool, label: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(SWITCH, Sense::click());
    draw_switch(ui, rect, &response, on, label);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

fn draw_switch(ui: &Ui, rect: Rect, response: &Response, value: bool, label: &str) {
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, value, label));
    let title = row_title(ui);
    match title.as_deref().and_then(i18n::automation) {
        Some(names) if i18n::active() != i18n::Lang::En => {
            set_automation(response, &names.id, &names.name)
        }
        Some(names) => set_automation(response, &names.id, label),
        None => set_automation(response, title.as_deref().unwrap_or(label), label),
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_with_time(response.id, value, 0.12);
        let hovered = response.hovered();
        let off_track = if hovered {
            mix(SURFACE_HOVER, TEXT, 6)
        } else {
            SURFACE_HOVER
        };
        let on_track = if hovered { ACCENT_HOVER } else { ACCENT };
        let track = off_track.lerp_to_gamma(on_track, t);
        let painter = ui.painter();
        painter.rect(
            rect,
            11.0,
            track,
            Stroke::new(1.0, BORDER_STRONG.gamma_multiply(1.0 - t)),
            StrokeKind::Inside,
        );
        let knob_x = egui::lerp((rect.left() + 11.0)..=(rect.right() - 11.0), t);
        let knob = TEXT_MUTED.lerp_to_gamma(ON_ACCENT, t);
        painter.circle_filled(pos2(knob_x, rect.center().y), 8.0, knob);
        focus_ring(ui, response, rect, 11.0);
    }
}

/// A name while it is typed in a [`name_field`].
pub struct Typing {
    pub name: String,
    /// It has had the keyboard since it opened.
    began: bool,
}

impl Typing {
    pub fn new(name: String) -> Self {
        Self { name, began: false }
    }
}

/// What a screen reader calls a [`name_field`].
pub enum Named<'a> {
    /// This text, which is on the screen.
    By(egui::Id),
    As(&'a str),
}

/// A name to type, with Cancel and Save. `true` once it is to be saved, by
/// Enter too, and `false` once it isn't. It has the keyboard when it opens,
/// with everything selected: the first key replaces the name. What opened it
/// gets the keyboard back from the caller.
pub fn name_field(ui: &mut Ui, typing: &mut Typing, named: Named<'_>) -> Option<bool> {
    let mut done = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (cancel, save) = (tr("Cancel"), tr("Save"));
        let buttons = button_width(ui, None, cancel) + button_width(ui, None, save);
        let width = (ui.available_width() - buttons - 36.0).clamp(120.0, 260.0);
        let id = ui.id().with("field");
        let edge = if !typing.began || ui.memory(|memory| memory.has_focus(id)) {
            ACCENT
        } else {
            BORDER_STRONG
        };
        let field = Frame::new()
            .fill(CANVAS)
            .stroke(Stroke::new(1.0, edge))
            .corner_radius(8.0)
            .inner_margin(Margin::symmetric(10, 7))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut typing.name)
                        .id(id)
                        .frame(Frame::NONE)
                        .char_limit(eternal_wire::name::MAX_CHARS)
                        .font(FontId::new(BODY, medium()))
                        .desired_width(width),
                )
            })
            .inner;
        let field = match named {
            Named::By(text) => field.labelled_by(text),
            Named::As(name) => {
                ui.ctx()
                    .accesskit_node_builder(field.id, |node| node.set_label(name));
                field
            }
        };
        if !std::mem::replace(&mut typing.began, true) {
            field.request_focus();
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            let [start, end] = [0, typing.name.chars().count()].map(egui::text::CCursor::new);
            let all = egui::text::CCursorRange::two(start, end);
            state.cursor.set_char_range(Some(all));
            state.store(ui.ctx(), id);
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if button(ui, Tone::Ghost, None, cancel).clicked() {
            done = Some(false);
        }
        if button(ui, Tone::Primary, None, save).clicked() || entered {
            done = Some(true);
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            done = Some(false);
        }
    });
    done
}

/// One of several choices that wrap to as many rows as they need.
pub fn chip(ui: &mut Ui, chosen: bool, label: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(13.0, medium()),
        Color32::PLACEHOLDER,
    );
    let size = vec2(galley.size().x + 28.0, BUTTON_HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, chosen, label));
    automation_id(&response, label);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let (fill, edge, text) = if chosen {
        (mix(SURFACE, ACCENT, 9), ACCENT, TEXT)
    } else {
        (
            SURFACE_RAISED.lerp_to_gamma(SURFACE_HOVER, hover),
            BORDER_STRONG,
            TEXT,
        )
    };
    ui.painter()
        .rect(rect, 9.0, fill, Stroke::new(1.0, edge), StrokeKind::Inside);
    focus_ring(ui, &response, rect, 9.0);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, text);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Mutually exclusive options in one pill-shaped control. Each option is
/// keyed by its label, so labels must differ within one control.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    segmented_of(ui, id, value, options, None)
}

/// [`segmented`], where a screen reader also says what the choice is for, as
/// for one of several that look the same.
pub fn segmented_of<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &mut T,
    options: &[(T, &str)],
    of: Option<&str>,
) -> bool {
    let font = FontId::new(13.0, medium());
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), Color32::PLACEHOLDER)
        })
        .collect();
    let segment_width = galleys
        .iter()
        .map(|g| g.size().x + 24.0)
        .fold(44.0_f32, f32::max);
    let pad = 3.0;
    let size = vec2(segment_width * options.len() as f32 + pad * 2.0, 32.0);
    let (outer, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect(
        outer,
        9.0,
        CANVAS,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );

    let mut changed = false;
    let base_id = ui.make_persistent_id(("segmented", id));
    let rects: Vec<Rect> = (0..options.len())
        .map(|i| {
            Rect::from_min_size(
                pos2(
                    outer.left() + pad + segment_width * i as f32,
                    outer.top() + pad,
                ),
                vec2(segment_width, size.y - pad * 2.0),
            )
        })
        .collect();
    let responses: Vec<Response> = rects
        .iter()
        .zip(options)
        .map(|(rect, (_, label))| ui.interact(*rect, base_id.with(*label), Sense::click()))
        .collect();
    for (response, (option, _)) in responses.iter().zip(options) {
        if response.clicked() && *value != *option {
            *value = *option;
            changed = true;
        }
    }
    // The selected pill slides to the chosen segment.
    if let Some(selected) = options.iter().position(|(option, _)| *value == *option) {
        let sliding_index = ui
            .ctx()
            .animate_value_with_time(
                base_id.with("pill"),
                selected as f32,
                moving(ui.ctx(), 0.16),
            )
            .clamp(0.0, (options.len() - 1) as f32);
        let pill = Rect::from_min_size(
            pos2(
                outer.left() + pad + segment_width * sliding_index,
                rects[selected].top(),
            ),
            rects[selected].size(),
        );
        ui.painter().rect(
            pill,
            7.0,
            SURFACE_HOVER,
            Stroke::new(1.0, BORDER_STRONG),
            StrokeKind::Inside,
        );
    }
    let enabled = ui.is_enabled();
    for (((option, label), galley), (rect, response)) in
        options.iter().zip(galleys).zip(rects.iter().zip(responses))
    {
        let selected = *value == *option;
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, enabled, selected, label)
        });
        if let Some(of) = of {
            // A name such as "App Store" is the same in every language.
            let names = |text: &str| {
                i18n::automation(text).map_or_else(
                    || (text.into(), text.into()),
                    |names| (names.id, names.name),
                )
            };
            let ((of_id, of), (id, name)): ((String, String), (String, String)) =
                (names(of), names(label));
            set_automation(
                &response,
                &format!("{of_id}: {id}"),
                &format!("{of}: {name}"),
            );
        } else {
            automation_id(&response, label);
        }
        let hover = ui.ctx().animate_bool_with_time(
            response.id.with("hover"),
            response.hovered() && !selected,
            0.12,
        );
        if hover > 0.0 {
            ui.painter().rect_filled(
                *rect,
                7.0,
                Color32::TRANSPARENT.lerp_to_gamma(SURFACE, hover),
            );
        }
        focus_ring(ui, &response, *rect, 7.0);
        let color = if selected {
            TEXT
        } else {
            TEXT_MUTED.lerp_to_gamma(TEXT, hover)
        };
        ui.painter()
            .galley(rect.center() - galley.size() / 2.0, galley, color);
        response.on_hover_cursor(CursorIcon::PointingHand);
    }
    changed
}

/// How wide [`segmented`] is with these labels.
pub fn segmented_width(ui: &Ui, labels: &[&str]) -> f32 {
    let widest = labels
        .iter()
        .map(|label| {
            text_width(ui, label, |text| {
                RichText::new(text).family(medium()).size(13.0)
            }) + 24.0
        })
        .fold(44.0, f32::max);
    widest * labels.len() as f32 + 6.0
}

// ── Rows ────────────────────────────────────────────────────────────────────

/// A settings row: title and description on the left, `control` on the
/// right, vertically centred. `control_width` reserves room for the control.
pub fn setting_row(
    ui: &mut Ui,
    title: &str,
    description: &str,
    control_width: f32,
    control: impl FnOnce(&mut Ui),
) {
    row_with_leading(ui, None, title, description, control_width, control);
}

/// Like [`setting_row`] with an icon tile in front of the text.
pub fn icon_row(
    ui: &mut Ui,
    icon: Icon,
    icon_color: Color32,
    title: &str,
    description: &str,
    control_width: f32,
    control: impl FnOnce(&mut Ui),
) {
    row_with_leading(
        ui,
        Some((icon, icon_color)),
        title,
        description,
        control_width,
        control,
    );
}

fn row_with_leading(
    ui: &mut Ui,
    leading: Option<(Icon, Color32)>,
    title: &str,
    description: &str,
    control_width: f32,
    control: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width();
    let leading_width = if leading.is_some() { 32.0 + 14.0 } else { 0.0 };
    let gap = 20.0;
    let text_width = (width - leading_width - control_width - gap).max(140.0);
    ui.add_space(11.0);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if leading.is_some() {
            ui.add_space(leading_width);
        }
        let text = ui
            .allocate_ui_with_layout(vec2(text_width, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(text_width);
                ui.spacing_mut().item_spacing.y = 3.0;
                if description.is_empty() {
                    // A title alone is level with its control.
                    let title = wrapped_galley(ui, title, text_width, strong);
                    ui.add_space(((32.0 - title.size().y) / 2.0).max(0.0));
                }
                match ui.data(|data| data.get_temp::<String>(row_tag_id())) {
                    Some(tag) => tagged_title(ui, title, &tag, text_width),
                    None => {
                        wrapped(ui, title, strong);
                    }
                }
                if !description.is_empty() {
                    wrapped(ui, description, muted);
                }
            })
            .response;
        let height = text.rect.height().max(32.0);
        if let Some((icon, color)) = leading {
            let tile = Rect::from_center_size(
                pos2(
                    text.rect.left() - leading_width + 16.0,
                    text.rect.top() + height / 2.0,
                ),
                vec2(32.0, 32.0),
            );
            ui.painter().rect(
                tile,
                9.0,
                mix(SURFACE, color, 8),
                Stroke::new(1.0, mix(SURFACE, color, 18)),
                StrokeKind::Inside,
            );
            icons::paint(
                ui.painter(),
                Rect::from_center_size(tile.center(), vec2(16.0, 16.0)),
                icon,
                color,
            );
        }
        ui.add_space(gap);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), height),
            Layout::right_to_left(Align::Center),
            |ui| named_by(ui, title, control),
        );
    });
    ui.add_space(11.0);
}

/// Draws `control`, whose [`toggle`] or combo box is named by `title`.
pub fn named_by<R>(ui: &mut Ui, title: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    ui.data_mut(|d| d.insert_temp(row_title_id(), title.to_string()));
    let result = control(ui);
    ui.data_mut(|d| d.remove::<String>(row_title_id()));
    result
}

/// The rows `rows` draws have `tag` behind their titles, if there is one.
pub fn tagged(ui: &mut Ui, tag: Option<&str>, rows: impl FnOnce(&mut Ui)) {
    if let Some(tag) = tag {
        ui.data_mut(|data| data.insert_temp(row_tag_id(), tag.to_owned()));
    }
    rows(ui);
    ui.data_mut(|data| data.remove::<String>(row_tag_id()));
}

fn row_tag_id() -> egui::Id {
    egui::Id::new("setting row tag")
}

/// Where a row keeps its title while its control draws.
fn row_title_id() -> egui::Id {
    egui::Id::new("setting row title")
}

/// The title of the row whose control is drawing, as shown.
fn row_title(ui: &Ui) -> Option<String> {
    ui.data(|d| d.get_temp::<String>(row_title_id()))
}

/// Label on the left, value on the right, one line.
pub fn stat_line(ui: &mut Ui, label: &str, value: &str) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(width, 26.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            let response = ui.label(RichText::new(label).size(SMALL).color(TEXT_MUTED));
            automation_id(&response, label);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let response = ui.add(
                    Label::new(
                        RichText::new(value)
                            .family(medium())
                            .size(SMALL)
                            .color(TEXT),
                    )
                    .truncate(),
                );
                automation_id(&response, value);
            });
        },
    );
}

/// Small label above a large value with a unit, e.g. "Frame rate / 60 fps".
pub fn metric(ui: &mut Ui, label: &str, value: &str, unit: &str, value_size: f32) -> Response {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        let response = ui.label(RichText::new(label).size(SMALL).color(TEXT_MUTED));
        automation_id(&response, label);
        let response = ui.label(value_with_unit(value, unit, value_size));
        if unit.is_empty() {
            automation_id(&response, value);
        }
    })
    .response
}

pub fn value_with_unit(value: &str, unit: &str, size: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(
        value,
        0.0,
        TextFormat {
            font_id: FontId::new(size, mono_medium()),
            color: TEXT,
            valign: Align::BOTTOM,
            ..Default::default()
        },
    );
    if !unit.is_empty() {
        job.append(
            unit,
            4.0,
            TextFormat {
                font_id: FontId::new((size * 0.55).max(11.5), FontFamily::Proportional),
                color: TEXT_MUTED,
                valign: Align::BOTTOM,
                ..Default::default()
            },
        );
    }
    job
}

// ── Status ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dot {
    /// Solid with a halo: something is live.
    Live,
    /// A ring: ready and listening.
    Ready,
    /// Solid, no halo: idle.
    Idle,
}

pub fn status_dot(ui: &Ui, center: Pos2, color: Color32, radius: f32, style: Dot) {
    let painter = ui.painter();
    match style {
        Dot::Live => {
            painter.circle_filled(center, radius * 2.6, color.gamma_multiply(0.07));
            painter.circle_filled(center, radius * 1.8, color.gamma_multiply(0.16));
            painter.circle_filled(center, radius, color);
        }
        Dot::Ready => {
            painter.circle_stroke(center, radius, Stroke::new((radius * 0.36).max(1.4), color));
            painter.circle_filled(center, radius * 0.34, color);
        }
        Dot::Idle => {
            painter.circle_filled(center, radius, color);
        }
    }
}

/// A row's title with a quiet pill behind it, or under it where both don't
/// fit in one line.
fn tagged_title(ui: &mut Ui, title: &str, tag: &str, width: f32) {
    let galley =
        ui.painter()
            .layout_no_wrap(tag.to_owned(), FontId::new(11.0, medium()), TEXT_MUTED);
    let size = galley.size() + vec2(14.0, 4.0);
    let pill = |ui: &mut Ui| {
        let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, tag));
        automation_id(&response, tag);
        let edge = Stroke::new(1.0, BORDER_STRONG);
        ui.painter()
            .rect_stroke(rect, size.y / 2.0, edge, StrokeKind::Inside);
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley.clone(), TEXT_MUTED);
    };
    let alone = text_width(ui, title, strong);
    if alone + 8.0 + size.x <= width {
        // As high as a title alone.
        ui.spacing_mut().interact_size.y = 0.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            wrapped(ui, title, strong);
            pill(ui);
        });
    } else {
        wrapped(ui, title, strong);
        pill(ui);
    }
}

/// The parts of a page, one of them shown: their names over a line, with a
/// mark under the one that is. Each option has its AutomationId and name.
/// They are the same tabs on each of those pages, so the keyboard stays where
/// it is.
pub fn tabs<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: &str,
    value: &mut T,
    options: &[(T, &str, &str)],
) {
    // The tabs belong to a list for a screen reader, which says how many.
    ui.scope(|ui| {
        ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
            node.set_role(egui::accesskit::Role::TabList);
            node.set_size_of_set(options.len());
        });
        draw_tabs(ui, egui::Id::new(("tabs", id)), value, options);
    });
}

const TABS_TURN: f32 = 0.16;

/// Where the mark under the tabs is on its way to `to`: from wherever it is
/// when that changes. It stands there already when the tabs come up.
fn slide(ui: &Ui, id: egui::Id, to: egui::Rangef) -> egui::Rangef {
    #[derive(Clone, Copy)]
    struct Way {
        from: egui::Rangef,
        to: egui::Rangef,
        since: f64,
        frame: u64,
    }
    let ctx = ui.ctx();
    let (now, frame) = (ui.input(|input| input.time), ctx.cumulative_frame_nr());
    let seconds = moving(ctx, TABS_TURN);
    let at = |way: Way| {
        let part = ((now - way.since) as f32 / seconds.max(f32::EPSILON)).clamp(0.0, 1.0);
        let part = egui::emath::easing::cubic_out(part);
        let between = |from: f32, to: f32| egui::lerp(from..=to, part);
        egui::Rangef::new(
            between(way.from.min, way.to.min),
            between(way.from.max, way.to.max),
        )
    };
    let last = ui.data(|data| data.get_temp::<Way>(id));
    let way = match last.filter(|way| way.frame + 1 >= frame && seconds > 0.0) {
        Some(way) if way.to == to => Way { frame, ..way },
        Some(way) => Way {
            from: at(way),
            to,
            since: now,
            frame,
        },
        None => Way {
            from: to,
            to,
            since: now,
            frame,
        },
    };
    ui.data_mut(|data| data.insert_temp(id, way));
    let mark = at(way);
    if mark != to {
        ctx.request_repaint();
    }
    mark
}

/// The line that the letters of `text`, one line of it, stand on. Scripts from
/// different fonts have different ones, and a space is always Latin.
pub(super) fn baseline(text: &egui::Galley) -> Option<f32> {
    let glyphs = text.rows.iter().flat_map(|row| &row.glyphs);
    let letters = glyphs.filter(|glyph| !glyph.chr.is_whitespace());
    letters.map(|glyph| glyph.pos.y).reduce(f32::max)
}

fn draw_tabs<T: PartialEq + Copy>(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut T,
    options: &[(T, &str, &str)],
) {
    let font = FontId::new(15.0, medium());
    let height = 36.0;
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let line = Stroke::new(1.0, BORDER);
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, line);
    // Every name stands on the line a Latin one has, whatever its script.
    let latin = (ui.painter()).layout_no_wrap("A".into(), font.clone(), Color32::PLACEHOLDER);
    let mut left = bar.left();
    let tabs: Vec<_> = (options.iter().enumerate())
        .map(|(n, (option, _, name))| {
            let shown = i18n::bidi::visual_name(name);
            let mut job = LayoutJob::simple_singleline(shown, font.clone(), Color32::PLACEHOLDER);
            job.wrap = egui::text::TextWrapping::truncate_at_width(bar.width() * 0.6);
            let galley = ui.painter().layout_job(job);
            let rect = Rect::from_min_size(pos2(left, bar.top()), vec2(galley.size().x, height));
            left = rect.right() + 26.0;
            let response = ui.interact(rect.expand2(vec2(8.0, 0.0)), id.with(n), Sense::click());
            if response.clicked() {
                *value = *option;
            }
            (rect, galley, response)
        })
        .collect();
    for (n, ((rect, galley, response), (option, author, name))) in
        tabs.into_iter().zip(options).enumerate()
    {
        let selected = *value == *option;
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, enabled, selected, *name)
        });
        automation_id_as(&response, author, name);
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_role(egui::accesskit::Role::Tab);
            // Chosen, not switched on.
            node.clear_toggled();
            node.set_selected(selected);
            node.set_position_in_set(n);
        });
        if selected {
            let mark = slide(ui, id, rect.x_range());
            let under = Rect::from_x_y_ranges(mark, bar.bottom() - 2.0..=bar.bottom());
            ui.painter().rect_filled(under, 1.0, ACCENT);
        }
        let on = glide(ui, response.id.with("on"), selected, TABS_TURN);
        let color = if response.hovered() {
            TEXT
        } else {
            TEXT_MUTED.lerp_to_gamma(TEXT, on)
        };
        let top = rect.center().y - galley.size().y / 2.0 - 1.0;
        let lower = baseline(&latin).zip(baseline(&galley));
        let lower = lower.map_or(0.0, |(latin, name)| latin - name);
        let at = pos2(rect.left(), top + lower);
        ui.painter().galley(at, galley, color);
        focus_ring(ui, &response, rect.expand2(vec2(6.0, -4.0)), 6.0);
        response.on_hover_cursor(CursorIcon::PointingHand);
    }
}

/// Pill with a coloured label, e.g. "USB" or "Ready".
pub fn badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::new(11.5, medium()),
        Color32::PLACEHOLDER,
    );
    let size = galley.size() + vec2(18.0, 8.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    automation_id(&response, text);
    ui.painter().rect(
        rect,
        size.y / 2.0,
        mix(SURFACE, color, 12),
        Stroke::new(1.0, mix(SURFACE, color, 26)),
        StrokeKind::Inside,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, color);
    response
}

/// Coloured notice with an icon, title, body and optional actions. It fades
/// and settles in when it first shows.
pub fn banner(
    ui: &mut Ui,
    color: Color32,
    icon: Icon,
    title: &str,
    body: &str,
    actions_width: f32,
    actions: impl FnOnce(&mut Ui),
) {
    if color == WARNING || color == DANGER {
        note_warning(ui.ctx());
    }
    settle_in(ui, title, |ui| {
        banner_frame(ui, color, icon, title, body, actions_width, actions, |_| {});
    });
}

/// A [`banner`] about several things, with `rows` for them below. It comes in
/// once, however many they are by now.
#[allow(clippy::too_many_arguments)]
pub fn banner_of(
    ui: &mut Ui,
    id: &str,
    icon: Icon,
    title: &str,
    body: &str,
    actions_width: f32,
    actions: impl FnOnce(&mut Ui),
    rows: impl FnOnce(&mut Ui),
) {
    settle_in(ui, id, |ui| {
        banner_frame(ui, ACCENT, icon, title, body, actions_width, actions, rows);
    });
}

fn settle_in(ui: &mut Ui, id: &str, content: impl FnOnce(&mut Ui)) {
    let shown = appear(ui, ui.id().with(("banner", id)), 0.28);
    ui.add_space((1.0 - shown) * 6.0);
    ui.scope(|ui| {
        ui.set_opacity(shown);
        content(ui);
    });
}

/// A warning or error banner (WARNING or DANGER): something stops the app
/// working or staying current. Remember that this pass drew one.
pub(super) fn note_warning(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("warning-shown"), pass));
}

/// Whether this pass drew a warning or error [`banner`] so far. Accent
/// banners (update news, the feedback ask) are not counted.
pub fn warning_shown(ctx: &egui::Context) -> bool {
    let pass = ctx.data(|d| d.get_temp::<u64>(egui::Id::new("warning-shown")));
    pass == Some(ctx.cumulative_pass_nr())
}

#[allow(clippy::too_many_arguments)]
fn banner_frame(
    ui: &mut Ui,
    color: Color32,
    icon: Icon,
    title: &str,
    body: &str,
    actions_width: f32,
    actions: impl FnOnce(&mut Ui),
    below: impl FnOnce(&mut Ui),
) {
    Frame::new()
        .fill(mix(SURFACE, color, 7))
        .stroke(Stroke::new(1.0, mix(SURFACE, color, 26)))
        .corner_radius(12.0)
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let width = ui.available_width();
            let text_width = (width - 26.0 - actions_width - 16.0).max(160.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(26.0, 20.0), Sense::hover());
                icons::paint(
                    ui.painter(),
                    Rect::from_min_size(icon_rect.min + vec2(0.0, 1.0), vec2(16.0, 16.0)),
                    icon,
                    color,
                );
                let text = ui
                    .allocate_ui_with_layout(
                        vec2(text_width, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(text_width);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            wrapped(ui, title, |title| {
                                RichText::new(title)
                                    .family(medium())
                                    .size(BODY)
                                    .color(mix(color, TEXT, 35))
                            });
                            if !body.is_empty() {
                                wrapped(ui, body, muted);
                            }
                        },
                    )
                    .response;
                ui.add_space(16.0);
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), text.rect.height().max(BUTTON_HEIGHT)),
                    Layout::right_to_left(Align::Center),
                    actions,
                );
            });
            below(ui);
        });
}

/// Empty-state block: a circled icon, a title and a hint, centred.
pub fn empty_state(ui: &mut Ui, icon: Icon, title: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.add_space(10.0);
        let (rect, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
        ui.painter().circle(
            rect.center(),
            22.0,
            SURFACE_RAISED,
            Stroke::new(1.0, BORDER_STRONG),
        );
        icons::paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), vec2(18.0, 18.0)),
            icon,
            TEXT_MUTED,
        );
        ui.add_space(4.0);
        wrapped(ui, title, strong);
        wrapped(ui, hint, muted);
        ui.add_space(6.0);
    });
}

// ── Charts ──────────────────────────────────────────────────────────────────

/// Area chart with a soft gradient fill. `max_hint` keeps a stable scale.
pub fn area_chart(
    ui: &mut Ui,
    data: &[f32],
    height: f32,
    color: Color32,
    max_hint: f32,
    unit: &str,
) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let label_width = 38.0;
    let plot = Rect::from_min_max(
        pos2(rect.left() + label_width, rect.top() + 6.0),
        pos2(rect.right(), rect.bottom() - 6.0),
    );
    let step = nice_step(data.iter().copied().fold(max_hint, f32::max).max(0.001) / 4.0);
    let max = step * 4.0;

    for i in 0..=4 {
        let y = egui::lerp(plot.bottom()..=plot.top(), i as f32 / 4.0);
        painter.hline(
            plot.x_range(),
            y,
            Stroke::new(1.0, if i == 0 { BORDER_STRONG } else { BORDER }),
        );
        let value = step * i as f32;
        painter.text(
            pos2(rect.left(), y),
            egui::Align2::LEFT_CENTER,
            format_axis(value, unit),
            FontId::new(10.5, FontFamily::Monospace),
            TEXT_FAINT,
        );
    }

    if data.len() < 2 {
        painter.text(
            plot.center(),
            egui::Align2::CENTER_CENTER,
            i18n::tr("Waiting for frames"),
            FontId::new(SMALL, FontFamily::Proportional),
            TEXT_FAINT,
        );
        return;
    }
    paint_series(painter, plot, data, max, color, 1.8);
}

/// Compact trend line without axes.
pub fn sparkline(ui: &mut Ui, data: &[f32], height: f32, color: Color32, max_hint: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if data.len() < 2 || !ui.is_rect_visible(rect) {
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 1.0,
            Stroke::new(1.0, BORDER),
        );
        return;
    }
    let max = data.iter().copied().fold(max_hint, f32::max).max(0.001) * 1.1;
    paint_series(ui.painter(), rect, data, max, color, 1.5);
}

fn paint_series(
    painter: &egui::Painter,
    plot: Rect,
    data: &[f32],
    max: f32,
    color: Color32,
    stroke: f32,
) {
    let n = data.len();
    let points: Vec<Pos2> = data
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let x = egui::lerp(plot.left()..=plot.right(), i as f32 / (n - 1) as f32);
            let y = egui::lerp(plot.bottom()..=plot.top(), (v / max).clamp(0.0, 1.0));
            pos2(x, y)
        })
        .collect();

    let mut mesh = Mesh::default();
    let top = color.gamma_multiply(0.22);
    let bottom = color.gamma_multiply(0.0);
    for (i, point) in points.iter().enumerate() {
        mesh.colored_vertex(*point, top);
        mesh.colored_vertex(pos2(point.x, plot.bottom()), bottom);
        if i > 0 {
            let base = (i as u32) * 2;
            mesh.add_triangle(base - 2, base - 1, base);
            mesh.add_triangle(base - 1, base + 1, base);
        }
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::line(points.clone(), Stroke::new(stroke, color)));
    if let Some(last) = points.last() {
        painter.circle_filled(*last, stroke + 1.2, color);
    }
}

/// The smallest of 1, 2, 2.5 or 5 × 10ⁿ that is at least `value`.
pub(super) fn nice_step(value: f32) -> f32 {
    let magnitude = 10f32.powf(value.log10().floor());
    for step in [1.0, 2.0, 2.5, 5.0, 10.0] {
        if value <= step * magnitude {
            return step * magnitude;
        }
    }
    10.0 * magnitude
}

fn format_axis(value: f32, unit: &str) -> String {
    if value == 0.0 {
        format!("0 {unit}")
    } else if value.fract().abs() > 0.01 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    }
}

/// Egui's combo box with the house chevron instead of a filled triangle.
pub fn combo(
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: &str,
    width: f32,
) -> egui::ComboBox {
    combo_rich(id, RichText::new(selected), width)
}

/// [`combo`] showing `selected` in its own font, e.g. a language's name.
pub fn combo_rich(
    id: impl std::hash::Hash + std::fmt::Debug,
    selected: RichText,
    width: f32,
) -> egui::ComboBox {
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected.size(13.0).color(TEXT))
        .width(width)
        .height(360.0)
        .icon(|ui, rect, _visuals, open| {
            let color = if open { TEXT } else { TEXT_MUTED };
            icons::paint(
                ui.painter(),
                Rect::from_center_size(rect.center(), vec2(14.0, 14.0)),
                Icon::Chevron,
                color,
            );
        })
}

/// One line of a menu or of an opened [`combo`].
pub fn menu_item(ui: &mut Ui, item: egui::Button<'_>) -> Response {
    let response = ui.add(item);
    focus_ring(ui, &response, response.rect.shrink(4.0), 4.0);
    response
}

/// Names a [`combo`] in a row by the row's title as a screen reader reads
/// it, in English too, with the title's English as its AutomationId, and
/// gives it the choice it shows, in reading order, as its value. Call it
/// after `show_ui`, which describes the combo box.
pub fn name_combo(ui: &Ui, response: &Response, shown: &str) {
    focus_ring(ui, response, response.rect, 8.0);
    let value = i18n::automation(shown).map_or_else(|| shown.to_string(), |names| names.name);
    let title = row_title(ui).as_deref().and_then(i18n::automation);
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_value(value);
        if let Some(title) = title {
            node.set_author_id(title.id);
            node.set_label(title.name);
        }
    });
}

/// [`automation_id`] with a given id: a language's own name.
pub fn automation_id_as(response: &Response, id: &str, shown: &str) {
    let name = i18n::automation(shown).map_or_else(|| shown.to_string(), |names| names.name);
    set_automation(response, id, &name);
}

/// Two cards side by side, stretched to the taller one's height.
pub fn card_pair(
    left_ui: &mut Ui,
    right_ui: &mut Ui,
    left: impl FnOnce(&mut Ui),
    right: impl FnOnce(&mut Ui),
) {
    // Columns use a justified layout, which would also justify wrapped text.
    let plain = Layout::top_down(Align::Min);
    let mut a = card().begin(left_ui);
    a.content_ui.set_width(a.content_ui.available_width());
    a.content_ui.with_layout(plain, left);
    let mut b = card().begin(right_ui);
    b.content_ui.set_width(b.content_ui.available_width());
    b.content_ui.with_layout(plain, right);
    // Stretch both to the taller content. (`set_min_height` would reserve
    // the height again below the cursor, so extend the rects directly.)
    let bottom = a
        .content_ui
        .min_rect()
        .bottom()
        .max(b.content_ui.min_rect().bottom());
    for prepared in [&mut a, &mut b] {
        let rect = prepared.content_ui.min_rect();
        prepared
            .content_ui
            .expand_to_include_rect(Rect::from_min_max(
                rect.left_top(),
                pos2(rect.left(), bottom),
            ));
    }
    a.end(left_ui);
    b.end(right_ui);
}

// ── Cards in a row ──────────────────────────────────────────────────────────

/// What a [`Card`] is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    /// Something to read; `true` for the one to look at first.
    Note(bool),
    /// One of a few options, chosen or not.
    Choice(bool),
}

pub struct Card<'a> {
    pub kind: CardKind,
    pub title: &'a str,
    pub body: &'a str,
}

/// `cards` side by side, as wide as `shares` say and as tall as the tallest.
/// `picture` paints card `n`'s picture, `picture_height` tall, from the
/// corner and in the colour it is given.
pub fn card_row<const N: usize>(
    ui: &mut Ui,
    shares: [f32; N],
    picture_height: f32,
    cards: [Card<'_>; N],
    picture: impl Fn(&egui::Painter, usize, Pos2, Color32),
) -> [Response; N] {
    const GAP: f32 = 9.0;
    let pad = vec2(15.0, 13.0);
    let whole = ui.available_width() - GAP * (N as f32 - 1.0);
    let sum: f32 = shares.iter().sum();
    let widths = shares.map(|share| whole * share / sum);
    let texts: [_; N] = std::array::from_fn(|n| {
        let width = widths[n] - 2.0 * pad.x;
        let bold = |text: String| {
            RichText::new(text)
                .family(semibold())
                .size(14.0)
                .color(TEXT)
        };
        (
            wrapped_galley(ui, cards[n].title, width, bold),
            wrapped_galley(ui, cards[n].body, width, muted),
        )
    });
    let tallest = texts
        .iter()
        .map(|(title, body)| title.size().y + 2.0 + body.size().y)
        .fold(0.0, f32::max);
    let height = picture_height + 8.0 + tallest + 2.0 * pad.y;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let base = ui.id().with("cards");
    let mut left = row.left();
    std::array::from_fn(|n| {
        let rect = Rect::from_min_size(pos2(left, row.top()), vec2(widths[n], height));
        left = rect.right() + GAP;
        let card = &cards[n];
        let sense = match card.kind {
            CardKind::Note(_) => Sense::hover(),
            CardKind::Choice(_) => Sense::click(),
        };
        let response = ui.interact(rect, base.with(n), sense);
        let animate = |name: &str, on| {
            ui.ctx()
                .animate_bool_with_time(response.id.with(name), on, 0.14)
        };
        let (fill, border, art) = match card.kind {
            CardKind::Note(true) => (mix(SURFACE, ACCENT, 3), mix(SURFACE, ACCENT, 35), ACCENT),
            CardKind::Note(false) => (SURFACE, BORDER, TEXT_MUTED),
            CardKind::Choice(chosen) => {
                let hover = animate("hover", response.hovered());
                let chosen = animate("chosen", chosen);
                (
                    SURFACE
                        .lerp_to_gamma(SURFACE_RAISED, hover)
                        .lerp_to_gamma(mix(SURFACE, ACCENT, 6), chosen),
                    BORDER.lerp_to_gamma(ACCENT, chosen),
                    TEXT_FAINT.lerp_to_gamma(ACCENT, chosen),
                )
            }
        };
        ui.painter().rect(
            rect,
            12.0,
            fill,
            Stroke::new(1.0, border),
            StrokeKind::Inside,
        );
        focus_ring(ui, &response, rect, 12.0);
        let corner = rect.min + pad;
        picture(ui.painter(), n, corner, art);
        let (title, body) = &texts[n];
        let title_at = corner + vec2(0.0, picture_height + 8.0);
        ui.painter().galley(title_at, title.clone(), TEXT);
        ui.painter().galley(
            title_at + vec2(0.0, title.size().y + 2.0),
            body.clone(),
            TEXT_MUTED,
        );
        // What it says under its title goes with it for a screen reader.
        let spoken = |text: &str| i18n::reading_order(text).unwrap_or_else(|| text.to_string());
        let described = spoken(card.body);
        match card.kind {
            CardKind::Note(_) => {
                response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, card.title))
            }
            CardKind::Choice(chosen) => response.widget_info(|| {
                WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), chosen, card.title)
            }),
        }
        automation_id(&response, card.title);
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_description(described);
        });
        match card.kind {
            CardKind::Note(_) => response,
            CardKind::Choice(_) => response.on_hover_cursor(CursorIcon::PointingHand),
        }
    })
}

/// A quiet, underlined action among small text.
pub fn quiet_link(ui: &mut Ui, label: &str) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(SMALL, FontFamily::Proportional),
        Color32::PLACEHOLDER,
    );
    let size = vec2(galley.size().x, galley.size().y.max(22.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    automation_id(&response, label);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let color = TEXT_MUTED.lerp_to_gamma(TEXT, hover);
    let text = Rect::from_center_size(rect.center(), galley.size());
    ui.painter().hline(
        text.x_range(),
        text.bottom() + 1.0,
        Stroke::new(1.0, color.gamma_multiply(0.35)),
    );
    ui.painter().galley(text.min, galley, color);
    focus_ring(ui, &response, rect.expand2(vec2(3.0, 0.0)), 5.0);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// The GitHub star among small text, filled once it was clicked.
pub fn star_link(ui: &mut Ui, filled: bool, label: &str) -> Response {
    const STAR: f32 = 14.0;
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(SMALL, FontFamily::Proportional),
        Color32::PLACEHOLDER,
    );
    let size = vec2(STAR + 6.0 + galley.size().x, galley.size().y.max(22.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    automation_id(&response, label);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let color = TEXT_MUTED.lerp_to_gamma(TEXT, hover);
    let star = pos2(rect.left() + STAR / 2.0, rect.center().y);
    let tone = if filled { ACCENT } else { color };
    icons::paint_star(ui.painter(), star, 6.0, 0.0, tone, filled);
    let text = pos2(
        rect.left() + STAR + 6.0,
        rect.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(text, galley, color);
    focus_ring(ui, &response, rect.expand2(vec2(3.0, 0.0)), 5.0);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// An icon with its name, for the bar at the top of the window, which keeps
/// its size whatever the page's zoom.
pub fn tool_button(ui: &mut Ui, icon: Icon, label: &str) -> Response {
    let point = super::window_bar::point(ui.ctx());
    let galley = ui.painter().layout_no_wrap(
        label.to_owned(),
        FontId::new(13.0 * point, medium()),
        Color32::PLACEHOLDER,
    );
    let size = vec2(galley.size().x + 42.0 * point, 30.0 * point);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    automation_id(&response, label);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let color = CANVAS.lerp_to_gamma(SURFACE_RAISED, hover);
    ui.painter().rect_filled(rect, 7.0 * point, color);
    let color = TEXT_MUTED.lerp_to_gamma(TEXT, hover);
    let sign = pos2(rect.left() + 18.0 * point, rect.center().y);
    icons::paint(
        ui.painter(),
        Rect::from_center_size(sign, vec2(16.0, 16.0) * point),
        icon,
        color,
    );
    ui.painter().galley(
        pos2(
            rect.left() + 32.0 * point,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    focus_ring(ui, &response, rect, 7.0 * point);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// How wide [`letter_sizes`] is.
pub const LETTER_SIZES: f32 = 114.0;

/// Three letters, small to big: how large text is on the iPad. `names` say
/// what each does. The one the user clicked, also the chosen one.
pub fn letter_sizes(ui: &mut Ui, chosen: Option<usize>, names: [&str; 3]) -> Option<usize> {
    const WIDTH: f32 = (LETTER_SIZES - 6.0) / 3.0;
    let (outer, _) = ui.allocate_exact_size(vec2(LETTER_SIZES, BUTTON_HEIGHT), Sense::hover());
    ui.painter().rect(
        outer,
        10.0,
        CANVAS,
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    let id = ui.id().with("letter-sizes");
    let mut picked = None;
    for (n, name) in names.into_iter().enumerate() {
        let rect = Rect::from_min_size(
            outer.min + vec2(3.0 + n as f32 * WIDTH, 3.0),
            vec2(WIDTH, BUTTON_HEIGHT - 6.0),
        );
        let selected = chosen == Some(n);
        let response = ui.interact(rect, id.with(n), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), selected, name)
        });
        automation_id(&response, name);
        if response.clicked() {
            picked = Some(n);
        }
        let on = ui
            .ctx()
            .animate_bool_with_time(response.id.with("on"), selected, 0.14);
        ui.painter()
            .rect_filled(rect, 7.0, CANVAS.lerp_to_gamma(SURFACE_HOVER, on));
        let color = if response.hovered() {
            TEXT
        } else {
            TEXT_MUTED.lerp_to_gamma(TEXT, on)
        };
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "A",
            FontId::new([12.0, 15.5, 19.0][n], medium()),
            color,
        );
        focus_ring(ui, &response, rect, 7.0);
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(name);
    }
    picked
}
