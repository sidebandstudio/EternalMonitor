//! The short tour: at most three things to do once in the window itself, when
//! the first picture is on the iPad. It blocks nothing, and whatever gets in
//! its way ends it without a word.
//!
//! The iPad has a tour of its own, and says when it starts and ends
//! ([`SCREEN_TOUR`](eternal_wire::v2::control::SCREEN_TOUR)). It goes first:
//! this one is then only offered, and never on at the same time.

use std::time::Duration;

use eframe::egui::{
    self, pos2, vec2, Align2, Area, Color32, CursorIcon, FontId, Frame, Id, Key, LayerId, Margin,
    Mesh, Order, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo,
    WidgetType,
};
use eternal_wire::v2::control::{TOUR_DONE, TOUR_ON};

use super::mac_permission::Permission;
use super::page_fix::read_out;
use super::theme::*;
use super::widgets::{self, Tone};
use super::{home, AnalyzerApp, ClientSnapshot, Page, Platform, ScreenMode};
use crate::arrangement::{Screen, Side};
use crate::i18n::{tr, trf};

/// An iPad that has a tour starts it well before this.
const IPAD_STARTS_BY: f64 = 4.0;
/// Whoever put the iPad down has a moment to look up.
const OFFER_AFTER: f64 = 1.5;
/// The iPad gets to its new side first.
const NEXT_AFTER: f64 = 0.65;
const SAID_FOR: f64 = 3.4;
const WIDEST: f32 = 270.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Drag the iPad to its side.
    Side,
    /// Drag this window onto the iPad.
    Window,
    Help,
}

#[derive(Default)]
enum Now {
    #[default]
    Off,
    /// The iPad's own tour is on.
    OnIpad(IpadsTour),
    /// That one is over. Asked since, once the window was drawn.
    Offered(Option<f64>),
    On(Run),
}

struct IpadsTour {
    /// The connection that said so. The iPad's tour ends with it.
    session: u32,
    /// This one is still to come, and is offered afterwards.
    offer: bool,
    /// Help asked for it meanwhile, and it begins afterwards.
    asked: bool,
}

struct Run {
    /// It came from the offer.
    offered: bool,
    steps: Vec<Step>,
    at: usize,
    mode: ScreenMode,
    /// This step is done, and the next one comes at this time.
    next: Option<f64>,
    /// Where the window was when it was to be moved.
    from: Option<Place>,
    /// The window was on the iPad, or Help's menu was open.
    tried: bool,
}

impl Run {
    fn step(&self) -> Step {
        self.steps[self.at]
    }
}

#[derive(Clone, Copy)]
enum Said {
    Done,
    NotNow,
    Later,
    AfterIpads,
}

#[derive(Default)]
pub(super) struct Tour {
    now: Now,
    /// Asked for in the Help menu.
    pub(super) asked: bool,
    said: Option<(Said, f64)>,
    /// Something was held or typed in when the last pass ended. Escape is
    /// about that, and egui has let go of it before anyone can ask.
    busy: bool,
    /// Where things were drawn in this pass.
    pub(super) ipad: Option<Rect>,
    pub(super) help: Option<Rect>,
    pub(super) menu: Option<Rect>,
}

impl Tour {
    /// The user put the iPad on a side.
    pub(super) fn put(&mut self, now: f64) {
        if let Now::On(run) = &mut self.now {
            if run.step() == Step::Side {
                run.next = Some(now + NEXT_AFTER);
            }
        }
    }
}

/// What a point of the window is on the desktop. A Mac arranges its screens
/// in points too.
fn desktop_scale(ctx: &egui::Context) -> f32 {
    if cfg!(target_os = "macos") {
        1.0
    } else {
        ctx.pixels_per_point()
    }
}

/// Where a window is, as the screens are arranged.
#[derive(Clone, Copy)]
struct Place {
    corner: Pos2,
    middle: Pos2,
    /// The middle of its title bar, by which it can be moved.
    bar: Pos2,
}

impl Place {
    fn new(rect: Rect, scale: f32) -> Self {
        let pixels = |at: Pos2| (at.to_vec2() * scale).to_pos2();
        Self {
            corner: pixels(rect.min),
            middle: pixels(rect.center()),
            bar: pixels(rect.center_top() + vec2(0.0, 15.0)),
        }
    }

    fn on_ipad(&self, screens: &[Screen]) -> bool {
        on(screens, true, self.middle)
    }

    /// A window put there can be seen and moved. Its screen may be off by
    /// now, or stand elsewhere.
    fn is_on_a_screen(&self, screens: &[Screen]) -> bool {
        on(screens, false, self.bar) && !self.on_ipad(screens)
    }
}

fn window(ctx: &egui::Context) -> Option<Place> {
    let rect = ctx.input(|input| input.viewport().outer_rect)?;
    Some(Place::new(rect, desktop_scale(ctx)))
}

/// Whether the iPad's screen, or one of the computer's own, is there.
fn on(screens: &[Screen], ipad: bool, at: Pos2) -> bool {
    screens.iter().any(|screen| {
        screen.ipad == ipad
            && (screen.left as f32..screen.right() as f32).contains(&at.x)
            && (screen.top as f32..screen.bottom() as f32).contains(&at.y)
    })
}

impl AnalyzerApp {
    /// What the iPad says about its own tour, in this session.
    pub(super) fn tour_on_ipad(&mut self, value: u8, session: u32) {
        let first = std::mem::take(&mut self.tour_due);
        if first {
            self.persist_settings();
        }
        let (offer, asked) = match &self.tour.now {
            // One tour at a time: this one makes room, and is offered afterwards
            // unless it was before.
            Now::On(run) if value == TOUR_ON => (!run.offered, false),
            // It began after the iPad's was over.
            Now::On(_) => return,
            Now::OnIpad(ipads) => (ipads.offer, ipads.asked),
            Now::Offered(_) => (true, false),
            Now::Off => (first, false),
        };
        self.tour.asked |= asked && value != TOUR_ON;
        self.tour.now = match value {
            TOUR_ON => Now::OnIpad(IpadsTour {
                session,
                offer,
                asked,
            }),
            TOUR_DONE if offer && !asked => Now::Offered(None),
            _ => Now::Off,
        };
    }

    /// At every pass, also while the window is minimised or in the tray: the
    /// iPad's tour is over with its connection, even if the same iPad is
    /// back in a new one already.
    pub(super) fn ipads_tour_ends(&mut self, client: &ClientSnapshot) {
        if let Now::OnIpad(ipads) = &self.tour.now {
            if client.session_id != Some(ipads.session) {
                self.tour.asked |= ipads.asked;
                self.tour.now = Now::Off;
            }
        }
    }

    /// Everything the tour is about is there, and nothing needs the user.
    fn tour_can_be_on(&mut self, client: &ClientSnapshot) -> bool {
        client
            .info
            .as_ref()
            // One that shows only buttons has no screen to try.
            .is_some_and(|info| self.home.is_live(info) && !info.only_deck())
            // A Mac's screen isn't shown before that.
            && client.permission != Some(Permission::ScreenRecording)
            && (self.screen_mode() != ScreenMode::Second || self.second_screen_problem().is_none())
            && self.fix.freezes().is_none()
            && self.page != Page::Fix
            && self.welcome.is_none()
            && self.connection_check.is_none()
            && self.feedback.is_none()
            && !self.update_popup_open
            && !self.cable_window_open
    }

    /// The one question after the first picture waits for it.
    pub(super) fn tour_comes_first(&self) -> bool {
        self.tour_due || !matches!(self.tour.now, Now::Off) || self.tour.said.is_some()
    }

    fn start_tour(&mut self, offered: bool) {
        if std::mem::take(&mut self.tour_due) {
            self.persist_settings();
        }
        let mode = self.screen_mode();
        let steps = match mode {
            ScreenMode::Second if offered => vec![Step::Window, Step::Help],
            ScreenMode::Second => vec![Step::Side, Step::Window, Step::Help],
            ScreenMode::Mirror | ScreenMode::Tablet => vec![Step::Help],
        };
        self.tour.said = None;
        self.tour.now = Now::On(Run {
            offered,
            steps,
            at: 0,
            mode,
            next: None,
            from: None,
            tried: false,
        });
    }

    fn end_tour(&mut self, said: Said, now: f64) {
        self.tour.now = Now::Off;
        self.tour.said = Some((said, now));
    }

    /// At every pass of the window, after its pages are drawn.
    pub(super) fn tour(&mut self, ctx: &egui::Context, client: &ClientSnapshot) {
        let now = ctx.input(|input| input.time);
        let clear = self.tour_can_be_on(client);
        let home = self.page == Page::Home;
        if std::mem::take(&mut self.tour.asked) {
            if let Now::OnIpad(ipads) = &mut self.tour.now {
                ipads.asked = true;
                self.tour.said = Some((Said::AfterIpads, now));
            } else if clear {
                self.start_tour(false);
            } else {
                self.tour_due = true;
                self.persist_settings();
                self.end_tour(Said::Later, now);
            }
        }
        let mode = self.screen_mode();
        match &self.tour.now {
            Now::Off if self.tour_due && clear && home && client.permission.is_none() => {
                let wait = IPAD_STARTS_BY - self.home.live_for(now);
                if wait <= 0.0 {
                    self.start_tour(false);
                }
                ctx.request_repaint_after(Duration::from_secs_f64(wait.max(0.05)));
            }
            // In another mode one thing is left, and that isn't worth asking.
            Now::Offered(_) if !clear || mode != ScreenMode::Second => self.tour.now = Now::Off,
            Now::On(run) if !clear || run.mode != mode => self.tour.now = Now::Off,
            _ => {}
        }
        // The box for the computer's name opens where the bubbles are. The
        // tour waits until it is closed.
        let naming = self.home.naming.is_some();
        let busy = naming || ctx.input(|input| input.pointer.any_down()) || ctx.text_edit_focused();
        let was_busy = std::mem::replace(&mut self.tour.busy, busy);
        if home && !naming {
            self.draw_tour(ctx, client, now, was_busy || busy);
        }
        self.tour.said = self.tour.said.filter(|(_, since)| now - since < SAID_FOR);
        if let (true, Some((said, since))) = (home, self.tour.said) {
            let words = match said {
                Said::Done => tr("That's all. Help can show you this again"),
                Said::NotNow => tr("OK. It stays in Help if you want it later"),
                Said::Later => self.platform.says(
                    tr("It comes once your iPad shows a picture"),
                    tr("It comes once your device shows a picture"),
                ),
                Said::AfterIpads => self.platform.says(
                    tr("It comes after the tour on your iPad"),
                    tr("It comes after the tour on your device"),
                ),
            };
            if let Some(help) = self.tour.help {
                say(ctx, help, words);
            }
            ctx.request_repaint_after(Duration::from_secs_f64(SAID_FOR - (now - since)));
        }
    }

    /// `busy`: Escape is about something else.
    fn draw_tour(&mut self, ctx: &egui::Context, client: &ClientSnapshot, now: f64, busy: bool) {
        let platform = self.platform;
        let desk = &self.control.shared.desk;
        let screens = desk.screens();
        let ipad = client.info.as_ref().map(|info| info.device_id);
        let side = ipad.filter(|_| !desk.between()).map(|ipad| desk.side(ipad));
        let Now::On(run) = &mut self.tour.now else {
            return;
        };
        let (step, menu) = (run.step(), self.tour.menu);
        let held = ctx.dragged_id().is_some();
        match step {
            Step::Side => {}
            Step::Window => {
                if let Some(place) = window(ctx) {
                    let there = place.on_ipad(&screens);
                    if !there && !run.tried {
                        run.from.get_or_insert(place);
                    }
                    run.tried |= there;
                }
            }
            Step::Help => run.tried |= menu.is_some(),
        }
        let words = match (step, run.tried) {
            (Step::Side, _) => platform.says(
                tr("Drag the iPad to the side it sits on"),
                tr("Drag your device to the side it sits on"),
            ),
            (Step::Window, false) => platform.says(
                tr("Now drag this window onto your iPad"),
                tr("Now drag this window onto your device"),
            ),
            (Step::Window, true) => tr("There it is. Any window can do that"),
            (Step::Help, false) => tr("Something wrong one day? Click Help"),
            // What Help has here.
            (Step::Help, true) => match platform {
                Platform::Windows => {
                    tr("\"Fix a problem\" looks for the cause and repairs what it can")
                }
                Platform::Mac => tr("With \"Send feedback\" you can tell us what went wrong"),
            },
        };
        let last = run.at + 1 == run.steps.len();
        let next = match (step, run.tried) {
            (Step::Side, _) => Some(tr("Already correct")),
            (_, true) if last => Some(tr("Done")),
            (_, true) => Some(tr("Next")),
            _ => None,
        };
        let count = trf(
            "{number} of {total}",
            &[
                ("number", &(run.at + 1).to_string()),
                ("total", &run.steps.len().to_string()),
            ],
        );
        let window = ctx.content_rect();
        let point = match (step, menu, self.tour.ipad, self.tour.help) {
            (Step::Side, _, Some(ipad), _) => ipad.center_bottom() + vec2(0.0, 10.0),
            (Step::Window, ..) => window.center_top() + vec2(0.0, 12.0),
            // Beside the open menu, not over it.
            (Step::Help, Some(menu), _, _) => {
                pos2(menu.left() - WIDEST / 2.0 - 20.0, menu.top() + 4.0)
            }
            (Step::Help, None, _, Some(help)) => help.center_bottom() + vec2(0.0, 9.0),
            _ => return,
        };
        if step == Step::Side {
            if let Some(ipad) = self.tour.ipad.filter(|_| !held) {
                layer(ctx).rect_stroke(
                    ipad.expand(4.0),
                    12.0,
                    Stroke::new(2.0, ACCENT),
                    StrokeKind::Outside,
                );
            }
        }
        if step == Step::Window && !run.tried {
            if let Some(side) = side {
                edge(ctx, window, side);
            }
        }
        let look = match (step, menu) {
            // Where it can be put must be seen while the iPad is in the hand.
            (Step::Side, _) if held => Look::Hidden,
            (Step::Help, Some(_)) => Look::Plain,
            _ => Look::Points,
        };
        let mut press = bubble(ctx, point, words, &count, next, !(last && run.tried), look);
        let escape = !busy && menu.is_none() && ctx.input(|input| input.key_pressed(Key::Escape));
        if escape && !run.tried {
            press = Some(Press::Skip);
        }
        let closed = step == Step::Help && run.tried && menu.is_none();
        let due = run.next.is_some_and(|at| now >= at);
        if let Some(at) = run.next {
            ctx.request_repaint_after(Duration::from_secs_f64((at - now).max(0.0)));
        }
        match press {
            Some(Press::Skip) => self.end_tour(Said::NotNow, now),
            _ if !(press.is_some() || closed || due) => {}
            _ => {
                // The window goes back to where Help is seen.
                if step == Step::Window {
                    let away = self::window(ctx).is_some_and(|place| place.on_ipad(&screens));
                    let from = run.from.filter(|from| from.is_on_a_screen(&screens));
                    if let Some(from) = from.filter(|_| away) {
                        let to = (from.corner.to_vec2() / desktop_scale(ctx)).to_pos2();
                        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(to));
                    }
                }
                if last {
                    self.end_tour(Said::Done, now);
                } else {
                    run.at += 1;
                    run.next = None;
                    run.tried = false;
                    ctx.request_repaint();
                }
            }
        }
    }

    /// Asks on the home page, once the iPad's own tour is over. Whether that
    /// was answered in this pass.
    pub(super) fn tour_offer(&mut self, ui: &mut Ui, client: &ClientSnapshot, now: f64) -> bool {
        let Now::Offered(since) = &mut self.tour.now else {
            return false;
        };
        if client.permission.is_some() {
            // One card at a time.
            return false;
        }
        let wait = OFFER_AFTER - (now - *since.get_or_insert(now));
        if wait > 0.0 {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(wait));
            return false;
        }
        let mut answer = None;
        let ask = self.platform.says(
            tr("Two things to try on this PC?"),
            tr("Two things to try on this Mac?"),
        );
        home::raised_card(ui, "tour", |ui| {
            let (yes, no) = (tr("Show me"), tr("No thanks"));
            let buttons =
                widgets::button_width(ui, None, yes) + widgets::button_width(ui, None, no) + 7.0;
            home::split(
                ui,
                buttons,
                |ui| {
                    let title = widgets::wrapped(ui, ask, strong);
                    read_out(ui, &title);
                    widgets::wrapped(ui, tr("It takes less than a minute."), muted);
                },
                |ui| {
                    if widgets::button(ui, Tone::Primary, None, yes).clicked() {
                        answer = Some(true);
                    }
                    if widgets::button(ui, Tone::Ghost, None, no).clicked() {
                        answer = Some(false);
                    }
                },
            );
        });
        ui.add_space(12.0);
        match answer {
            Some(true) => self.start_tour(true),
            Some(false) => self.end_tour(Said::NotNow, now),
            None => {}
        }
        answer.is_some()
    }
}

// ── Drawing ─────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Next,
    Skip,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// Its arrow is at the thing it is about.
    Points,
    Plain,
    Hidden,
}

fn layer(ctx: &egui::Context) -> egui::Painter {
    ctx.layer_painter(LayerId::new(Order::Middle, Id::new("tour-marks")))
}

/// The bubble below `point`, moved in from the window's edges.
fn bubble(
    ctx: &egui::Context,
    point: Pos2,
    words: &str,
    count: &str,
    next: Option<&str>,
    skip: bool,
    look: Look,
) -> Option<Press> {
    let id = Id::new("tour");
    let hidden = look == Look::Hidden;
    // It goes along to the next thing, also when it changes its mind.
    let seconds = widgets::moving(ctx, 0.24);
    let point = pos2(
        ctx.animate_value_with_time(id.with("x"), point.x, seconds),
        ctx.animate_value_with_time(id.with("y"), point.y, seconds),
    );
    let mut press = None;
    let area = Area::new(id)
        .order(Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(point)
        .constrain_to(ctx.content_rect().shrink(12.0))
        .interactable(!hidden)
        .show(ctx, |ui| {
            let shown = widgets::appear(ui, id.with("shown"), 0.18);
            ui.set_opacity(if hidden { 0.0 } else { shown });
            let words = Frame::new()
                .fill(ACCENT)
                .corner_radius(12.0)
                .inner_margin(Margin {
                    left: 14,
                    right: 8,
                    top: 11,
                    bottom: 5,
                })
                .shadow(egui::Shadow {
                    offset: [0, 8],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(130),
                })
                .show(ui, |ui| {
                    let style = |text: String| {
                        RichText::new(text)
                            .family(semibold())
                            .size(14.0)
                            .color(ON_ACCENT)
                    };
                    let small = |text: String| {
                        RichText::new(text)
                            .family(medium())
                            .size(SMALL)
                            .color(mix(ACCENT, ON_ACCENT, 78))
                    };
                    let skip = skip.then(|| tr("Skip"));
                    let button_width = |ui: &Ui, label: Option<&str>| {
                        label.map_or(0.0, |label| button_width(ui, label))
                    };
                    let foot = widgets::text_width(ui, count, small)
                        + 24.0
                        + button_width(ui, next)
                        + button_width(ui, skip);
                    let width = widgets::text_width(ui, words, style) + 8.0;
                    ui.set_width(width.max(foot).min(WIDEST).max(foot.min(WIDEST + 60.0)));
                    ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                    let said = widgets::wrapped(ui, words, style);
                    read_out(ui, &said);
                    ui.horizontal(|ui| {
                        widgets::wrapped(ui, count, small);
                        let buttons = button_width(ui, next) + button_width(ui, skip);
                        ui.add_space(ui.available_width() - buttons);
                        if next.is_some_and(|next| button(ui, next).clicked()) {
                            press = Some(Press::Next);
                        }
                        if skip.is_some_and(|skip| button(ui, skip).clicked()) {
                            press = Some(Press::Skip);
                        }
                    });
                });
            if look == Look::Points {
                let rect = words.response.rect;
                let x = point.x.clamp(rect.left() + 18.0, rect.right() - 18.0);
                let top = rect.top();
                ui.painter().add(Shape::convex_polygon(
                    vec![
                        pos2(x - 8.0, top + 0.5),
                        pos2(x, top - 7.0),
                        pos2(x + 8.0, top + 0.5),
                    ],
                    ACCENT,
                    Stroke::NONE,
                ));
            }
            words.response.rect
        });
    // Other words are still placed by the size of the ones before.
    if (area.inner.center().x - area.response.rect.center().x).abs() > 1.0 {
        ctx.request_discard("the tour says something else");
    }
    press
}

fn button_width(ui: &Ui, label: &str) -> f32 {
    let style = |text: String| RichText::new(text).family(semibold()).size(13.0);
    widgets::text_width(ui, label, style) + 16.0
}

/// Dark, underlined words on the lime.
fn button(ui: &mut Ui, label: &str) -> Response {
    let font = FontId::new(13.0, semibold());
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, ON_ACCENT);
    let size = vec2(galley.size().x + 16.0, 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    widgets::automation_id(&response, label);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let shape = rect.shrink2(vec2(0.0, 2.0));
    let pressed = response.is_pointer_button_down_on();
    let dark = if pressed { 0.2 } else { 0.1 * hover };
    let painter = ui.painter();
    painter.rect_filled(shape, 7.0, ON_ACCENT.gamma_multiply(dark));
    let text = Rect::from_center_size(rect.center(), galley.size());
    painter.hline(
        text.x_range(),
        text.bottom() + 1.0,
        Stroke::new(1.0, ON_ACCENT),
    );
    painter.galley(text.min, galley, ON_ACCENT);
    if response.has_focus() {
        painter.rect_stroke(shape, 7.0, Stroke::new(2.0, ON_ACCENT), StrokeKind::Inside);
    }
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// One sentence under Help, for a moment.
fn say(ctx: &egui::Context, help: Rect, words: &str) {
    let id = Id::new("tour-said");
    Area::new(id)
        .order(Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(help.center_bottom() + vec2(0.0, 8.0))
        .constrain_to(ctx.content_rect().shrink(12.0))
        .interactable(false)
        .show(ctx, |ui| {
            let shown = widgets::appear(ui, id.with("shown"), 0.18);
            ui.set_opacity(shown);
            Frame::new()
                .fill(SURFACE_RAISED)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(10.0)
                .inner_margin(Margin::symmetric(14, 9))
                .show(ui, |ui| {
                    ui.set_width(widgets::text_width(ui, words, strong).min(WIDEST + 30.0));
                    let said = widgets::wrapped(ui, words, strong);
                    read_out(ui, &said);
                });
        });
}

/// The window glows on the side where the iPad is.
fn edge(ctx: &egui::Context, window: Rect, side: Side) {
    const DEEP: f32 = 26.0;
    let mut strip = window;
    match side {
        Side::Left => strip.set_right(window.left() + DEEP),
        Side::Right => strip.set_left(window.right() - DEEP),
        Side::Above => strip.set_bottom(window.top() + DEEP),
        Side::Below => strip.set_top(window.bottom() - DEEP),
    }
    let color = |at: Pos2| {
        let outer = match side {
            Side::Left => at.x == window.left(),
            Side::Right => at.x == window.right(),
            Side::Above => at.y == window.top(),
            Side::Below => at.y == window.bottom(),
        };
        ACCENT.gamma_multiply(if outer { 0.6 } else { 0.0 })
    };
    let mut mesh = Mesh::default();
    for at in [
        strip.left_top(),
        strip.right_top(),
        strip.right_bottom(),
        strip.left_bottom(),
    ] {
        mesh.colored_vertex(at, color(at));
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    layer(ctx).add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screens() -> [Screen; 2] {
        let screen = |ipad, left, width| Screen {
            id: (1, left as u32),
            ipad,
            left,
            top: 0,
            width,
            height: 1000,
        };
        [screen(false, 0, 1920), screen(true, -1210, 1210)]
    }

    /// A window of 800 by 600 points.
    fn at(left: f32, top: f32, scale: f32) -> Place {
        Place::new(
            Rect::from_min_size(pos2(left, top), vec2(800.0, 600.0)),
            scale,
        )
    }

    #[test]
    fn the_window_is_on_the_ipad_once_its_middle_is() {
        assert!(!at(-390.0, 100.0, 1.0).on_ipad(&screens()));
        assert!(at(-410.0, 100.0, 1.0).on_ipad(&screens()));
        assert!(!at(-410.0, 1100.0, 1.0).on_ipad(&screens()));
        // The screens are in pixels.
        assert!(at(-410.0, 100.0, 2.0).on_ipad(&screens()));
        assert!(!at(-410.0, 300.0, 2.0).on_ipad(&screens()));
    }

    #[test]
    fn a_window_goes_back_where_it_can_be_seen_and_moved() {
        let there = |place: Place| place.is_on_a_screen(&screens());
        assert!(there(at(100.0, 100.0, 1.0)));
        // Its lower part may hang out, and so may the edge of a large one.
        assert!(there(at(100.0, 900.0, 1.0)));
        assert!(there(at(-8.0, -8.0, 1.0)));
        for (gone, place) in [
            ("on the iPad", at(-1000.0, 100.0, 1.0)),
            ("right of every screen", at(2500.0, 100.0, 1.0)),
            ("its title bar is above them", at(100.0, -400.0, 1.0)),
            ("the same at another scale", at(1000.0, 100.0, 2.0)),
        ] {
            assert!(!there(place), "{gone}");
        }
    }
}
