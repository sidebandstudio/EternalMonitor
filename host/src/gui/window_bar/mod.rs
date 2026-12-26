//! The app's header is the window's bar. On Windows it has the three buttons
//! at its end, on a Mac the system's own at its start.

use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense, Stroke, StrokeKind, Ui};

use super::theme::{BORDER_STRONG, CANVAS, SURFACE_HOVER, TEXT, TEXT_FAINT, TEXT_MUTED};
use super::widgets;
use crate::i18n::tr;

mod choice;
#[cfg(target_os = "macos")]
pub(super) mod mac;
#[cfg(windows)]
mod native;

pub use choice::{asked_for, NORMAL_ARG};
pub(super) use choice::{Counts, Painting, Start};
#[cfg(windows)]
pub(crate) use native::ask_for_the_normal_bar;
#[cfg(windows)]
pub(super) use native::normal_bar_was_asked_for;

/// How high the header is, whatever the page's zoom.
const HEIGHT: f32 = 44.0;
/// One of the three buttons at its end, as wide as Windows' own.
const BUTTON: f32 = 46.0;
/// The red Windows has under the pointer at Close.
const CLOSE: Color32 = Color32::from_rgb(196, 43, 28);

/// One of the window's own points in the page's, which the page's zoom makes
/// larger or smaller. The bar is as large as the system would have it.
pub(super) fn point(ctx: &egui::Context) -> f32 {
    ctx.native_pixels_per_point()
        .map_or(1.0, |native| native / ctx.pixels_per_point())
}

/// How high the header is, in the page's points.
pub(super) fn height(ctx: &egui::Context) -> f32 {
    HEIGHT * point(ctx)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Caption {
    Minimize,
    Maximize,
    Close,
}

/// Whose the window's bar is.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Bar {
    /// The system draws one above the header.
    #[default]
    System,
    /// The header is the bar, with buttons that work on a real window.
    #[cfg(windows)]
    Windows,
    /// The header is the bar, and the system's buttons stand in it.
    #[cfg(target_os = "macos")]
    Mac,
    /// The one with our buttons in a picture. `true` for a maximized window.
    Pictured(bool),
    /// The one of a Mac in a picture. `true` in full screen.
    PicturedMac(bool),
}

impl Bar {
    /// `ours`: the header may be the bar.
    pub(super) fn set_up(cc: &eframe::CreationContext<'_>, ours: bool) -> Self {
        #[cfg(windows)]
        {
            native::set_up(cc, ours);
            Self::Windows
        }
        #[cfg(target_os = "macos")]
        {
            mac::set_up(cc, ours);
            Self::Mac
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        {
            let _ = (cc, ours);
            Self::System
        }
    }

    /// What the window is to be made with.
    pub(super) fn before(window: egui::ViewportBuilder, ours: bool) -> egui::ViewportBuilder {
        #[cfg(target_os = "macos")]
        if ours {
            return mac::under_the_title(window);
        }
        let _ = ours;
        window
    }

    /// The header is the bar only while the page is painted.
    pub(super) fn follow(self, painting: &Painting) {
        match self {
            #[cfg(windows)]
            Self::Windows => native::follow(painting.works()),
            // Its buttons are the system's, whatever the page does.
            #[cfg(target_os = "macos")]
            Self::Mac => mac::follow(painting.is_broken()),
            _ => {
                let _ = painting;
            }
        }
    }

    /// Whether a question in the page would be seen. A picture is.
    pub(super) fn page_is_seen(self, painting: &Painting) -> bool {
        match self {
            #[cfg(windows)]
            Self::Windows => !painting.is_broken(),
            #[cfg(target_os = "macos")]
            Self::Mac => !painting.is_broken(),
            _ => {
                let _ = painting;
                true
            }
        }
    }

    /// Whether the header may be the bar, as Settings has it from now on.
    pub(super) fn allow(self, ours: bool) {
        match self {
            #[cfg(windows)]
            Self::Windows => native::allow(ours),
            #[cfg(target_os = "macos")]
            Self::Mac => mac::allow(ours),
            _ => {
                let _ = ours;
            }
        }
    }

    /// The header's own part of `bar`: beside the window's buttons, which
    /// have a margin of their own, as the header's last button has.
    pub(super) fn inside(self, bar: Rect, point: f32) -> Rect {
        let [start, end] = match self {
            _ if self.has_buttons() => [0.0, 3.0 * BUTTON + 8.0],
            #[cfg(target_os = "macos")]
            Self::Mac => mac::place(),
            Self::PicturedMac(false) => [96.0, 0.0],
            _ => [0.0; 2],
        };
        let or = |taken: f32, margin: f32| if taken > 0.0 { taken } else { margin };
        let left = bar.left() + or(start, 28.0) * point;
        let right = bar.right() - or(end, 18.0) * point;
        Rect::from_min_max(pos2(left, bar.top()), pos2(right, bar.bottom()))
    }

    /// On a Mac the header moves the window. The page has the mouse up there,
    /// so it says so itself. Before everything else in the header.
    pub(super) fn moves_the_window(self, ui: &Ui) {
        if self.is_moved_by_the_page() {
            grip(ui, ui.max_rect());
        }
        if self == Self::PicturedMac(false) {
            let point = point(ui.ctx());
            let colors = [(255, 95, 87), (254, 188, 46), (40, 200, 64)];
            for (n, (r, g, b)) in colors.into_iter().enumerate() {
                let at = vec2(27.0 + 23.0 * n as f32, 0.0) * point;
                let at = ui.max_rect().left_center() + at;
                let color = Color32::from_rgb(r, g, b);
                ui.painter().circle_filled(at, 7.0 * point, color);
            }
        }
    }

    /// The same while a question is open, which has the mouse everywhere but
    /// here: what it leaves of the header is above it. After the question.
    pub(super) fn moves_beside_a_question(self, ctx: &egui::Context) {
        if !self.is_moved_by_the_page() {
            return;
        }
        let question = ctx.memory(|memory| {
            let layer = memory.top_modal_layer()?;
            memory.area_rect(layer.id)
        });
        let Some(question) = question else {
            return;
        };
        let window = ctx.content_rect();
        let bar = window.with_max_y(window.top() + height(ctx));
        for (n, free) in beside(bar, question).into_iter().enumerate() {
            if !free.is_positive() {
                continue;
            }
            egui::Area::new(egui::Id::new(("window", n)))
                .order(egui::Order::Tooltip)
                .fixed_pos(free.min)
                .constrain(false)
                .movable(false)
                .fade_in(false)
                .show(ctx, |ui| {
                    grip(ui, free);
                    ui.advance_cursor_after_rect(free);
                });
        }
    }

    fn is_moved_by_the_page(self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Self::Mac => mac::is_ours(),
            Self::PicturedMac(_) => true,
            _ => false,
        }
    }

    fn has_buttons(self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Windows => native::has_buttons(),
            Self::Pictured(_) => true,
            _ => false,
        }
    }

    fn is_maximized(self) -> bool {
        match self {
            #[cfg(windows)]
            Self::Windows => native::is_maximized(),
            Self::Pictured(maximized) => maximized,
            _ => false,
        }
    }

    fn click(self, button: Caption) {
        #[cfg(windows)]
        if self == Self::Windows {
            native::click(button);
        }
        #[cfg(not(windows))]
        let _ = button;
    }

    /// Draws the buttons, after everything else: they are above a question
    /// too, and the last ones Tab gets to.
    pub(super) fn buttons(self, ctx: &egui::Context, windows_10: bool) {
        if !self.has_buttons() {
            return;
        }
        let window = ctx.content_rect();
        let point = point(ctx);
        let size = vec2(BUTTON, HEIGHT) * point;
        let place = Rect::from_min_max(
            pos2(window.right() - 3.0 * size.x, window.top()),
            pos2(window.right(), window.top() + size.y),
        );
        let maximized = self.is_maximized();
        egui::Area::new(egui::Id::new("window-buttons"))
            .order(egui::Order::Tooltip)
            .fixed_pos(place.min)
            .constrain(false)
            .movable(false)
            .fade_in(false)
            .show(ctx, |ui| {
                for (n, button) in [Caption::Minimize, Caption::Maximize, Caption::Close]
                    .into_iter()
                    .enumerate()
                {
                    let at = place.min + vec2(n as f32 * size.x, 0.0);
                    let rect = Rect::from_min_size(at, size);
                    if draw(ui, rect, button, maximized) {
                        self.click(button);
                    }
                }
                // Windows 10 draws the window's edge on the other three sides.
                if windows_10 && !maximized {
                    let line = Stroke::new(1.0 / ctx.pixels_per_point(), BORDER_STRONG);
                    let y = window.top() + line.width / 2.0;
                    let top = ui.painter().with_clip_rect(window);
                    top.hline(window.x_range(), y, line);
                }
                ui.advance_cursor_after_rect(place);
            });
        #[cfg(windows)]
        if self == Self::Windows {
            let maximize = Rect::from_min_size(place.min + vec2(size.x, 0.0), size);
            let map = native::Map::new(size.y, ctx.pixels_per_point(), &taken(ctx), maximize);
            native::publish(map);
        }
    }
}

/// Moves the window by `rect`, and does what a double click on a bar does.
fn grip(ui: &Ui, rect: Rect) {
    // Nothing for Tab to stop at.
    let sense = Sense::CLICK | Sense::DRAG;
    let bar = ui.interact(rect, ui.id().with("window"), sense);
    if bar.double_clicked() {
        #[cfg(target_os = "macos")]
        mac::double_click();
    } else if bar.drag_started_by(egui::PointerButton::Primary) {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        // The system has the mouse from here on.
        ui.ctx().stop_dragging();
    }
}

/// What `question` leaves of the bar: at its left, at its right and above it.
fn beside(bar: Rect, question: Rect) -> [Rect; 3] {
    if !question.intersects(bar) {
        return [bar, Rect::NOTHING, Rect::NOTHING];
    }
    let above = Rect::from_x_y_ranges(question.x_range(), bar.top()..=question.top());
    [
        bar.with_max_x(question.left()),
        bar.with_min_x(question.right()),
        above.intersect(bar),
    ]
}

/// What takes the mouse in the header, whatever it belongs to: a drag that
/// begins anywhere else there moves the window.
#[cfg_attr(not(windows), allow(dead_code))]
fn taken(ctx: &egui::Context) -> Vec<Rect> {
    let window = ctx.content_rect();
    let bar = window.with_max_y(window.top() + height(ctx));
    ctx.viewport(|viewport| {
        let widgets = &viewport.this_pass.widgets;
        let all = widgets.layers().flat_map(|(_, widgets)| widgets.iter());
        all.filter(|widget| widget.enabled && widget.sense.interactive())
            .map(|widget| widget.interact_rect)
            // Not what lies under the whole window, as a question does.
            .filter(|rect| rect.is_positive() && rect.width() < window.width())
            .filter(|rect| rect.intersects(bar))
            .collect()
    })
}

fn draw(ui: &mut Ui, rect: Rect, button: Caption, maximized: bool) -> bool {
    let name = match button {
        Caption::Minimize => tr("Minimize"),
        Caption::Maximize if maximized => tr("Restore"),
        Caption::Maximize => tr("Maximize"),
        Caption::Close => tr("Close"),
    };
    let id = ui.id().with(name_of(button));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    widgets::automation_id_as(&response, name_of(button), name);
    let over = response.hovered();
    let (ground, pressed) = match button {
        Caption::Close => (CLOSE, CLOSE.gamma_multiply(0.8)),
        _ => (SURFACE_HOVER, SURFACE_HOVER.gamma_multiply(0.7)),
    };
    // At once, as Windows' own.
    if over {
        let down = response.is_pointer_button_down_on();
        let color = if down { pressed } else { ground };
        ui.painter().rect_filled(rect, 0.0, CANVAS.blend(color));
    }
    let color = match (over, ui.input(|input| input.focused)) {
        (true, _) => TEXT,
        (false, true) => TEXT_MUTED,
        (false, false) => TEXT_FAINT,
    };
    paint(ui.painter(), rect, button, maximized, color);
    let point = point(ui.ctx());
    widgets::focus_ring(ui, &response, rect.shrink(3.0 * point), 6.0 * point);
    response.clicked()
}

fn name_of(button: Caption) -> &'static str {
    match button {
        Caption::Minimize => "window-minimize",
        Caption::Maximize => "window-maximize",
        Caption::Close => "window-close",
    }
}

/// The signs Windows has, ten points large and a pixel thin.
fn paint(painter: &egui::Painter, rect: Rect, button: Caption, maximized: bool, color: Color32) {
    let pixel = 1.0 / painter.pixels_per_point();
    let point = point(painter.ctx());
    let vec2 = |x: f32, y: f32| egui::vec2(x, y) * point;
    let thick = pixel.max(point);
    let stroke = Stroke::new(thick, color);
    let snap = |at: egui::Pos2| pos2((at.x / pixel).round(), (at.y / pixel).round()) * pixel;
    let sign = Rect::from_min_size(snap(rect.center() - vec2(5.0, 5.0)), vec2(10.0, 10.0));
    let square = |rect: Rect| {
        painter.rect_stroke(rect, 1.5 * point, stroke, StrokeKind::Inside);
    };
    match button {
        Caption::Minimize => {
            let line = egui::vec2(sign.width(), thick);
            let line = Rect::from_min_size(snap(sign.left_center()), line);
            painter.rect_filled(line, 0.0, color);
        }
        Caption::Maximize if maximized => {
            square(Rect::from_min_max(
                sign.min + vec2(0.0, 2.0),
                sign.max - vec2(2.0, 0.0),
            ));
            // The one behind shows its upper right.
            let behind = [
                sign.min + vec2(2.0, 0.5),
                sign.right_top() + vec2(-1.5, 0.5),
                sign.right_top() + vec2(-0.5, 1.5),
                sign.right_bottom() + vec2(-0.5, -2.0),
            ];
            painter.line(behind.to_vec(), stroke);
        }
        Caption::Maximize => square(sign),
        Caption::Close => {
            let sign = sign.shrink(0.5 * point);
            painter.line_segment([sign.left_top(), sign.right_bottom()], stroke);
            painter.line_segment([sign.right_top(), sign.left_bottom()], stroke);
        }
    }
}
