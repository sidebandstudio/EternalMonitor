//! Line icons painted on a 16-point grid, so they stay crisp at any scale.

use std::f32::consts::PI;

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Display,
    Activity,
    Copy,
    Check,
    Refresh,
    Stop,
    Play,
    Plug,
    Speaker,
    Lock,
    Tablet,
    Warning,
    External,
    Logs,
    Download,
    Chevron,
    Mail,
    Help,
    Gear,
    Back,
    Scan,
    Turn,
    Cross,
    Undo,
    Forward,
    Fit,
    Pencil,
    Plus,
    Grid,
    Microphone,
    Muted,
    Music,
    Next,
    Previous,
    Keys,
    Folder,
    Globe,
    Paste,
    Save,
    Search,
    Camera,
    Record,
    Live,
    Scene,
    Chat,
    Game,
    Star,
    Heart,
    Lightning,
    /// Something new.
    Spark,
    /// Something better than before.
    Up,
}

impl Icon {
    /// The window's drawing for one of [`crate::deck::source::SYMBOLS`].
    pub fn of_button(symbol: &str) -> Self {
        match symbol {
            "volume" => Self::Speaker,
            "muted" => Self::Muted,
            "microphone" => Self::Microphone,
            "music" => Self::Music,
            "play" => Self::Play,
            "next" => Self::Next,
            "back" => Self::Previous,
            "keys" => Self::Keys,
            "folder" => Self::Folder,
            "web" => Self::Globe,
            "copy" => Self::Copy,
            "paste" => Self::Paste,
            "undo" => Self::Undo,
            "save" => Self::Save,
            "search" => Self::Search,
            "add" => Self::Plus,
            "close" => Self::Cross,
            "reload" => Self::Refresh,
            "full_screen" => Self::Fit,
            "camera" => Self::Camera,
            "record" => Self::Record,
            "live" => Self::Live,
            "scene" => Self::Scene,
            "chat" => Self::Chat,
            "mail" => Self::Mail,
            "game" => Self::Game,
            "star" => Self::Star,
            "heart" => Self::Heart,
            "lightning" => Self::Lightning,
            _ => Self::Grid,
        }
    }
}

/// Paint `icon` centred in `rect`.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let unit = rect.width().min(rect.height()) / 16.0;
    let origin = rect.center() - vec2(8.0, 8.0) * unit;
    let p = |x: f32, y: f32| pos2(origin.x + x * unit, origin.y + y * unit);
    let r = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(p(x0, y0), p(x1, y1));
    let stroke = Stroke::new((1.45 * unit).max(1.1), color);
    let line = |points: Vec<Pos2>| painter.add(Shape::line(points, stroke));
    let outline = |rect: Rect, radius: f32| {
        painter.rect_stroke(rect, radius * unit, stroke, StrokeKind::Middle);
    };
    let arc = |cx: f32, cy: f32, radius: f32, from: f32, to: f32| -> Vec<Pos2> {
        let steps = 20;
        (0..=steps)
            .map(|i| {
                let a = (from + (to - from) * i as f32 / steps as f32) * PI / 180.0;
                p(cx + radius * a.cos(), cy + radius * a.sin())
            })
            .collect()
    };

    match icon {
        Icon::Display => {
            outline(r(1.5, 2.5, 14.5, 11.5), 1.8);
            line(vec![p(8.0, 11.5), p(8.0, 14.0)]);
            line(vec![p(5.0, 14.0), p(11.0, 14.0)]);
        }
        Icon::Activity => {
            line(vec![
                p(1.5, 8.5),
                p(4.5, 8.5),
                p(6.5, 3.0),
                p(9.5, 13.0),
                p(11.5, 8.5),
                p(14.5, 8.5),
            ]);
        }
        Icon::Copy => {
            outline(r(5.5, 5.5, 14.0, 14.0), 1.8);
            line(vec![p(2.0, 10.5), p(2.0, 3.5), p(3.5, 2.0), p(10.5, 2.0)]);
        }
        Icon::Check => {
            line(vec![p(2.8, 8.4), p(6.4, 12.0), p(13.2, 4.2)]);
        }
        Icon::Refresh => {
            let points = arc(8.0, 8.0, 5.6, -30.0, 255.0);
            let end = points[0];
            line(points);
            // Arrow head at the start of the arc, pointing clockwise-back.
            line(vec![
                end + vec2(-3.4, 0.2) * unit,
                end,
                end + vec2(0.4, -3.4) * unit,
            ]);
        }
        Icon::Stop => {
            painter.rect_filled(
                r(3.8, 3.8, 12.2, 12.2),
                CornerRadius::same((1.8 * unit) as u8),
                color,
            );
        }
        Icon::Play => {
            painter.add(Shape::convex_polygon(
                vec![p(4.5, 2.8), p(13.0, 8.0), p(4.5, 13.2)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Plug => {
            outline(r(4.0, 5.5, 12.0, 10.8), 2.0);
            line(vec![p(6.4, 2.0), p(6.4, 5.5)]);
            line(vec![p(9.6, 2.0), p(9.6, 5.5)]);
            line(vec![p(8.0, 10.8), p(8.0, 14.5)]);
        }
        Icon::Speaker => {
            painter.add(Shape::closed_line(
                vec![
                    p(1.8, 6.0),
                    p(4.6, 6.0),
                    p(8.2, 2.8),
                    p(8.2, 13.2),
                    p(4.6, 10.0),
                    p(1.8, 10.0),
                ],
                stroke,
            ));
            line(arc(8.2, 8.0, 3.2, -45.0, 45.0));
            line(arc(8.2, 8.0, 6.0, -48.0, 48.0));
        }
        Icon::Lock => {
            outline(r(3.0, 7.0, 13.0, 14.5), 2.0);
            let mut shackle = vec![p(5.0, 7.0)];
            shackle.extend(arc(8.0, 5.2, 3.0, 180.0, 360.0));
            shackle.push(p(11.0, 7.0));
            line(shackle);
            painter.circle_filled(p(8.0, 10.7), 1.1 * unit, color);
        }
        Icon::Tablet => {
            outline(r(3.2, 1.5, 12.8, 14.5), 2.0);
            line(vec![p(7.0, 12.2), p(9.0, 12.2)]);
        }
        Icon::Warning => {
            painter.add(Shape::closed_line(
                vec![p(8.0, 1.8), p(14.8, 13.8), p(1.2, 13.8)],
                stroke,
            ));
            line(vec![p(8.0, 6.0), p(8.0, 9.6)]);
            painter.circle_filled(p(8.0, 11.7), 1.0 * unit, color);
        }
        Icon::External => {
            line(vec![p(6.0, 10.0), p(13.0, 3.0)]);
            line(vec![p(8.2, 3.0), p(13.0, 3.0), p(13.0, 7.8)]);
            line(vec![
                p(11.0, 10.0),
                p(11.0, 13.0),
                p(3.0, 13.0),
                p(3.0, 5.0),
                p(6.0, 5.0),
            ]);
        }
        Icon::Logs => {
            outline(r(3.0, 1.5, 13.0, 14.5), 1.8);
            for y in [5.0, 8.0, 11.0] {
                line(vec![p(5.6, y), p(10.4, y)]);
            }
        }
        Icon::Spark => {
            for (x, y) in [(6.0, 0.0), (0.0, 6.0), (4.2, 4.2), (4.2, -4.2)] {
                line(vec![p(8.0 - x, 8.0 - y), p(8.0 + x, 8.0 + y)]);
            }
        }
        Icon::Up => {
            line(vec![p(8.0, 13.5), p(8.0, 2.5)]);
            line(vec![p(3.8, 6.7), p(8.0, 2.5), p(12.2, 6.7)]);
        }
        Icon::Chevron => {
            line(vec![p(4.0, 6.0), p(8.0, 10.0), p(12.0, 6.0)]);
        }
        Icon::Mail => {
            outline(r(1.8, 3.5, 14.2, 12.5), 1.8);
            line(vec![p(2.6, 4.6), p(8.0, 8.8), p(13.4, 4.6)]);
        }
        Icon::Download => {
            line(vec![p(8.0, 2.0), p(8.0, 10.5)]);
            line(vec![p(4.5, 7.0), p(8.0, 10.5), p(11.5, 7.0)]);
            line(vec![p(2.5, 13.5), p(13.5, 13.5)]);
        }
        Icon::Help => {
            painter.circle_stroke(p(8.0, 8.0), 6.0 * unit, stroke);
            let mut hook = arc(8.0, 6.6, 1.75, 180.0, 400.0);
            hook.push(p(8.0, 9.4));
            line(hook);
            painter.circle_filled(p(8.0, 11.3), 0.85 * unit, color);
        }
        Icon::Gear => {
            // Eight teeth: the edge steps out and in around the middle.
            let edge = (0..32)
                .map(|i| {
                    let radius = if i % 4 < 2 { 6.6 } else { 5.0 };
                    let a = (i as f32 + 0.5) * PI / 16.0;
                    p(8.0 + radius * a.cos(), 8.0 + radius * a.sin())
                })
                .collect();
            painter.add(Shape::closed_line(edge, stroke));
            painter.circle_stroke(p(8.0, 8.0), 2.1 * unit, stroke);
        }
        Icon::Back => {
            line(vec![p(9.7, 3.7), p(5.4, 8.0), p(9.7, 12.3)]);
        }
        Icon::Forward => {
            line(vec![p(6.3, 3.7), p(10.6, 8.0), p(6.3, 12.3)]);
        }
        Icon::Cross => {
            line(vec![p(3.8, 3.8), p(12.2, 12.2)]);
            line(vec![p(12.2, 3.8), p(3.8, 12.2)]);
        }
        Icon::Undo => {
            let mut hook = vec![p(3.0, 6.0), p(9.6, 6.0)];
            hook.extend(arc(9.6, 9.5, 3.5, -90.0, 90.0));
            hook.push(p(6.4, 13.0));
            line(hook);
            line(vec![p(5.9, 3.0), p(2.9, 6.0), p(5.9, 9.0)]);
        }
        Icon::Scan => {
            for (x, y) in [(2.6_f32, 2.6_f32), (13.4, 2.6), (2.6, 13.4), (13.4, 13.4)] {
                let (dx, dy) = (2.9 * (8.0 - x).signum(), 2.9 * (8.0 - y).signum());
                line(vec![p(x + dx, y), p(x, y), p(x, y + dy)]);
            }
            line(vec![p(5.6, 8.0), p(10.4, 8.0)]);
        }
        Icon::Turn => {
            outline(r(5.4, 1.8, 10.8, 9.8), 1.3);
            let mut sweep = arc(7.6, 8.8, 4.9, 180.0, 90.0);
            sweep.push(p(10.2, 13.7));
            line(sweep);
            line(vec![p(8.5, 11.9), p(10.4, 13.7), p(8.5, 15.5)]);
        }
        Icon::Pencil => {
            painter.add(Shape::closed_line(
                vec![
                    p(2.4, 13.6),
                    p(3.2, 10.2),
                    p(10.7, 2.7),
                    p(13.3, 5.3),
                    p(5.8, 12.8),
                ],
                stroke,
            ));
            line(vec![p(8.9, 4.5), p(11.5, 7.1)]);
        }
        Icon::Fit => {
            for (x, dx) in [(2.7, 3.3), (13.3, -3.3)] {
                for (y, dy) in [(2.7, 3.3), (13.3, -3.3)] {
                    line(vec![p(x + dx, y), p(x, y), p(x, y + dy)]);
                }
            }
        }
        Icon::Plus => {
            line(vec![p(8.0, 3.0), p(8.0, 13.0)]);
            line(vec![p(3.0, 8.0), p(13.0, 8.0)]);
        }
        Icon::Grid => {
            for x in [2.2, 9.0] {
                for y in [2.2, 9.0] {
                    outline(r(x, y, x + 4.8, y + 4.8), 1.3);
                }
            }
        }
        Icon::Microphone => {
            outline(r(5.6, 1.6, 10.4, 9.6), 2.4);
            line(arc(8.0, 7.2, 4.6, 0.0, 180.0));
            line(vec![p(8.0, 11.8), p(8.0, 14.4)]);
        }
        Icon::Muted => {
            painter.add(Shape::closed_line(
                vec![
                    p(1.8, 6.0),
                    p(4.6, 6.0),
                    p(8.2, 2.8),
                    p(8.2, 13.2),
                    p(4.6, 10.0),
                    p(1.8, 10.0),
                ],
                stroke,
            ));
            line(vec![p(10.8, 6.0), p(14.6, 10.0)]);
            line(vec![p(14.6, 6.0), p(10.8, 10.0)]);
        }
        Icon::Music => {
            line(vec![p(5.8, 12.0), p(5.8, 3.6), p(13.0, 2.2), p(13.0, 10.6)]);
            painter.circle_stroke(p(4.0, 12.0), 1.8 * unit, stroke);
            painter.circle_stroke(p(11.2, 10.6), 1.8 * unit, stroke);
        }
        Icon::Next | Icon::Previous => {
            let x = |x: f32| if icon == Icon::Next { x } else { 16.0 - x };
            painter.add(Shape::closed_line(
                vec![p(x(4.0), 3.4), p(x(10.8), 8.0), p(x(4.0), 12.6)],
                stroke,
            ));
            line(vec![p(x(12.8), 3.4), p(x(12.8), 12.6)]);
        }
        Icon::Keys => {
            outline(r(1.2, 3.6, 14.8, 12.4), 1.8);
            for x in [4.2, 6.8, 9.4, 12.0] {
                painter.circle_filled(p(x, 6.6), 0.75 * unit, color);
            }
            line(vec![p(5.0, 9.6), p(11.0, 9.6)]);
        }
        Icon::Folder => {
            painter.add(Shape::closed_line(
                vec![
                    p(1.8, 3.4),
                    p(6.2, 3.4),
                    p(7.8, 5.2),
                    p(14.2, 5.2),
                    p(14.2, 12.8),
                    p(1.8, 12.8),
                ],
                stroke,
            ));
        }
        Icon::Globe => {
            painter.circle_stroke(p(8.0, 8.0), 6.2 * unit, stroke);
            line(vec![p(1.8, 8.0), p(14.2, 8.0)]);
            painter.add(Shape::ellipse_stroke(
                p(8.0, 8.0),
                vec2(2.7, 6.2) * unit,
                stroke,
            ));
        }
        Icon::Paste => {
            outline(r(3.0, 3.0, 13.0, 14.4), 1.8);
            outline(r(5.8, 1.6, 10.2, 4.4), 1.0);
        }
        Icon::Save => {
            line(vec![p(8.0, 1.8), p(8.0, 9.6)]);
            line(vec![p(5.0, 6.6), p(8.0, 9.6), p(11.0, 6.6)]);
            line(vec![
                p(5.0, 4.6),
                p(2.6, 4.6),
                p(2.6, 14.0),
                p(13.4, 14.0),
                p(13.4, 4.6),
                p(11.0, 4.6),
            ]);
        }
        Icon::Search => {
            painter.circle_stroke(p(7.0, 7.0), 4.6 * unit, stroke);
            line(vec![p(10.4, 10.4), p(14.0, 14.0)]);
        }
        Icon::Camera => {
            outline(r(1.4, 4.0, 10.4, 12.0), 1.8);
            painter.add(Shape::closed_line(
                vec![p(10.4, 7.0), p(14.6, 4.6), p(14.6, 11.4), p(10.4, 9.0)],
                stroke,
            ));
        }
        Icon::Record => {
            painter.circle_stroke(p(8.0, 8.0), 6.2 * unit, stroke);
            painter.circle_filled(p(8.0, 8.0), 3.0 * unit, color);
        }
        Icon::Live => {
            painter.circle_filled(p(8.0, 8.0), 1.5 * unit, color);
            for radius in [3.6, 6.4] {
                line(arc(8.0, 8.0, radius, -45.0, 45.0));
                line(arc(8.0, 8.0, radius, 135.0, 225.0));
            }
        }
        Icon::Scene => {
            outline(r(1.4, 2.8, 8.8, 13.2), 1.4);
            outline(r(10.8, 2.8, 14.6, 7.0), 1.0);
            outline(r(10.8, 9.0, 14.6, 13.2), 1.0);
        }
        Icon::Chat => {
            painter.add(Shape::closed_line(
                vec![
                    p(1.8, 2.8),
                    p(14.2, 2.8),
                    p(14.2, 11.0),
                    p(7.4, 11.0),
                    p(4.2, 14.0),
                    p(4.2, 11.0),
                    p(1.8, 11.0),
                ],
                stroke,
            ));
        }
        Icon::Game => {
            outline(r(1.4, 4.4, 14.6, 12.0), 3.4);
            line(vec![p(5.0, 6.8), p(5.0, 9.8)]);
            line(vec![p(3.5, 8.3), p(6.5, 8.3)]);
            painter.circle_filled(p(10.2, 9.4), 0.9 * unit, color);
            painter.circle_filled(p(12.0, 7.2), 0.9 * unit, color);
        }
        Icon::Star => paint_star(painter, p(8.0, 8.4), 6.6 * unit, 0.0, color, false),
        Icon::Heart => {
            let mut heart = arc(5.0, 6.0, 3.2, 150.0, 360.0);
            heart.extend(arc(11.0, 6.0, 3.2, 180.0, 390.0));
            heart.push(p(8.0, 14.0));
            painter.add(Shape::closed_line(heart, stroke));
        }
        Icon::Lightning => {
            painter.add(Shape::closed_line(
                vec![
                    p(9.4, 1.4),
                    p(3.2, 9.2),
                    p(7.4, 9.2),
                    p(6.6, 14.6),
                    p(12.8, 6.8),
                    p(8.6, 6.8),
                ],
                stroke,
            ));
        }
    }
}

/// A five-pointed star of outer `radius` around `center`, turned by `turn`
/// radians: outlined, or filled when `filled`. Kept apart from [`paint`] so
/// the GitHub card can tilt it on hover.
pub fn paint_star(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    turn: f32,
    color: Color32,
    filled: bool,
) {
    let points: Vec<Pos2> = (0..10)
        .map(|i| {
            let r = if i % 2 == 0 { radius } else { radius * 0.45 };
            let a = turn - PI / 2.0 + i as f32 * PI / 5.0;
            center + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    if filled {
        // A star isn't convex, but every point sees the centre: fan from it.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(center, color);
        for point in &points {
            mesh.colored_vertex(*point, color);
        }
        for i in 0..10u32 {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
        }
        painter.add(Shape::mesh(mesh));
    }
    let width = (radius * 0.2).clamp(1.1, 1.6);
    painter.add(Shape::closed_line(points, Stroke::new(width, color)));
}
