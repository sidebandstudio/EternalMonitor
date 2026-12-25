//! The app's header is the window's bar. On Windows it has the three buttons
//! at its end, on a Mac the system's own at its start.

use eframe::egui::{self, pos2, vec2, Color32, Rect, Sense, Stroke, StrokeKind, Ui};

use super::theme::{BORDER_STRONG, CANVAS, SURFACE_HOVER, TEXT, TEXT_FAINT, TEXT_MUTED};
use super::widgets;
use crate::i18n::tr;

#[cfg(windows)]
mod native;

/// How high the header is.
pub(super) const HEIGHT: f32 = 44.0;
/// One of the three buttons at its end, as wide as Windows' own.
const BUTTON: f32 = 46.0;
/// The red Windows has under the pointer at Close.
const CLOSE: Color32 = Color32::from_rgb(196, 43, 28);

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
    /// The same in a picture. `true` for a maximized window.
    Pictured(bool),
}

impl Bar {
    pub(super) fn set_up(cc: &eframe::CreationContext<'_>) -> Self {
        #[cfg(windows)]
        {
            native::set_up(cc);
            Self::Windows
        }
        #[cfg(not(windows))]
        {
            let _ = cc;
            Self::System
        }
    }

    /// The room the buttons take at the header's end.
    pub(super) fn end(self) -> f32 {
        match self.has_buttons() {
            true => 3.0 * BUTTON,
            false => 0.0,
        }
    }

    fn has_buttons(self) -> bool {
        match self {
            Self::System => false,
            // Not with high contrast.
            #[cfg(windows)]
            Self::Windows => native::is_ours(),
            Self::Pictured(_) => true,
        }
    }

    fn is_maximized(self) -> bool {
        match self {
            Self::System => false,
            #[cfg(windows)]
            Self::Windows => native::is_maximized(),
            Self::Pictured(maximized) => maximized,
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
        let place = Rect::from_min_max(
            pos2(window.right() - self.end(), window.top()),
            pos2(window.right(), window.top() + HEIGHT),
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
                    let at = place.min + vec2(n as f32 * BUTTON, 0.0);
                    let rect = Rect::from_min_size(at, vec2(BUTTON, HEIGHT));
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
            let maximize = Rect::from_min_size(place.min + vec2(BUTTON, 0.0), vec2(BUTTON, HEIGHT));
            let map = native::Map::new(HEIGHT, ctx.pixels_per_point(), &taken(ctx), maximize);
            native::publish(map);
        }
    }
}

/// What takes the mouse in the header, whatever it belongs to: a drag that
/// begins anywhere else there moves the window.
#[cfg_attr(not(windows), allow(dead_code))]
fn taken(ctx: &egui::Context) -> Vec<Rect> {
    let window = ctx.content_rect();
    let bar = window.with_max_y(window.top() + HEIGHT);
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
    widgets::focus_ring(ui, &response, rect.shrink(3.0), 6.0);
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
    let thick = pixel.max(1.0);
    let stroke = Stroke::new(thick, color);
    let snap = |at: egui::Pos2| pos2((at.x / pixel).round(), (at.y / pixel).round()) * pixel;
    let sign = Rect::from_min_size(snap(rect.center() - vec2(5.0, 5.0)), vec2(10.0, 10.0));
    let square = |rect: Rect| {
        painter.rect_stroke(rect, 1.5, stroke, StrokeKind::Inside);
    };
    match button {
        Caption::Minimize => {
            let line = Rect::from_min_size(snap(sign.left_center()), vec2(sign.width(), thick));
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
            let sign = sign.shrink(0.5);
            painter.line_segment([sign.left_top(), sign.right_bottom()], stroke);
            painter.line_segment([sign.right_top(), sign.left_bottom()], stroke);
        }
    }
}
