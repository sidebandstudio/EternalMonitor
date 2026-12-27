//! The small moving pictures of What's new, drawn from the parts of the desk.
//! Each plays three times and then rests at its end, where it also is with
//! reduced motion. They show and say nothing that the text beside them does
//! not say.

use eframe::egui::{
    self, emath, epaint::CubicBezierShape, vec2, Color32, Painter, Pos2, Rect, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};

use super::desk;
use super::icons::{self, Icon};
use super::theme::*;
use super::widgets;
use crate::whats_new::Scene;

/// What the scenes are drawn in, scaled to their place.
const SPACE: Vec2 = vec2(480.0, 268.0);
const LASTS: f64 = 5.2;
const PLAYS: f64 = 3.0;
const FADE: f32 = 0.22;

pub(super) fn size(width: f32) -> Vec2 {
    SPACE * (width / SPACE.x)
}

/// `since`: how long ago the scene began.
pub(super) fn show(ui: &Ui, rect: Rect, scene: Scene, since: f64) {
    let painter = ui.painter_at(rect);
    painter.rect(
        rect,
        14.0,
        mix(CANVAS, SURFACE, 70),
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    desk::glow(&painter, rect, 1.0);
    let still = widgets::moving(ui.ctx(), 1.0) == 0.0;
    let over = still || since >= LASTS * PLAYS;
    let (t, shown) = if over {
        (LASTS as f32, 1.0)
    } else {
        ui.ctx().request_repaint();
        let t = (since % LASTS) as f32;
        let last = since >= LASTS * (PLAYS - 1.0);
        let left = if last { 1.0 } else { LASTS as f32 - t };
        (t, (t / FADE).min(left / FADE).clamp(0.0, 1.0))
    };
    let mut painter = painter.with_clip_rect(rect.shrink(1.0).intersect(ui.clip_rect()));
    painter.multiply_opacity(shown);
    let stage = Stage {
        painter,
        corner: rect.min,
        k: rect.width() / SPACE.x,
        t,
    };
    match scene {
        Scene::Desk => stage.desk(),
        Scene::Fix => stage.fix(),
        Scene::Iphone => stage.iphone(),
        Scene::Buttons => stage.buttons(),
        Scene::Cable => stage.cable(),
        Scene::Other => {}
    }
}

struct Stage {
    painter: Painter,
    corner: Pos2,
    /// Points per unit of [`SPACE`].
    k: f32,
    /// Seconds into this play.
    t: f32,
}

impl Stage {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.corner + vec2(x, y) * self.k
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.at(x, y), vec2(w, h) * self.k)
    }

    /// 0 before `from` and 1 after `to`, slow at both ends.
    fn part(&self, from: f32, to: f32) -> f32 {
        emath::easing::cubic_in_out(((self.t - from) / (to - from)).clamp(0.0, 1.0))
    }

    fn faded(&self, shown: f32) -> Painter {
        let mut painter = self.painter.clone();
        painter.multiply_opacity(shown);
        painter
    }

    fn monitor(&self, rect: Rect) {
        desk::paint_monitor(&self.painter, rect, 1.1 * self.k, true);
    }

    /// An iPad or iPhone. `lit`: how much of its picture is there.
    fn device(&self, rect: Rect, radius: f32, lit: f32, picture: impl FnOnce(&Painter, Rect)) {
        let radius = radius * self.k;
        self.painter
            .rect_filled(rect, radius, Color32::from_rgb(13, 13, 15));
        picture(&self.faded(lit), rect.shrink(4.0 * self.k));
        let frame = Color32::from_rgb(51, 52, 58).lerp_to_gamma(Color32::from_rgb(61, 63, 51), lit);
        let line = Stroke::new(5.0 * self.k, frame);
        self.painter
            .rect_stroke(rect, radius, line, StrokeKind::Inside);
        let ring = Stroke::new(1.5 * self.k, ACCENT.gamma_multiply(0.45 * lit));
        self.painter
            .rect_stroke(rect, radius, ring, StrokeKind::Outside);
    }

    /// A finger or the mouse, pressed while `pressed` is 1.
    fn finger(&self, at: Pos2, shown: f32, pressed: f32) {
        let radius = egui::lerp(13.0..=9.0, pressed) * self.k;
        let fill = Color32::WHITE.gamma_multiply(shown * egui::lerp(0.28..=0.55, pressed));
        let line = Stroke::new(1.5 * self.k, Color32::WHITE.gamma_multiply(0.8 * shown));
        self.painter.circle(at, radius, fill, line);
    }

    fn window(&self, rect: Rect) {
        let unit = rect.width() / 40.0;
        let shadow = rect.translate(vec2(0.0, 1.5 * unit)).expand(0.6 * unit);
        self.painter
            .rect_filled(shadow, 2.4 * unit, Color32::from_black_alpha(90));
        self.painter
            .rect_filled(rect, 2.0 * unit, Color32::from_rgb(244, 242, 236));
        let ink = Color32::from_rgb(38, 40, 44);
        for (y, w, h, strength) in [
            (4.0, 15.0, 3.0, 1.0),
            (11.0, 32.0, 1.5, 0.4),
            (15.0, 32.0, 1.5, 0.4),
            (19.0, 25.0, 1.5, 0.4),
        ] {
            let line = Rect::from_min_size(rect.min + vec2(4.0, y) * unit, vec2(w, h) * unit);
            self.painter
                .rect_filled(line, 0.6 * unit, ink.gamma_multiply(strength));
        }
    }

    /// The iPad goes to its side of the monitor, and a window follows.
    fn desk(&self) {
        let monitor = self.rect(136.0, 66.0, 208.0, 128.0);
        self.monitor(monitor);
        let went = self.part(0.6, 1.8);
        let x = egui::lerp(10.0..=360.0, went);
        let lift = (went * std::f32::consts::PI).sin();
        let ipad = self.rect(x, 98.0 - 62.0 * lift, 110.0, 80.0);
        self.device(ipad, 9.0, 1.0, |painter, screen| {
            desk::paint_second(painter, screen, 0.0);
        });
        let moved = self.part(2.7, 3.8);
        let from = self.rect(202.0, 100.0, 76.0, 54.0);
        let to = self.rect(385.0, 115.0, 60.0, 45.0);
        let window = Rect::from_min_max(
            from.min + (to.min - from.min) * moved,
            from.max + (to.max - from.max) * moved,
        );
        self.window(window);
        let holds = |from: f32, to: f32| {
            let shown = self.part(from - 0.35, from - 0.1) - self.part(to + 0.15, to + 0.4);
            (shown, self.part(from - 0.1, from) - self.part(to, to + 0.1))
        };
        let (shown, pressed) = holds(0.6, 1.8);
        self.finger(ipad.center() + vec2(0.0, 12.0) * self.k, shown, pressed);
        let (shown, pressed) = holds(2.7, 3.8);
        self.finger(
            window.center_top() + vec2(10.0, 7.0) * self.k,
            shown,
            pressed,
        );
    }

    /// It looks at one thing after the other, and the picture is back.
    fn fix(&self) {
        let card = self.rect(34.0, 46.0, 216.0, 176.0);
        self.painter.rect(
            card,
            12.0 * self.k,
            SURFACE,
            Stroke::new(1.0, BORDER),
            StrokeKind::Inside,
        );
        let rows = [(0.5, 1.1, 84.0), (1.2, 2.6, 112.0), (2.7, 3.3, 66.0)];
        for (n, (from, to, width)) in rows.into_iter().enumerate() {
            let y = 75.0 + n as f32 * 59.0;
            if n > 0 {
                let line = Stroke::new(1.0, BORDER);
                let ends = card.x_range().shrink(14.0 * self.k);
                self.painter.hline(ends, self.at(0.0, y - 29.5).y, line);
            }
            let sign = Rect::from_center_size(self.at(66.0, y), Vec2::splat(18.0 * self.k));
            let done = self.part(to, to + 0.2);
            // The second one needs a repair.
            let wrong = if n == 1 {
                self.part(1.6, 1.75) * (1.0 - done)
            } else {
                0.0
            };
            let looks = self.part(from, from + 0.15) * (1.0 - done) * (1.0 - wrong);
            if looks > 0.0 {
                let start = self.t * 5.0;
                let arc = (0..=18)
                    .map(|step| {
                        let angle = start + step as f32 / 18.0 * 4.4;
                        sign.center() + Vec2::angled(angle) * 7.0 * self.k
                    })
                    .collect();
                let line = Stroke::new(1.8 * self.k, TEXT_MUTED.gamma_multiply(looks));
                self.painter.add(Shape::line(arc, line));
            }
            icons::paint(
                &self.painter,
                sign,
                Icon::Warning,
                WARNING.gamma_multiply(wrong),
            );
            icons::paint(
                &self.painter,
                sign,
                Icon::Check,
                ACCENT.gamma_multiply(done),
            );
            let text = self.rect(92.0, y - 4.0, width, 8.0);
            let color = SURFACE_HOVER.lerp_to_gamma(BORDER_STRONG, done);
            self.painter.rect_filled(text, 4.0 * self.k, color);
        }
        let back = self.part(3.5, 4.0);
        let ipad = self.rect(288.0, 76.0, 158.0, 116.0);
        self.device(ipad, 12.0, back, |painter, screen| {
            desk::paint_second(painter, screen, 1.0);
        });
        let gone = 1.0 - self.part(3.3, 3.5);
        icons::paint(
            &self.painter,
            Rect::from_center_size(ipad.center(), Vec2::splat(30.0 * self.k)),
            Icon::Warning,
            WARNING.gamma_multiply(gone),
        );
    }

    /// An iPhone beside the monitor: one more screen, then buttons.
    fn iphone(&self) {
        self.monitor(self.rect(48.0, 58.0, 226.0, 140.0));
        let came = self.part(0.3, 1.0);
        let phone = self.rect(334.0, 32.0 + 40.0 * (1.0 - came), 98.0, 202.0);
        let stage = Stage {
            painter: self.faded(came),
            ..*self
        };
        let buttons = self.part(2.6, 3.0);
        stage.device(phone, 17.0, self.part(0.9, 1.3), |painter, screen| {
            desk::paint_second(painter, screen, 1.2);
            if buttons > 0.0 {
                let mut over = painter.clone();
                over.multiply_opacity(buttons);
                over.rect_filled(screen, 12.0 * self.k, Color32::from_rgb(13, 13, 15));
                desk::paint_buttons(&over, screen.shrink2(vec2(6.0, 14.0) * self.k));
            }
        });
        let island = Rect::from_center_size(
            phone.center_top() + vec2(0.0, 13.0) * self.k,
            vec2(28.0, 8.0) * self.k,
        );
        stage
            .painter
            .rect_filled(island, 4.0 * self.k, Color32::BLACK);
    }

    /// One tap on the iPad turns the microphone off on the computer, another
    /// one on again.
    fn buttons(&self) {
        let monitor = self.rect(36.0, 58.0, 230.0, 142.0);
        self.monitor(monitor);
        let off = self.part(1.2, 1.4) - self.part(3.4, 3.6);
        let ipad = self.rect(300.0, 72.0, 150.0, 114.0);
        let mut first = Rect::NOTHING;
        self.device(ipad, 12.0, 1.0, |painter, screen| {
            let inside = screen.shrink(7.0 * self.k);
            let step = vec2(inside.width() / 3.0, inside.height() / 2.0);
            let icons = [
                Icon::Microphone,
                Icon::Speaker,
                Icon::Play,
                Icon::Globe,
                Icon::Folder,
                Icon::Keys,
            ];
            for (n, icon) in icons.into_iter().enumerate() {
                let at = inside.min + vec2((n % 3) as f32 * step.x, (n / 3) as f32 * step.y);
                let button = Rect::from_min_size(at, step).shrink(3.5 * self.k);
                let on = if n == 0 { off } else { 0.0 };
                let fill = SURFACE_HOVER.lerp_to_gamma(ACCENT, on);
                painter.rect_filled(button, 7.0 * self.k, fill);
                let sign = Rect::from_center_size(button.center(), Vec2::splat(18.0 * self.k));
                let icon = if on > 0.5 { Icon::Muted } else { icon };
                icons::paint(painter, sign, icon, TEXT.lerp_to_gamma(ON_ACCENT, on));
                if n == 0 {
                    first = button;
                }
            }
        });
        let said = self.part(1.25, 1.5) - self.part(4.5, 4.8);
        let pill = Rect::from_center_size(
            monitor.center_bottom() - vec2(0.0, 26.0) * self.k,
            vec2(46.0, 28.0) * self.k,
        );
        let over = self.faded(said);
        over.rect(
            pill,
            9.0 * self.k,
            Color32::from_rgb(17, 17, 19),
            Stroke::new(1.0, BORDER_STRONG),
            StrokeKind::Inside,
        );
        let (icon, color) = if off > 0.5 {
            (Icon::Muted, ACCENT)
        } else {
            (Icon::Microphone, TEXT)
        };
        let sign = Rect::from_center_size(pill.center(), Vec2::splat(17.0 * self.k));
        icons::paint(&over, sign, icon, color);
        for tap in [1.2, 3.4] {
            let shown = self.part(tap - 0.6, tap - 0.25) - self.part(tap + 0.3, tap + 0.6);
            let pressed = self.part(tap - 0.15, tap) - self.part(tap + 0.05, tap + 0.2);
            self.finger(first.center() + vec2(4.0, 8.0) * self.k, shown, pressed);
        }
    }

    /// The cable goes in, and the picture comes.
    fn cable(&self) {
        let monitor = self.rect(44.0, 48.0, 208.0, 128.0);
        self.monitor(monitor);
        let ipad = self.rect(318.0, 72.0, 126.0, 92.0);
        let plugged = self.part(0.5, 1.3);
        let end = ipad.center_bottom() + vec2(0.0, egui::lerp(46.0..=0.0, plugged)) * self.k;
        let start = self.at(148.0, 194.0);
        let line = CubicBezierShape::from_points_stroke(
            [
                start,
                start + vec2(70.0, 62.0) * self.k,
                end + vec2(-10.0, 66.0) * self.k,
                end + vec2(0.0, 12.0) * self.k,
            ],
            false,
            Color32::TRANSPARENT,
            Stroke::new(3.0 * self.k, Color32::from_rgb(92, 94, 102)),
        );
        let runs = self.part(1.4, 2.2);
        let spark = line.sample(runs);
        self.painter.add(line);
        if runs > 0.0 && runs < 1.0 {
            self.painter
                .circle_filled(spark, 8.0 * self.k, ACCENT.gamma_multiply(0.2));
            self.painter.circle_filled(spark, 3.6 * self.k, ACCENT);
        }
        let plug = Rect::from_center_size(end + vec2(0.0, 6.0) * self.k, vec2(11.0, 14.0) * self.k);
        self.painter
            .rect_filled(plug, 2.5 * self.k, Color32::from_rgb(206, 208, 214));
        self.device(ipad, 10.0, self.part(2.2, 2.7), |painter, screen| {
            desk::paint_second(painter, screen, 1.0);
        });
    }
}
