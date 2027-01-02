//! The picture at the top of the home page: the PC's screens and the iPad,
//! as they stand in Windows' or macOS' display arrangement. The user drags the iPad,
//! or moves it with the arrow keys, to the side where it stands.
//!
//! Everything is placed on a [`CANVAS`] and drawn scaled to the window, and
//! moves from wherever it is to where it goes, so a change in the middle of
//! a move never jumps.

use eframe::egui::{
    self,
    emath::easing,
    pos2,
    text::{LayoutJob, TextWrapping},
    vec2, Align2, Color32, CursorIcon, FontFamily, FontId, Id, Key, Mesh, Painter, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType,
};
use qrcode::{Color as QrModule, QrCode};

use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, Dot};
use super::Platform;
use crate::arrangement::{has_left_and_right, nearest_side, FineLayout, Placement, Screen, Side};
use crate::i18n::{self, bidi, tr};

mod fine;
pub(super) use fine::Editor;

/// The size the picture is laid out on.
pub(super) const CANVAS: Vec2 = vec2(702.0, 252.0);
/// The scale above other content, where the names are left out.
pub(super) const SMALL_DESK: f32 = 0.62;
/// The edge of the QR code's white tile.
pub(super) const CODE: f32 = 172.0;
/// How long the screens take to get where they go.
const MOVE: f32 = 0.24;
const FADE: f32 = 0.14;

const FRAME: Color32 = Color32::from_rgb(43, 44, 49);
const STAND: Color32 = Color32::from_rgb(36, 37, 42);
const IPAD_FRAME: Color32 = Color32::from_rgb(51, 52, 58);
const IPAD_FRAME_LIVE: Color32 = Color32::from_rgb(61, 63, 51);
const DASHES: Color32 = Color32::from_rgb(74, 75, 82);

/// What the iPad's place shows.
#[derive(Clone, Copy)]
pub(super) enum Shows<'a> {
    /// The QR code an iPad scans.
    Code(Option<&'a PairingCode>),
    /// A dashed outline: an iPad this PC knows, not connected.
    Outline,
    /// The iPad, without a picture yet.
    Dark,
    /// More desktop, with windows `zoom` times their smallest size.
    Second { zoom: f32 },
    /// The PC's picture, whole.
    Mirror,
    /// A pen line, on both screens.
    Drawing,
    /// A page of buttons.
    Buttons,
}

pub(super) struct Desk<'a> {
    pub platform: Platform,
    pub screens: &'a [Screen],
    pub pc: &'a str,
    /// The PC has a new name since a moment ago.
    pub renamed: bool,
    pub ipad: &'a str,
    /// The iPad's width over its height, as it stands.
    pub shape: f32,
    pub shows: Shows<'a>,
    /// `None` between the monitors.
    pub side: Option<Side>,
    /// The user can move the iPad.
    pub movable: bool,
    pub live: bool,
    pub status: &'a str,
    pub status_color: Color32,
    pub status_dot: Dot,
    /// A warning mark: between the two when the iPad can't connect, on the
    /// iPad when it doesn't show what it should.
    pub mark: Option<Mark>,
    /// The monitors available to Mirror or Graphics tablet. Empty where there is
    /// nothing to choose.
    pub monitors: &'a [Monitor],
}

/// A monitor the user can select.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Monitor {
    /// As [`Screen::id`].
    pub id: (u64, u32),
    pub name: String,
    pub size: (i32, i32),
    /// The selected monitor.
    pub chosen: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Between,
    OnIpad,
}

// ── Where things go ─────────────────────────────────────────────────────────

/// Where everything stands on the canvas.
#[derive(Clone, Debug, PartialEq)]
struct Places {
    monitors: Vec<Rect>,
    ipad: Rect,
    /// The two names: their middle, or their left end beside a stack.
    names: [Pos2; 2],
    names_centred: bool,
}

/// The PC's screens, with the primary one of a usual PC until Windows has
/// been read. Screens that show the same picture have the same place, and
/// are one here.
fn monitors(screens: &[Screen]) -> Vec<Rect> {
    let own = own_screens(screens);
    if own.is_empty() {
        vec![Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0))]
    } else {
        own.iter().map(desktop).collect()
    }
}

/// The screens [`monitors`] draws, in the same order.
pub(super) fn own_screens(screens: &[Screen]) -> Vec<Screen> {
    let mut own: Vec<Screen> = Vec::new();
    for s in screens.iter().filter(|s| !s.ipad) {
        let copy = |other: &Screen| (other.left, other.top) == (s.left, s.top);
        if desktop(s).is_positive() && !own.iter().any(copy) {
            own.push(*s);
        }
    }
    own
}

/// A screen's place on Windows' desktop.
fn desktop(screen: &Screen) -> Rect {
    Rect::from_min_size(
        pos2(screen.left as f32, screen.top as f32),
        vec2(screen.width as f32, screen.height as f32),
    )
}

fn around(rects: &[Rect]) -> Rect {
    rects
        .iter()
        .fold(Rect::NOTHING, |all, rect| all.union(*rect))
}

/// `rects` scaled to fit `most`, with their middle at `middle`.
fn fitted(rects: &[Rect], most: Vec2, middle: Pos2) -> Vec<Rect> {
    let all = around(rects);
    let scale = (most.x / all.width()).min(most.y / all.height());
    rects
        .iter()
        .map(|rect| {
            Rect::from_center_size(
                middle + (rect.center() - all.center()) * scale,
                rect.size() * scale,
            )
        })
        .collect()
}

/// A tablet beside the monitors: `shape` is its width over its height, and
/// its long side is `long` next to a monitor of a usual size, less next to
/// smaller drawn ones.
fn tablet(shape: f32, long: f32, monitors: &[Rect]) -> Vec2 {
    let widest = monitors.iter().map(Rect::width).fold(0.0, f32::max);
    let long = long * (widest / 252.0).clamp(0.6, 1.0);
    if shape >= 1.0 {
        vec2(long, long / shape)
    } else {
        vec2(long * shape, long)
    }
}

/// How far the iPad's middle is from the middle of several screens, across
/// the edge it stands at, in canvas points: which of them it is next to.
/// Beside a single screen it is always drawn at its middle.
fn along(screens: &[Screen], side: Side, drawn: Rect) -> f32 {
    let own = monitors(screens);
    let Some(ipad) = screens.iter().find(|screen| screen.ipad) else {
        return 0.0;
    };
    if own.len() < 2 {
        return 0.0;
    }
    let all = around(&own);
    let middle = pos2(
        (ipad.left + ipad.right()) as f32 / 2.0,
        (ipad.top + ipad.bottom()) as f32 / 2.0,
    );
    match side {
        Side::Left | Side::Right => {
            (middle.y - all.center().y).clamp(-all.height() / 2.0, all.height() / 2.0)
                * drawn.height()
                / all.height()
        }
        Side::Above | Side::Below => {
            (middle.x - all.center().x).clamp(-all.width() / 2.0, all.width() / 2.0) * drawn.width()
                / all.width()
        }
    }
}

/// The desk with the iPad on `side`.
fn places(screens: &[Screen], shape: f32, side: Side) -> Places {
    let own = monitors(screens);
    let centre = CANVAS.x / 2.0;
    match side {
        Side::Left | Side::Right => {
            let most = vec2(if own.len() > 1 { 420.0 } else { 270.0 }, 150.0);
            let drawn = fitted(&own, most, pos2(0.0, 113.0));
            let all = around(&drawn);
            let size = tablet(shape, 148.0, &drawn);
            let left = centre - (all.width() + 18.0 + size.x) / 2.0;
            let (monitors_x, ipad_x) = if side == Side::Right {
                (left, left + all.width() + 18.0)
            } else {
                (left + size.x + 18.0, left)
            };
            let drawn: Vec<Rect> = drawn
                .iter()
                .map(|rect| rect.translate(vec2(monitors_x - all.left(), 0.0)))
                .collect();
            let all = around(&drawn);
            // A tablet stands a little lower than a monitor.
            let low = if own.len() > 1 { 0.0 } else { 9.0 };
            let middle = (all.center().y + low + along(screens, side, all))
                .clamp(34.0 + size.y / 2.0, 206.0 - size.y / 2.0);
            let ipad = Rect::from_min_size(pos2(ipad_x, middle - size.y / 2.0), size);
            Places {
                names: [pos2(all.center().x, 225.0), pos2(ipad.center().x, 225.0)],
                monitors: drawn,
                ipad,
                names_centred: true,
            }
        }
        Side::Above | Side::Below => {
            let drawn = fitted(&own, vec2(320.0, 104.0), pos2(centre, 0.0));
            let all = around(&drawn);
            let size = tablet(shape, 112.0, &drawn);
            // Both, the monitor's stand and the space between them.
            let height = size.y + 12.0 + all.height() + 19.0;
            let top = (CANVAS.y - height) / 2.0;
            let (monitors_y, ipad_y) = if side == Side::Above {
                (top + size.y + 12.0, top)
            } else {
                (top, top + all.height() + 31.0)
            };
            let drawn: Vec<Rect> = drawn
                .iter()
                .map(|rect| rect.translate(vec2(0.0, monitors_y - all.top())))
                .collect();
            let all = around(&drawn);
            let middle = centre + along(screens, side, all);
            let ipad = Rect::from_min_size(pos2(middle - size.x / 2.0, ipad_y), size);
            let beside = |rect: Rect| pos2(rect.right() + 20.0, rect.center().y);
            Places {
                names: [beside(all), beside(ipad)],
                monitors: drawn,
                ipad,
                names_centred: false,
            }
        }
    }
}

/// The desk with the iPad between the monitors, all as large as Windows has
/// them.
fn places_between(screens: &[Screen], ipad: &Screen) -> Places {
    let mut all = monitors(screens);
    all.push(desktop(ipad));
    let row = has_left_and_right(screens);
    // Under a row there are the names, under a stack only its stand.
    let (most, middle) = if row {
        (vec2(586.0, 150.0), 113.0)
    } else {
        (vec2(320.0, 200.0), 117.0)
    };
    let mut drawn = fitted(&all, most, pos2(CANVAS.x / 2.0, middle));
    let right = around(&drawn).right() + 20.0;
    // Windows leaves no space between them.
    let ipad = drawn.pop().expect("the iPad, last").shrink(4.0);
    let names = if row {
        let left = drawn.iter().filter(|rect| rect.right() <= ipad.left());
        let left = left.fold(Rect::NOTHING, |all, rect| all.union(*rect));
        [pos2(left.center().x, 225.0), pos2(ipad.center().x, 225.0)]
    } else {
        // At the monitor furthest from the iPad's own name.
        let away = |rect: &&Rect| (rect.center().y - ipad.center().y).abs();
        let monitor = drawn.iter().max_by(|a, b| away(a).total_cmp(&away(b)));
        let y = monitor.map_or(middle, |rect| rect.center().y);
        [pos2(right, y), pos2(right, ipad.center().y)]
    };
    Places {
        monitors: drawn,
        ipad,
        names,
        names_centred: row,
    }
}

/// The desk with the QR code where the iPad goes.
fn places_with_code(screens: &[Screen]) -> Places {
    let own = monitors(screens);
    let most = vec2(if own.len() > 1 { 380.0 } else { 264.0 }, 146.0);
    let drawn = fitted(&own, most, pos2(0.0, 113.0));
    let all = around(&drawn);
    let left = (CANVAS.x - (all.width() + 40.0 + CODE)) / 2.0;
    let drawn: Vec<Rect> = drawn
        .iter()
        .map(|rect| rect.translate(vec2(left - all.left(), 0.0)))
        .collect();
    let code = Rect::from_min_size(pos2(left + all.width() + 40.0, 40.0), vec2(CODE, CODE));
    Places {
        names: [
            pos2(left + all.width() / 2.0, 221.0),
            pos2(code.center().x, 231.0),
        ],
        monitors: drawn,
        ipad: code,
        names_centred: true,
    }
}

/// The desk while the user holds the iPad at `pointer`: the PC small in the
/// middle, with room on every side.
fn places_held(screens: &[Screen], shape: f32, pointer: Pos2) -> Places {
    let drawn = fitted(
        &monitors(screens),
        vec2(150.0, 78.0),
        (CANVAS / 2.0).to_pos2(),
    );
    let size = tablet(shape, 84.0, &[Rect::from_min_size(Pos2::ZERO, CANVAS)]);
    Places {
        monitors: drawn,
        ipad: Rect::from_center_size(pointer, size),
        names: [Pos2::ZERO; 2],
        names_centred: true,
    }
}

/// Where the iPad can be put down.
const SPOTS: [(Side, Pos2); 4] = [
    (Side::Left, pos2(233.0, 126.0)),
    (Side::Right, pos2(469.0, 126.0)),
    (Side::Above, pos2(351.0, 47.0)),
    (Side::Below, pos2(351.0, 217.0)),
];

fn side_at(pointer: Pos2) -> Side {
    let from = pointer - CANVAS / 2.0;
    nearest_side(from.x, from.y, 1.0, 0.62)
}

// ── Motion ──────────────────────────────────────────────────────────────────

/// A rectangle on its way from where it was to where it goes.
#[derive(Clone, Copy, Debug)]
struct Moving {
    from: Rect,
    to: Rect,
    since: f64,
}

impl Moving {
    fn at(rect: Rect) -> Self {
        Self {
            from: rect,
            to: rect,
            since: f64::NEG_INFINITY,
        }
    }

    fn now(&self, time: f64, seconds: f32) -> Rect {
        let part = if seconds > 0.0 {
            ((time - self.since) as f32 / seconds).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if part >= 1.0 {
            return self.to;
        }
        let eased = easing::exponential_out(part);
        Rect::from_min_max(
            self.from.min.lerp(self.to.min, eased),
            self.from.max.lerp(self.to.max, eased),
        )
    }

    /// Head for `to` from wherever it is now.
    fn go(&mut self, to: Rect, time: f64, seconds: f32) {
        if self.to != to {
            *self = Self {
                from: self.now(time, seconds),
                to,
                since: time,
            };
        }
    }

    /// Under the pointer at once; only its size still changes.
    fn hold(&mut self, to: Rect, time: f64, seconds: f32) {
        if (self.to.size() - to.size()).length() > 0.01 {
            self.go(to, time, seconds);
        }
        self.from = Rect::from_center_size(to.center(), self.from.size());
        self.to = to;
    }

    fn done(&self, time: f64, seconds: f32) -> bool {
        time - self.since >= f64::from(seconds)
    }
}

#[derive(Clone, Debug)]
struct Motion {
    monitors: Vec<Moving>,
    ipad: Moving,
    names: [Moving; 2],
    held: bool,
}

fn point(at: Pos2) -> Rect {
    Rect::from_min_max(at, at)
}

impl Motion {
    fn at(places: &Places) -> Self {
        Self {
            monitors: places.monitors.iter().copied().map(Moving::at).collect(),
            ipad: Moving::at(places.ipad),
            names: places.names.map(|at| Moving::at(point(at))),
            held: false,
        }
    }

    fn go(&mut self, places: &Places, held: bool, time: f64, seconds: f32) {
        if self.monitors.len() != places.monitors.len() {
            // A monitor came or went: nothing to follow.
            self.monitors = places.monitors.iter().copied().map(Moving::at).collect();
        }
        for (moving, to) in self.monitors.iter_mut().zip(&places.monitors) {
            moving.go(*to, time, seconds);
        }
        let let_go = std::mem::replace(&mut self.held, held) && !held;
        if held {
            self.ipad.hold(places.ipad, time, seconds);
            return;
        }
        self.ipad.go(places.ipad, time, seconds);
        for (moving, to) in self.names.iter_mut().zip(places.names) {
            if let_go {
                // Hidden until now, so there is nowhere to come from.
                *moving = Moving::at(point(to));
            } else {
                moving.go(point(to), time, seconds);
            }
        }
    }

    fn done(&self, time: f64, seconds: f32) -> bool {
        self.monitors
            .iter()
            .chain([&self.ipad])
            .chain(&self.names)
            .all(|moving| moving.done(time, seconds))
    }
}

// ── The widget ──────────────────────────────────────────────────────────────

/// What came of drawing the desk.
pub(super) struct Shown {
    pub outer: Rect,
    /// Where the iPad is drawn.
    pub ipad: Rect,
    /// Where the status is.
    pub status: Rect,
    /// The side the user just put the iPad on.
    pub put: Option<Placement>,
    /// The user wants to rename the PC: what they clicked.
    pub rename: Option<Id>,
    /// The monitor the user picked.
    pub picked: Option<(u64, u32)>,
}

/// Draws the desk `scale` times its canvas, across the width there is.
pub(super) fn show(
    ui: &mut Ui,
    desk: &Desk<'_>,
    scale: f32,
    device: u64,
    saved: Option<Placement>,
    editor: &mut Option<Editor>,
) -> Shown {
    let layout = desk
        .movable
        .then(|| FineLayout::new(desk.screens))
        .flatten();
    if let Some(layout) = &layout {
        if !editor
            .as_ref()
            .is_some_and(|e| e.still_valid(device, layout, saved))
        {
            *editor = saved
                .filter(|target| matches!(target, Placement::Fine(_)))
                .map(|_| Editor::new(device, layout, saved, false));
        }
        if let Some(open) = editor.as_mut() {
            let (shown, close) = open.show(ui, desk, layout, scale);
            if close {
                *editor = None;
                ui.ctx().request_repaint();
            }
            return shown;
        }
    }
    *editor = None;
    let shown = picture(ui, desk, scale);
    if let Some(layout) = layout {
        if fine::open(ui, shown.outer) {
            *editor = Some(Editor::new(device, &layout, saved, true));
            ui.ctx().request_repaint();
        }
    }
    shown
}

fn picture(ui: &mut Ui, desk: &Desk<'_>, scale: f32) -> Shown {
    let size = vec2(ui.available_width(), (CANVAS.y + 2.0) * scale);
    let (outer, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = ui.id().with("desk");
    let origin = pos2(
        outer.center().x - CANVAS.x * scale / 2.0,
        outer.top() + scale,
    );
    let to_window = |rect: Rect| {
        Rect::from_min_max(
            origin + rect.min.to_vec2() * scale,
            origin + rect.max.to_vec2() * scale,
        )
    };
    let time = ui.input(|input| input.time);
    let seconds = widgets::moving(ui.ctx(), MOVE);
    let code = matches!(desk.shows, Shows::Code(_));
    let rest = |side: Option<Side>| {
        let ipad = desk.screens.iter().find(|screen| screen.ipad);
        match (side, ipad) {
            _ if code => places_with_code(desk.screens),
            (None, Some(ipad)) => places_between(desk.screens, ipad),
            (side, _) => places(desk.screens, desk.shape, side.unwrap_or(Side::Right)),
        }
    };
    let mut motion = ui
        .data(|data| data.get_temp::<Motion>(id))
        .unwrap_or_else(|| Motion::at(&rest(desk.side)));

    // The iPad, where it was drawn last.
    let mut put = None;
    let mut held = None;
    let ipad = desk.movable.then(|| {
        let at = to_window(motion.ipad.now(time, seconds));
        let response = ui.interact(at, id.with("ipad"), Sense::click_and_drag());
        (held, put) = moved_by_user(ui, &response, desk.side, |at| {
            ((at - origin) / scale).to_pos2()
        });
        response
    });

    let places = match held {
        Some(pointer) => places_held(desk.screens, desk.shape, pointer),
        None => rest(put.or(desk.side)),
    };
    motion.go(&places, held.is_some(), time, seconds);
    if !motion.done(time, seconds) {
        ui.ctx().request_repaint();
    }

    let live = ui
        .ctx()
        .animate_bool_with_time(id.with("live"), desk.live, seconds);
    let painter = ui.painter_at(outer);
    painter.rect(
        outer,
        16.0,
        Color32::from_rgb(14, 14, 16),
        Stroke::new(1.0, BORDER),
        StrokeKind::Inside,
    );
    glow(&painter.with_clip_rect(outer.shrink(1.0)), outer, live);

    // The chosen monitor over its neighbours, for its ring to be whole.
    let choices: Vec<_> = own_screens(desk.screens)
        .iter()
        .map(|screen| desk.monitors.iter().find(|choice| choice.id == screen.id))
        .collect();
    let choice = |n: usize| choices.get(n).copied().flatten();
    let mut order: Vec<usize> = (0..motion.monitors.len()).collect();
    order.sort_by_key(|&n| choice(n).is_some_and(|choice| choice.chosen));
    let mut picked = None;
    for n in order {
        let monitor = &motion.monitors[n];
        let rect = to_window(monitor.now(time, seconds));
        let lowest = !motion
            .monitors
            .iter()
            .any(|other| other.to.top() >= monitor.to.bottom() - 1.0);
        paint_monitor(&painter, rect, scale, lowest);
        let drawing = matches!(desk.shows, Shows::Drawing);
        if let Some(choice) = choice(n) {
            if choose_monitor(ui, &painter, id, choice, rect, scale, drawing) {
                picked = Some(choice.id);
            }
        } else if drawing {
            paint_pen(&painter, rect.shrink(4.0 * scale), scale, 1.0);
        }
    }
    if held.is_some() {
        for (side, middle) in SPOTS {
            let spot = to_window(Rect::from_center_size(middle, vec2(80.0, 60.0)));
            paint_spot(
                &painter,
                spot,
                scale,
                held.is_some_and(|at| side_at(at) == side),
            );
        }
    }
    let rect = to_window(motion.ipad.now(time, seconds));
    let hovered = ipad
        .as_ref()
        .is_some_and(|response| response.hovered() || response.has_focus());
    paint_ipad(ui, &painter, id, desk, rect, scale, live, hovered);

    let mut rename = None;
    if held.is_none() && scale > SMALL_DESK {
        let align = if places.names_centred {
            Align2::CENTER_CENTER
        } else {
            Align2::LEFT_CENTER
        };
        // Side by side, neither reaches into the other.
        let between = (places.names[0].x - places.names[1].x).abs() * scale - 12.0;
        let [pc, ipad] = [0, 1].map(|n| {
            let at = to_window(motion.names[n].now(time, seconds)).min;
            let room = if places.names_centred {
                between
            } else {
                outer.right() - 14.0 - at.x
            };
            (at, room)
        });
        let named = pc_name(ui, &painter, pc.0, align, desk, scale, pc.1, code);
        rename = named.clicked().then(|| pc_name_id(ui));
        let room = if places.names_centred {
            // What a short name leaves is for the other.
            let edge = (ipad.0.x - outer.left()).min(outer.right() - ipad.0.x);
            let free = 2.0 * between - named.rect.width();
            free.min(2.0 * edge - 28.0).max(between)
        } else {
            ipad.1
        };
        paint_name(ui, &painter, ipad.0, align, desk.ipad, scale, room);
    }
    if let Some(mark) = desk.mark {
        let ipad = places.ipad;
        let all = around(&places.monitors);
        let at = match mark {
            Mark::OnIpad => ipad.right_top() + vec2(-6.0, 4.0),
            Mark::Between => pos2(
                if all.left() < ipad.left() {
                    (all.right() + ipad.left()) / 2.0
                } else {
                    (ipad.right() + all.left()) / 2.0
                },
                all.center().y + 20.0,
            ),
        };
        paint_mark(ui, &painter, to_window(point(at)).min, scale);
    }
    let status = status(ui, &painter, desk, outer.left_top() + vec2(18.0, 20.0));

    if let Some(response) = ipad {
        describe(&response, desk);
    } else if code {
        // The code's place in what a screen reader reads.
        let response = ui.interact(rect, id.with("code"), Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(WidgetType::Image, true, tr("QR code")));
        widgets::automation_id(&response, tr("QR code"));
    }
    ui.data_mut(|data| data.insert_temp(id, motion));
    Shown {
        outer,
        ipad: rect,
        status,
        put: put.map(Placement::Side),
        rename,
        picked,
    }
}

/// The same radio button for both modes. Only a graphics tablet draws on it.
fn choose_monitor(
    ui: &Ui,
    painter: &Painter,
    id: Id,
    monitor: &Monitor,
    rect: Rect,
    scale: f32,
    drawing: bool,
) -> bool {
    let response = ui.interact(rect, id.with(("monitor", monitor.id)), Sense::click());
    let animate = |name: &str, on| {
        let seconds = widgets::moving(ui.ctx(), FADE);
        ui.ctx()
            .animate_bool_with_time(response.id.with(name), on, seconds)
    };
    let chosen = animate("chosen", monitor.chosen);
    let hover = animate("hover", response.hovered() && !monitor.chosen);
    let radius = 7.0 * scale;
    let shade = 0.5 * (1.0 - chosen) * (1.0 - 0.6 * hover);
    let screen = rect.shrink(4.0 * scale);
    painter.rect_filled(screen, 3.0 * scale, Color32::BLACK.gamma_multiply(shade));
    if drawing {
        // Over the name.
        let drawn = Rect::from_min_max(screen.min, screen.max - vec2(0.0, 22.0 * scale));
        paint_pen(painter, drawn, scale, chosen);
    }
    let ring = BORDER_STRONG
        .lerp_to_gamma(TEXT_MUTED, hover)
        .lerp_to_gamma(ACCENT, chosen);
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new((1.0 + chosen) * scale, ring),
        StrokeKind::Outside,
    );
    widgets::focus_ring(ui, &response, rect, radius);

    // Too narrow a monitor has its name only once it is pointed at.
    let pad = vec2(7.0, 3.0) * scale;
    let room = screen.width() - 2.0 * (pad.x + 5.0 * scale);
    if room >= 40.0 {
        let color = TEXT_MUTED.lerp_to_gamma(TEXT, chosen.max(hover));
        let line = |text: &str, room| name_galley(painter, text, medium(), color, scale, room);
        let whole = line(&monitor.name, f32::INFINITY).size().x <= room;
        // At the space nearest to its middle.
        let halves = monitor
            .name
            .match_indices(' ')
            .min_by_key(|(at, _)| (at * 2).abs_diff(monitor.name.len()))
            .filter(|_| !whole)
            .map(|(at, _)| monitor.name.split_at(at));
        let lines = match halves {
            Some((first, rest)) => vec![line(first, room), line(rest.trim_start(), room)],
            None => vec![line(&monitor.name, room)],
        };
        let size = vec2(
            lines.iter().map(|line| line.size().x).fold(0.0, f32::max),
            lines.iter().map(|line| line.size().y).sum(),
        );
        let at = screen.center_bottom() - vec2(0.0, 6.0 * scale);
        let label = Align2::CENTER_BOTTOM.anchor_size(at, size + 2.0 * pad);
        painter.rect_filled(
            label,
            5.0 * scale,
            Color32::from_rgb(10, 10, 11).gamma_multiply(0.82),
        );
        let mut top = label.top() + pad.y;
        for line in lines {
            let at = pos2(label.center().x - line.size().x / 2.0, top);
            top += line.size().y;
            painter.galley(at, line, color);
        }
    }

    let size = format!("{} × {}", monitor.size.0, monitor.size.1);
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::RadioButton,
            true,
            monitor.chosen,
            i18n::reading_order(&monitor.name).unwrap_or_else(|| monitor.name.clone()),
        )
    });
    widgets::automation_id(&response, &monitor.name);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(size.as_str());
    });
    let about = format!("{} · {size}", monitor.name);
    let response = if response.has_focus() {
        response.show_tooltip_text(about);
        response
    } else {
        response.on_hover_text(about)
    };
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// Where the user holds the iPad now, and the side they put it on. Escape
/// lets go and leaves it where it was.
fn moved_by_user(
    ui: &Ui,
    response: &Response,
    side: Option<Side>,
    to_canvas: impl Fn(Pos2) -> Pos2,
) -> (Option<Pos2>, Option<Side>) {
    if response.clicked() || response.drag_started() {
        response.request_focus();
    }
    if response.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        if let Some(pointer) = response.interact_pointer_pos() {
            return (Some(to_canvas(pointer)), None);
        }
    }
    if response.drag_stopped() {
        // egui ends a drag on Escape.
        if ui.input(|input| input.key_pressed(Key::Escape)) {
            return (None, None);
        }
        let put = response
            .interact_pointer_pos()
            .map(|at| side_at(to_canvas(at)))
            .filter(|put| Some(*put) != side);
        return (None, put);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::Grab);
    }
    if !response.has_focus() {
        return (None, None);
    }
    // The arrows move the iPad, not the focus.
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            response.id,
            egui::EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            },
        );
    });
    let put = ui.input_mut(|input| {
        [
            (Key::ArrowLeft, Side::Left),
            (Key::ArrowRight, Side::Right),
            (Key::ArrowUp, Side::Above),
            (Key::ArrowDown, Side::Below),
        ]
        .into_iter()
        .find(|(key, _)| input.consume_key(egui::Modifiers::NONE, *key))
        .map(|(_, side)| side)
    });
    (None, put.filter(|put| Some(*put) != side))
}

fn side_name(platform: Platform, side: Option<Side>) -> &'static str {
    match side {
        Some(Side::Left) => platform.says(tr("Left of your PC"), tr("Left of your Mac")),
        Some(Side::Right) => platform.says(tr("Right of your PC"), tr("Right of your Mac")),
        Some(Side::Above) => platform.says(tr("Above your PC"), tr("Above your Mac")),
        Some(Side::Below) => platform.says(tr("Below your PC"), tr("Below your Mac")),
        None => tr("Between your monitors"),
    }
}

/// For a screen reader the iPad is a slider whose value is its side.
fn describe(response: &Response, desk: &Desk<'_>) {
    let label = tr("Where your iPad sits. Use the arrow keys.");
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Slider, true, label));
    widgets::automation_id(response, label);
    let side = side_name(desk.platform, desk.side);
    let spoken = crate::i18n::automation(side).map_or(side.to_string(), |names| names.name);
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_value(spoken);
    });
}

// ── Painting ────────────────────────────────────────────────────────────────

/// The light under the desk, lime while an iPad is on it.
pub(super) fn glow(painter: &Painter, desk: Rect, live: f32) {
    let idle = Color32::from_rgb(23, 24, 26);
    let middle = pos2(desk.center().x, desk.bottom() - desk.height() * 0.06);
    let radius = vec2(desk.width() * 0.46, desk.height() * 0.78);
    let color = idle.lerp_to_gamma(Color32::from_rgb(35, 38, 15), live);
    let mut mesh = Mesh::default();
    mesh.colored_vertex(middle, color);
    const STEPS: u32 = 48;
    for step in 0..STEPS {
        let angle = step as f32 / STEPS as f32 * std::f32::consts::TAU;
        mesh.colored_vertex(
            middle + vec2(angle.cos() * radius.x, angle.sin() * radius.y),
            Color32::TRANSPARENT,
        );
        mesh.add_triangle(0, 1 + step, 1 + (step + 1) % STEPS);
    }
    painter.add(Shape::mesh(mesh));
}

pub(super) fn paint_monitor(painter: &Painter, rect: Rect, scale: f32, stand: bool) {
    if stand {
        let foot = pos2(rect.center().x, rect.bottom());
        painter.rect_filled(
            Rect::from_min_size(foot + vec2(-10.0, 0.0) * scale, vec2(20.0, 15.0) * scale),
            0.0,
            STAND,
        );
        painter.rect_filled(
            Rect::from_min_size(foot + vec2(-32.0, 15.0) * scale, vec2(64.0, 4.0) * scale),
            1.0,
            FRAME,
        );
    }
    painter.rect_filled(rect, 7.0 * scale, FRAME);
    paint_night(painter, rect.shrink(3.0 * scale));
    painter.rect_stroke(
        rect,
        7.0 * scale,
        Stroke::new(4.0 * scale, FRAME),
        StrokeKind::Inside,
    );
}

/// Four corners, each its own colour.
fn gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    painter.add(Shape::mesh(mesh));
}

/// The PC's desktop, as this picture draws it: the sea under a moon.
pub(super) fn paint_night(painter: &Painter, rect: Rect) {
    let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
    let at = |x: f32, y: f32| rect.lerp_inside(vec2(x, y));
    let sea = at(0.0, 0.62).y;
    let sky = Rect::from_min_max(rect.min, pos2(rect.right(), sea));
    gradient(
        &painter,
        sky,
        Color32::from_rgb(12, 20, 32),
        Color32::from_rgb(38, 62, 82),
    );
    gradient(
        &painter,
        Rect::from_min_max(pos2(rect.left(), sea), rect.max),
        Color32::from_rgb(24, 43, 60),
        Color32::from_rgb(8, 14, 22),
    );
    let moon = at(0.84, 0.17);
    let unit = rect.height() / 100.0;
    let light = Color32::from_rgb(244, 239, 214);
    painter.circle_filled(moon, 9.0 * unit, light.gamma_multiply(0.05));
    painter.circle_filled(moon, 6.5 * unit, light.gamma_multiply(0.08));
    painter.circle_filled(moon, 4.2 * unit, light);
    for (x, y, strength) in [
        (0.10, 0.12, 0.5),
        (0.22, 0.30, 0.3),
        (0.33, 0.09, 0.4),
        (0.47, 0.22, 0.5),
        (0.58, 0.10, 0.3),
        (0.67, 0.34, 0.35),
        (0.93, 0.40, 0.3),
    ] {
        painter.circle_filled(at(x, y), 0.7 * unit, light.gamma_multiply(strength));
    }
    // The moon on the water, wider toward the shore.
    for step in 0..7 {
        let part = step as f32 / 6.0;
        let y = sea + (rect.bottom() - sea) * (0.06 + 0.72 * part);
        let half = rect.width() * (0.016 + 0.05 * part);
        painter.hline(
            egui::Rangef::new(moon.x - half, moon.x + half),
            y,
            Stroke::new(1.1 * unit, light.gamma_multiply(0.42 - 0.3 * part)),
        );
    }
    let coast = Color32::from_rgb(9, 15, 22);
    for land in [
        vec![
            at(0.0, 0.52),
            at(0.10, 0.50),
            at(0.24, 0.58),
            at(0.36, 0.635),
            at(0.0, 0.66),
        ],
        vec![
            at(0.0, 0.88),
            at(0.18, 0.84),
            at(0.42, 0.93),
            at(0.55, 1.0),
            at(0.0, 1.0),
        ],
    ] {
        painter.add(Shape::convex_polygon(land, coast, Stroke::NONE));
    }
}

/// A desktop of its own with a window open, `zoom` times its smallest size.
pub(super) fn paint_second(painter: &Painter, rect: Rect, zoom: f32) {
    let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
    let at = |x: f32, y: f32| rect.lerp_inside(vec2(x, y));
    gradient(
        &painter,
        rect,
        Color32::from_rgb(74, 128, 160),
        Color32::from_rgb(25, 62, 92),
    );
    let hill = Color32::from_rgb(28, 72, 98);
    for points in [
        [at(-0.1, 0.72), at(0.16, 0.34), at(0.44, 0.72)],
        [at(0.55, 0.72), at(0.86, 0.30), at(1.15, 0.72)],
    ] {
        painter.add(Shape::convex_polygon(points.to_vec(), hill, Stroke::NONE));
    }
    gradient(
        &painter,
        Rect::from_min_max(at(0.0, 0.70), rect.max),
        Color32::from_rgb(52, 104, 134),
        Color32::from_rgb(18, 46, 70),
    );
    // The window is as wide on an iPad held upright.
    let unit = rect.width().min(rect.height() * 1.33) / 100.0 * zoom;
    let window = Rect::from_center_size(at(0.5, 0.56), vec2(56.0, 58.0) * unit);
    painter.rect_filled(window, 1.5 * unit, Color32::from_rgb(244, 242, 236));
    let ink = Color32::from_rgb(38, 40, 44);
    let corner = window.min + vec2(5.0, 5.0) * unit;
    let block = |x: f32, y: f32, w: f32, h: f32, color: Color32| {
        painter.rect_filled(
            Rect::from_min_size(corner + vec2(x, y) * unit, vec2(w, h) * unit),
            0.6 * unit,
            color,
        );
    };
    block(0.0, 0.0, 17.0, 3.2, ink);
    block(0.0, 5.4, 38.0, 1.3, ink.gamma_multiply(0.35));
    block(0.0, 8.0, 31.0, 1.3, ink.gamma_multiply(0.35));
    let picture = Rect::from_min_size(corner + vec2(0.0, 12.0) * unit, vec2(46.0, 25.0) * unit);
    paint_night(&painter, picture);
    for (n, color) in [
        Color32::from_rgb(31, 47, 62),
        Color32::from_rgb(78, 120, 144),
        Color32::from_rgb(224, 164, 88),
    ]
    .into_iter()
    .enumerate()
    {
        block(n as f32 * 15.8, 39.5, 14.4, 8.0, color);
    }
}

/// The same pen line wherever it is drawn.
fn paint_pen(painter: &Painter, rect: Rect, scale: f32, shown: f32) {
    let points = (0..=60)
        .map(|step| {
            let x = step as f32 / 60.0;
            let y = 0.52
                - 0.20 * (x * 9.2).sin() * (1.0 - x * 0.35)
                - 0.07 * (x * 21.0 + 0.6).sin() * x;
            rect.lerp_inside(vec2(0.16 + 0.68 * x, y))
        })
        .collect();
    let stroke = Stroke::new(2.4 * scale, ACCENT.gamma_multiply(shown));
    painter.add(Shape::line(points, stroke));
}

/// Four rows of three, one of them in the accent colour.
pub(super) fn paint_buttons(painter: &Painter, inside: Rect) {
    let step = vec2(inside.width() / 3.0, inside.height() / 4.0);
    for n in 0..12 {
        let at = inside.min + vec2((n % 3) as f32 * step.x, (n / 3) as f32 * step.y);
        let button = Rect::from_min_size(at, step).shrink(step.x * 0.07);
        let color = if n == 4 { ACCENT } else { SURFACE_HOVER };
        painter.rect_filled(button, step.x * 0.18, color);
    }
}

fn paint_dots(painter: &Painter, rect: Rect, scale: f32) {
    let step = 11.0 * scale;
    let columns = (rect.width() / step) as i32;
    let rows = (rect.height() / step) as i32;
    for column in 0..=columns {
        for row in 0..=rows {
            painter.circle_filled(
                rect.min + vec2(column as f32, row as f32) * step,
                0.8 * scale,
                Color32::from_rgb(75, 76, 85),
            );
        }
    }
}

/// `rect` with its corners rounded, as a closed line.
fn rounded(rect: Rect, radius: f32) -> Vec<Pos2> {
    let inner = rect.shrink(radius);
    let mut points = Vec::with_capacity(37);
    for (corner, from) in [
        (inner.right_top(), -90.0_f32),
        (inner.right_bottom(), 0.0),
        (inner.left_bottom(), 90.0),
        (inner.left_top(), 180.0),
    ] {
        for step in 0..=8 {
            let angle = (from + step as f32 * 11.25).to_radians();
            points.push(corner + vec2(angle.cos(), angle.sin()) * radius);
        }
    }
    points.push(points[0]);
    points
}

pub(super) fn paint_dashes(painter: &Painter, rect: Rect, radius: f32, stroke: Stroke) {
    let dash = stroke.width * 3.4;
    painter.extend(Shape::dashed_line(
        &rounded(rect, radius),
        stroke,
        dash,
        dash * 0.8,
    ));
}

fn paint_spot(painter: &Painter, rect: Rect, scale: f32, nearest: bool) {
    if nearest {
        painter.rect_filled(rect, 9.0 * scale, ACCENT.gamma_multiply(0.08));
    }
    let color = if nearest { ACCENT } else { DASHES };
    paint_dashes(painter, rect, 9.0 * scale, Stroke::new(1.5 * scale, color));
}

#[allow(clippy::too_many_arguments)]
fn paint_ipad(
    ui: &Ui,
    painter: &Painter,
    id: Id,
    desk: &Desk<'_>,
    rect: Rect,
    scale: f32,
    live: f32,
    hovered: bool,
) {
    let fade = widgets::moving(ui.ctx(), FADE);
    let is = |name: &str, on: bool| ui.ctx().animate_bool_with_time(id.with(name), on, fade);
    let code = is("shows-code", matches!(desk.shows, Shows::Code(_)));
    let outline = is("shows-outline", matches!(desk.shows, Shows::Outline));
    let solid = 1.0 - code.max(outline);
    let radius = 11.0 * scale;
    if outline > 0.0 {
        paint_dashes(
            painter,
            rect.shrink(scale),
            radius,
            Stroke::new(2.0 * scale, DASHES.gamma_multiply(outline)),
        );
    }
    if solid > 0.0 {
        painter.rect_filled(
            rect,
            radius,
            Color32::from_rgb(13, 13, 15).gamma_multiply(solid),
        );
        // Whatever it shows waits until the frame around it is there.
        if solid >= 1.0 {
            let screen = rect.shrink(4.0 * scale);
            match desk.shows {
                Shows::Second { zoom } => {
                    let zoom = ui.ctx().animate_value_with_time(
                        id.with("zoom"),
                        zoom,
                        widgets::moving(ui.ctx(), MOVE),
                    );
                    paint_second(painter, screen, zoom);
                }
                Shows::Mirror => {
                    let inner = rect.shrink(5.0 * scale);
                    let shape = if let Some(selected) = desk.monitors.iter().find(|m| m.chosen) {
                        selected.size.0 as f32 / selected.size.1 as f32
                    } else {
                        let main = around(&monitors(desk.screens));
                        main.width() / main.height()
                    };
                    let size = if shape > inner.width() / inner.height() {
                        vec2(inner.width(), inner.width() / shape)
                    } else {
                        vec2(inner.height() * shape, inner.height())
                    };
                    paint_night(painter, Rect::from_center_size(inner.center(), size));
                }
                Shows::Drawing => {
                    let inner = rect.shrink(rect.width() * 0.09);
                    paint_dots(painter, inner, scale);
                    paint_pen(painter, rect.shrink(5.0 * scale), scale, 1.0);
                }
                Shows::Buttons => paint_buttons(painter, rect.shrink(12.0 * scale)),
                Shows::Code(_) | Shows::Outline | Shows::Dark => {}
            }
        }
        let frame = IPAD_FRAME.lerp_to_gamma(IPAD_FRAME_LIVE, live);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(5.0 * scale, frame.gamma_multiply(solid)),
            StrokeKind::Inside,
        );
        let ring = if hovered {
            Stroke::new(2.0 * scale, ACCENT)
        } else {
            Stroke::new(1.5 * scale, ACCENT.gamma_multiply(0.4 * live * solid))
        };
        painter.rect_stroke(rect, radius, ring, StrokeKind::Outside);
    }
    if code > 0.0 {
        painter.rect_filled(rect, 6.0 * scale, Color32::WHITE.gamma_multiply(code));
        if let Shows::Code(Some(qr)) = desk.shows {
            let qr = qr.for_tile(rect.width(), ui.ctx().pixels_per_point());
            paint_code(ui, painter, rect, qr, code);
        } else if matches!(desk.shows, Shows::Code(None)) {
            icons::paint(
                painter,
                Rect::from_center_size(rect.center(), vec2(28.0, 28.0)),
                Icon::Warning,
                DANGER,
            );
        }
    }
}

/// The iPad alone, for its own page.
pub(super) fn portrait(ui: &Ui, rect: Rect, screens: &[Screen], shows: Shows<'_>, live: bool) {
    let desk = Desk {
        // Nothing here has a name.
        platform: Platform::current(),
        screens,
        pc: "",
        renamed: false,
        ipad: "",
        shape: rect.width() / rect.height(),
        shows,
        side: None,
        movable: false,
        live,
        status: "",
        status_color: TEXT,
        status_dot: Dot::Idle,
        mark: None,
        monitors: &[],
    };
    let id = ui.id().with("portrait");
    let live = if live { 1.0 } else { 0.0 };
    paint_ipad(ui, ui.painter(), id, &desk, rect, 0.7, live, false);
}

/// Cache both links so resizing the desk doesn't encode a QR every frame.
pub(super) struct PairingCode {
    primary: QrCode,
    alternatives: Option<QrCode>,
    compact: Option<QrCode>,
}

impl PairingCode {
    pub(super) fn new(link: &str, primary_len: usize) -> qrcode::QrResult<Self> {
        let base = &link.as_bytes()[..primary_len];
        let primary = QrCode::new(base)?;
        let alternatives = (link.len() > primary_len)
            .then(|| QrCode::new(link.as_bytes()).ok())
            .flatten();
        // Even a single long invitation can be dense on the shortest desk.
        // Keep the usual correction level whenever the original matrix fits.
        let compact = (module_pixels(CODE * 0.8, 1.0, primary.width()) < 2.0)
            .then(|| QrCode::with_error_correction_level(base, qrcode::EcLevel::L).ok())
            .flatten();
        Ok(Self {
            primary,
            alternatives,
            compact,
        })
    }

    pub(super) fn for_tile(&self, width: f32, pixels: f32) -> &QrCode {
        self.alternatives
            .iter()
            .chain([&self.primary])
            .chain(&self.compact)
            .find(|qr| module_pixels(width, pixels, qr.width()) >= 2.0)
            .unwrap_or(&self.primary)
    }
}

pub(super) fn module_pixels(tile: f32, pixels: f32, width: usize) -> f32 {
    let quiet = tile * 11.0 / CODE;
    ((tile - 2.0 * quiet) * pixels / width as f32)
        .floor()
        .max(1.0)
}

/// The code's squares on whole pixels, so a camera sees sharp edges.
/// How wide one of them is.
pub(super) fn paint_code(ui: &Ui, painter: &Painter, tile: Rect, qr: &QrCode, shown: f32) -> f32 {
    let pixels = ui.ctx().pixels_per_point();
    let width = qr.width();
    let square = module_pixels(tile.width(), pixels, width) / pixels;
    let corner = tile.center() - Vec2::splat(square * width as f32 / 2.0);
    let corner = pos2(
        (corner.x * pixels).round() / pixels,
        (corner.y * pixels).round() / pixels,
    );
    let black = Color32::BLACK.gamma_multiply(shown);
    for (at, module) in qr.to_colors().into_iter().enumerate() {
        if module == QrModule::Dark {
            let min = corner + vec2((at % width) as f32, (at / width) as f32) * square;
            painter.rect_filled(Rect::from_min_size(min, Vec2::splat(square)), 0.0, black);
        }
    }
    square
}

/// An iPad with nothing on its screen yet.
pub(super) fn paint_frame(painter: &Painter, rect: Rect) {
    painter.rect(
        rect,
        18.0,
        Color32::from_rgb(13, 13, 15),
        Stroke::new(6.0, IPAD_FRAME),
        StrokeKind::Inside,
    );
}

/// `name` on one line, cut at its end where `room` is short. "Your iPad" and
/// the like stand here too, which [`tr`] has already put in drawing order.
fn name_galley(
    painter: &Painter,
    name: &str,
    family: FontFamily,
    color: Color32,
    scale: f32,
    room: f32,
) -> std::sync::Arc<egui::Galley> {
    let font = FontId::new(12.0 * scale.clamp(1.0, 1.15), family);
    let line = |text: String, room: f32| {
        let mut job = LayoutJob::simple_singleline(text, font.clone(), color);
        job.wrap = TextWrapping::truncate_at_width(room);
        painter.layout_job(job)
    };
    let written = i18n::reading_order(name);
    let name = written.as_deref().unwrap_or(name);
    let shown = bidi::visual_name(name);
    let whole = line(shown.clone(), f32::INFINITY);
    if whole.size().x <= room {
        whole
    } else if name.chars().any(bidi::is_arabic) {
        // Its end is drawn on the left.
        let measure = |text: &str| line(text.to_owned(), f32::INFINITY).size().x;
        line(bidi::truncate(name, room, measure), f32::INFINITY)
    } else {
        line(shown, room)
    }
}

fn pc_name_id(ui: &Ui) -> Id {
    ui.id().with("desk-pc-name")
}

/// The PC's name, a button with a pencil that renames it. In a field beside
/// the QR code, where a new user first sees it.
#[allow(clippy::too_many_arguments)]
fn pc_name(
    ui: &Ui,
    painter: &Painter,
    at: Pos2,
    align: Align2,
    desk: &Desk<'_>,
    scale: f32,
    room: f32,
    field: bool,
) -> Response {
    const PAD: Vec2 = vec2(9.0, 5.0);
    const PENCIL: f32 = 12.0;
    const GAP: f32 = 7.0;
    let room = room - 2.0 * PAD.x - GAP - PENCIL;
    let galley = name_galley(painter, desk.pc, medium(), TEXT, scale, room);
    let size = galley.size() + 2.0 * PAD + vec2(GAP + PENCIL, 0.0);
    let at = if align.x() == egui::Align::Center {
        at
    } else {
        at - vec2(PAD.x, 0.0)
    };
    let rect = align.anchor_size(at, size);
    let action = desk
        .platform
        .says(tr("Rename this PC"), tr("Rename this Mac"));
    let response = ui.interact(rect, pc_name_id(ui), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, action));
    widgets::automation_id(&response, action);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(desk.pc);
    });
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let rest = if field { SURFACE } else { Color32::TRANSPARENT };
    let edge = if field {
        Stroke::new(1.0, BORDER_STRONG)
    } else {
        Stroke::NONE
    };
    painter.rect(
        rect,
        8.0,
        rest.lerp_to_gamma(SURFACE_HOVER, hover),
        edge,
        StrokeKind::Inside,
    );
    widgets::focus_ring(ui, &response, rect, 8.0);
    painter.galley(rect.min + PAD, galley, TEXT);
    let icon = pos2(rect.right() - PAD.x - PENCIL / 2.0, rect.center().y);
    let (picture, color) = if desk.renamed {
        (Icon::Check, ACCENT)
    } else {
        (Icon::Pencil, TEXT_MUTED.lerp_to_gamma(TEXT, hover))
    };
    let icon = Rect::from_center_size(icon, Vec2::splat(PENCIL));
    icons::paint(painter, icon, picture, color);
    response
        .on_hover_text(action)
        .on_hover_cursor(CursorIcon::PointingHand)
}

fn paint_name(
    ui: &Ui,
    painter: &Painter,
    at: Pos2,
    align: Align2,
    name: &str,
    scale: f32,
    room: f32,
) {
    let galley = name_galley(
        painter,
        name,
        FontFamily::Proportional,
        TEXT_MUTED,
        scale,
        room,
    );
    let rect = align.anchor_size(at, galley.size());
    painter.galley(rect.min, galley, TEXT_MUTED);
    let response = ui.interact(rect, ui.id().with(("desk-name", name)), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, name));
    widgets::automation_id(&response, name);
}

fn paint_mark(ui: &Ui, painter: &Painter, at: Pos2, scale: f32) {
    let shown = widgets::appear(ui, ui.id().with("desk-mark"), MOVE);
    let at = at + vec2(0.0, (1.0 - shown) * 8.0);
    painter.circle(
        at,
        17.0 * scale,
        Color32::from_rgb(42, 34, 19).gamma_multiply(shown),
        Stroke::new(1.5 * scale, WARNING.gamma_multiply(shown)),
    );
    icons::paint(
        painter,
        Rect::from_center_size(at - vec2(0.0, scale), Vec2::splat(17.0 * scale)),
        Icon::Warning,
        WARNING.gamma_multiply(shown),
    );
}

/// The dot and the few words in the corner.
fn status(ui: &Ui, painter: &Painter, desk: &Desk<'_>, at: Pos2) -> Rect {
    widgets::status_dot(ui, at, desk.status_color, 4.0, desk.status_dot);
    let galley = painter.layout_no_wrap(
        desk.status.to_owned(),
        FontId::new(SMALL, medium()),
        TEXT_MUTED,
    );
    let rect = Align2::LEFT_CENTER.anchor_size(at + vec2(12.0, 0.0), galley.size());
    painter.galley(rect.min, galley, TEXT_MUTED);
    let response = ui.interact(rect, ui.id().with("desk-status"), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, desk.status));
    widgets::automation_id(&response, desk.status);
    rect
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(ipad: bool, left: i32, top: i32, width: i32, height: i32) -> Screen {
        Screen {
            id: (1, (left + 7 * top) as u32),
            ipad,
            left,
            top,
            width,
            height,
        }
    }

    const SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Above, Side::Below];

    #[cfg(target_os = "macos")]
    #[test]
    fn disabling_fine_placement_does_not_apply_a_previewed_side() {
        use egui::accesskit::Role;
        use egui_kittest::{kittest::Queryable, Harness};

        let screens = [
            screen(false, 0, 0, 1920, 1080),
            screen(true, 1920, 80, 960, 720),
        ];
        let saved = FineLayout::new(&screens).unwrap().current().placement();
        let desk = Desk {
            platform: Platform::Windows,
            screens: &screens,
            pc: "PC",
            renamed: false,
            ipad: "iPad",
            shape: 4.0 / 3.0,
            shows: Shows::Second { zoom: 1.0 },
            side: Some(Side::Right),
            movable: true,
            live: true,
            status: "Connected",
            status_color: ACCENT,
            status_dot: Dot::Live,
            mark: None,
            monitors: &[],
        };
        let mut editor = None;
        i18n::activate(i18n::Lang::En);
        let mut home = Harness::builder()
            .with_size(vec2(700.0, 580.0))
            .build_ui_state(
                |ui, moves: &mut Vec<Placement>| {
                    if ui.ctx().cumulative_frame_nr() == 0 {
                        crate::gui::theme::install(ui.ctx(), i18n::Lang::En);
                        return;
                    }
                    moves.extend(show(ui, &desk, 1.0, 7, Some(saved), &mut editor).put);
                },
                Vec::new(),
            );
        home.run_steps(4);
        // A saved placement opens in a smaller diagram. A drag to a
        // different edge should stay visible even before the mouse is up.
        let from = home.get_by_role(Role::Slider).rect().center();
        let monitor = home.get_by_role_and_label(Role::Button, "Monitor 1").rect();
        assert!(
            monitor.height() > 100.0,
            "the saved desk should fill the diagram"
        );
        let to = pos2(monitor.center().x, monitor.top() - monitor.height() / 3.0);
        home.drag_at(from);
        home.run_steps(2);
        home.hover_at(to);
        home.run_steps(3);
        let held = home.get_by_role(Role::Slider);
        assert!(held.value().unwrap().contains("Above"));
        let header = home.get_by_label("Connected").rect();
        assert!(
            held.rect().top() >= header.bottom(),
            "{:?} {header:?}",
            held.rect()
        );
        home.key_press(Key::Escape);
        home.run_steps(1);
        home.drop_at(to);
        home.run_steps(3);
        assert!(home
            .get_by_role(Role::Slider)
            .value()
            .unwrap()
            .contains("Right"));
        home.get_by_label("Adjust position").click();
        home.run_steps(4);
        home.get_by_label("Above").click();
        home.run_steps(4);
        assert!(home
            .get_by_role(Role::Slider)
            .value()
            .unwrap()
            .contains("Above"));
        assert!(home.state().is_empty());
        home.get_by_role_and_label(Role::CheckBox, "Fine placement")
            .click();
        home.run_steps(3);
        assert_eq!(home.state(), &[Placement::Reset(Side::Right)]);
    }

    /// One screen, two side by side, two on top of each other, and a tall
    /// one beside a wide one.
    fn desks() -> Vec<Vec<Screen>> {
        vec![
            vec![],
            vec![screen(false, 0, 0, 1920, 1080)],
            vec![screen(false, 0, 0, 3440, 1440)],
            vec![
                screen(false, 0, 0, 1920, 1080),
                screen(false, 1920, 0, 1920, 1080),
            ],
            vec![
                screen(false, 0, 0, 1920, 1080),
                screen(false, 0, -1080, 1920, 1080),
            ],
            vec![
                screen(false, 0, 0, 2560, 1440),
                screen(false, -1080, -300, 1080, 1920),
                screen(false, 2560, 0, 1920, 1080),
            ],
        ]
    }

    #[test]
    fn everything_stays_on_the_desk_and_nothing_covers_the_ipad() {
        let desk = Rect::from_min_size(Pos2::ZERO, CANVAS);
        for screens in desks() {
            for shape in [1.33, 1.45, 0.75, 0.69] {
                for side in SIDES {
                    let places = places(&screens, shape, side);
                    assert!(desk.contains_rect(places.ipad), "{side:?} {places:?}");
                    for monitor in &places.monitors {
                        assert!(desk.contains_rect(*monitor), "{side:?} {places:?}");
                        assert!(!monitor.intersects(places.ipad), "{side:?} {places:?}");
                    }
                }
            }
            let code = places_with_code(&screens);
            assert!(desk.contains_rect(code.ipad));
            for monitor in &code.monitors {
                assert!(desk.contains_rect(*monitor) && !monitor.intersects(code.ipad));
            }
        }
    }

    /// Between two monitors, in every kind of row and stack it stands in the
    /// gap, as large beside them as Windows has it.
    #[test]
    fn between_the_monitors_the_ipad_is_drawn_in_the_gap() {
        let desk = Rect::from_min_size(Pos2::ZERO, CANVAS);
        let main = screen(false, 0, 0, 1920, 1080);
        let ipad = |left, top| screen(true, left, top, 2420, 1668);
        let cases = [
            vec![main, ipad(1920, 0), screen(false, 4340, 0, 1920, 1080)],
            vec![main, ipad(0, 1080), screen(false, 0, 2748, 2560, 1440)],
            // A third one beside them, and one above them.
            vec![
                main,
                ipad(1920, 0),
                screen(false, 4340, 200, 3840, 2160),
                screen(false, 8180, 0, 1920, 1080),
            ],
            vec![
                main,
                ipad(1920, 0),
                screen(false, 4340, 0, 1920, 1080),
                screen(false, 500, -1440, 5120, 1440),
            ],
            // Held apart at a corner.
            vec![main, ipad(1920, 0), screen(false, 1500, 1668, 1920, 1080)],
        ];
        for screens in cases {
            assert!(crate::arrangement::between(&screens), "{screens:?}");
            let ipad = screens.iter().find(|screen| screen.ipad).unwrap();
            let places = places_between(&screens, ipad);
            let scale = places.monitors[0].width() / 1920.0;
            let drawn = places.ipad.expand(4.0);
            let real = desktop(ipad);
            assert!((drawn.size() - real.size() * scale).length() < 0.1);
            let from = drawn.min - places.monitors[0].min;
            assert!((from - real.min.to_vec2() * scale).length() < 0.1);
            for monitor in &places.monitors {
                // With the stand under it.
                let stands = monitor.with_max_y(monitor.bottom() + 19.0);
                assert!(desk.contains_rect(stands), "{places:?}");
                assert!(!monitor.intersects(places.ipad), "{places:?}");
            }
            let [pc, name] = places.names;
            let apart = if places.names_centred {
                (pc.x - name.x).abs() > 80.0
            } else {
                (pc.y - name.y).abs() > 16.0
            };
            assert!(apart, "{places:?}");
        }
    }

    #[test]
    fn the_ipad_is_drawn_on_the_side_it_is_on_in_its_own_shape() {
        for screens in desks() {
            for shape in [1.45, 0.69] {
                for side in SIDES {
                    let places = places(&screens, shape, side);
                    let all = around(&places.monitors);
                    let there = match side {
                        Side::Left => places.ipad.right() < all.left(),
                        Side::Right => places.ipad.left() > all.right(),
                        Side::Above => places.ipad.bottom() < all.top(),
                        Side::Below => places.ipad.top() > all.bottom(),
                    };
                    assert!(there, "{side:?} {places:?}");
                    let drawn = places.ipad.width() / places.ipad.height();
                    assert!((drawn - shape).abs() < 0.01, "{drawn} for {shape}");
                }
            }
        }
    }

    /// The drawn screens keep Windows' arrangement and proportions.
    #[test]
    fn the_monitors_keep_their_arrangement() {
        let screens = &desks()[5];
        let places = places(screens, 1.45, Side::Right);
        let scale = places.monitors[0].width() / 2560.0;
        for (drawn, screen) in places.monitors.iter().zip(screens) {
            assert!((drawn.width() - screen.width as f32 * scale).abs() < 0.01);
            assert!((drawn.height() - screen.height as f32 * scale).abs() < 0.01);
            let from = drawn.min - places.monitors[0].min;
            assert!((from.x - screen.left as f32 * scale).abs() < 0.01);
            assert!((from.y - screen.top as f32 * scale).abs() < 0.01);
        }
    }

    #[test]
    fn duplicated_screens_are_drawn_as_one() {
        let one = screen(false, 0, 0, 1920, 1080);
        let next = screen(false, 1920, 0, 2560, 1440);
        assert_eq!(monitors(&[one, one]), monitors(&[one]));
        assert_eq!(monitors(&[one, one, next]), monitors(&[one, next]));
    }

    /// Next to the lower of two stacked screens, it is drawn there.
    #[test]
    fn beside_several_screens_the_ipad_is_next_to_the_one_it_is_at() {
        let beside = |top| {
            let mut screens = desks()[4].clone();
            screens.push(screen(true, 1920, top, 1200, 800));
            places(&screens, 1.45, Side::Right).ipad.center().y
        };
        assert!(beside(140) > beside(-940) + 20.0);
    }

    #[test]
    fn letting_go_anywhere_near_a_spot_picks_its_side() {
        for (side, middle) in SPOTS {
            assert_eq!(side_at(middle), side);
            for off in [vec2(30.0, 20.0), vec2(-30.0, -20.0)] {
                assert_eq!(side_at(middle + off), side, "{side:?} {off:?}");
            }
        }
    }

    #[test]
    fn a_move_changed_halfway_goes_on_from_where_it_is() {
        let rect = |x: f32| Rect::from_min_size(pos2(x, 0.0), vec2(10.0, 10.0));
        let mut moving = Moving::at(rect(0.0));
        assert!(moving.done(0.0, MOVE));
        moving.go(rect(100.0), 1.0, MOVE);
        assert_eq!(moving.now(1.0, MOVE), rect(0.0));
        let halfway = moving.now(1.05, MOVE);
        assert!(halfway.left() > 0.0 && halfway.left() < 100.0);
        moving.go(rect(0.0), 1.05, MOVE);
        assert_eq!(moving.now(1.05, MOVE), halfway);
        assert_eq!(moving.now(2.0, MOVE), rect(0.0));
        // With Windows' animations off it is there at once.
        let ctx = eframe::egui::Context::default();
        assert_eq!(widgets::moving(&ctx, MOVE), MOVE);
        widgets::set_reduced_motion(&ctx, true);
        let seconds = widgets::moving(&ctx, MOVE);
        moving.go(rect(50.0), 3.0, seconds);
        assert_eq!(moving.now(3.0, seconds), rect(50.0));
    }

    #[test]
    fn a_held_ipad_is_under_the_pointer_at_once() {
        let big = Rect::from_min_size(pos2(400.0, 60.0), vec2(148.0, 111.0));
        let mut moving = Moving::at(big);
        for step in 0..5 {
            let pointer = pos2(400.0 - 30.0 * step as f32, 100.0);
            let time = 1.0 + 0.02 * f64::from(step);
            moving.hold(
                Rect::from_center_size(pointer, vec2(84.0, 63.0)),
                time,
                MOVE,
            );
            let now = moving.now(time, MOVE);
            assert!((now.center() - pointer).length() < 0.01, "{now:?}");
        }
        assert!(moving.now(2.0, MOVE).width() < 85.0);
    }
}
