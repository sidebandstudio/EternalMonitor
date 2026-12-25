//! The GitHub star: a small button at the foot of the home page and in Help,
//! and the question that comes twice at most (`crate::star`).
//!
//! The question is a card in the lower right corner, over the page and
//! without holding it up: everything else stays in reach, and it takes no
//! focus. It never opens the window or brings it to the front.
//!
//! Automation names: the card is "Enjoying EternalMonitor?" with what is
//! under it, and has "Star on GitHub" and "Not now".

use std::time::{Duration, Instant};

use eframe::egui::emath::easing::cubic_out;
use eframe::egui::{
    self, vec2, Align, Align2, Area, Color32, CornerRadius, Frame, Id, Key, Layout, Margin, Order,
    RichText, Sense, Stroke, Ui, WidgetInfo, WidgetType,
};

use super::icons::{self, Icon};
use super::theme::*;
use super::widgets::{self, Tone};
use super::{AnalyzerApp, ClientSnapshot, Page, StatsSnapshot};
use crate::i18n::{self, tr};
use crate::local_time;
use crate::star::{Around, GoodEnd, Next, StarAsk};

pub const REPO_URL: &str = "https://github.com/sidebandstudio/EternalMonitor";

/// The English words stand on one line.
const WIDTH: f32 = 330.0;
const FROM_THE_EDGE: f32 = 20.0;
/// Over the links at the foot of the page.
const FROM_THE_FOOT: f32 = 54.0;
const COMES: f64 = 0.22;
const GOES: f64 = 0.16;
const RISES: f32 = 12.0;
const THANKS_FOR: f64 = 2.4;

#[derive(Default)]
pub(super) struct StarQuestion {
    pub(super) kept: StarAsk,
    /// The stream there is, and whether it ever had a picture.
    stream: Option<(u32, bool)>,
    /// One ended well, and nobody was asked yet.
    ended: Option<GoodEnd>,
    /// The time of the last pass, and when that was.
    pass: Option<(f64, Instant)>,
    /// The page has a notice in this pass.
    pub(super) notice: bool,
    card: Option<Card>,
}

impl StarQuestion {
    pub(super) fn new(kept: StarAsk) -> Self {
        Self {
            kept,
            ..Default::default()
        }
    }

    /// egui's clock stands still while the window is minimised.
    fn time(&mut self, ctx: &egui::Context) -> f64 {
        let pass = ctx.input(|input| input.time);
        let (time, at) = match self.pass {
            Some(last) if last.0 == pass => last,
            _ => *self.pass.insert((pass, Instant::now())),
        };
        time + at.elapsed().as_secs_f64()
    }
}

struct Card {
    glide: Glide,
    /// The star was clicked at this time.
    thanks: Option<f64>,
    /// It keeps its size to say thank you.
    height: f32,
}

/// How far something is in, from 0 to 1. Turned round on the way, it goes on
/// from where it is.
struct Glide {
    comes: bool,
    from: f32,
    since: f64,
}

impl Glide {
    fn new(now: f64) -> Self {
        Self {
            comes: true,
            from: 0.0,
            since: now,
        }
    }

    fn done(&self, now: f64) -> bool {
        now - self.since >= if self.comes { COMES } else { GOES }
    }

    fn at(&self, now: f64) -> f32 {
        let (to, seconds) = if self.comes {
            (1.0, COMES)
        } else {
            (0.0, GOES)
        };
        let part = ((now - self.since) / seconds).clamp(0.0, 1.0) as f32;
        self.from + (to - self.from) * cubic_out(part)
    }

    fn goes(&mut self, now: f64) {
        if self.comes {
            *self = Self {
                comes: false,
                from: self.at(now),
                since: now,
            };
        }
    }
}

enum Press {
    Star,
    NotNow,
}

impl AnalyzerApp {
    /// At the foot of the home page.
    pub(super) fn star_button(&mut self, ui: &mut Ui) {
        if widgets::star_link(ui, self.star_clicked, tr("Star on GitHub")).clicked() {
            self.open_star(ui.ctx());
        }
    }

    /// Opens the repository, from wherever the star was clicked. Nobody is
    /// asked for it afterwards.
    pub(super) fn open_star(&mut self, ctx: &egui::Context) {
        ctx.open_url(egui::OpenUrl::new_tab(REPO_URL));
        if !self.star_clicked {
            self.star_clicked = true;
            tracing::info!("GitHub star clicked");
            self.persist_settings();
        }
        let now = ctx.input(|input| input.time);
        if let Some(card) = self.star.card.as_mut().filter(|card| card.glide.comes) {
            card.thanks.get_or_insert(now);
        }
    }

    /// The feedback question was seen or answered: this one has another day.
    pub(super) fn feedback_has_its_day(&mut self) {
        if self.star.kept.feedback_seen(local_time::today()) {
            self.persist_settings();
        }
    }

    /// Before every pass and while the window is minimised: counts the days
    /// and notices the end of a stream.
    pub(super) fn star_logic(&mut self, ctx: &egui::Context, client: &ClientSnapshot) {
        let picture = client.info.as_ref().filter(|info| !info.only_deck());
        let stream = client
            .session_id
            .zip(picture.map(|info| info.connected_at.elapsed()));
        if stream.is_some() && self.star.kept.observe(stream, local_time::today()) {
            self.persist_settings();
        }
        let now = self.star.time(ctx);
        if let Some(id) = client.session_id {
            let shows = picture.is_some()
                && (self.tablet_mode()
                    || client
                        .report
                        .as_ref()
                        .is_some_and(|report| report.frames_complete > 0));
            let shown = self.star.stream == Some((id, true));
            self.star.stream = Some((id, shown || shows));
            self.star.ended = None;
        } else if let Some((id, true)) = self.star.stream.take() {
            let end = self.control.shared.session.lock().last_end();
            self.star.ended = end
                .filter(|&(ended, _)| ended == id)
                .and_then(|(_, why)| GoodEnd::new(why, now, local_time::today()));
        }
        // Minimised there are no passes, so what they would do is done here.
        if out_of_sight(ctx) {
            if let Some(end) = &mut self.star.ended {
                if end.next(now, local_time::today(), false, false) == Next::Drop {
                    self.star.ended = None;
                }
            }
        }
    }

    /// What is around the card in this pass.
    fn around_the_star(
        &self,
        ctx: &egui::Context,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) -> Around {
        let now = std::time::Instant::now();
        let asks_for_code = || {
            let session = self.control.shared.session.lock();
            session.asking_for_code(now).is_some()
        };
        Around {
            elsewhere: self.page != Page::Home,
            ipad: client.info.is_some() || client.peer.is_some() || asks_for_code(),
            first_steps: self.welcome.is_some() || self.tour_comes_first(),
            update: self.updates.notice().is_some()
                || self.updates.available_version().is_some()
                || self.updates.quiet()
                || self.update_said.is_some(),
            news: self.news.waits || self.news.small.is_some(),
            notice: self.star.notice
                || self.restart.busy()
                || self.in_the_way(snap, client).is_some(),
            open: self.feedback.is_some()
                || self.connection_check.is_some()
                || self.cable_window_open
                || self.quit_ask.is_open()
                || self.home.naming.is_some()
                || ctx.text_edit_focused()
                || egui::Popup::is_any_open(ctx),
        }
    }

    /// At every pass of the window, after everything else is drawn.
    pub(super) fn star_question(
        &mut self,
        ctx: &egui::Context,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
    ) {
        if self.star.ended.is_none() && self.star.card.is_none() {
            return;
        }
        let now = ctx.input(|input| input.time);
        let calm = self.around_the_star(ctx, snap, client).is_calm();
        if let Some(end) = self.star.ended.as_mut().filter(|_| !out_of_sight(ctx)) {
            let today = local_time::today();
            match end.next(now, today, true, somebody_acts(ctx)) {
                Next::Wait(left) => {
                    if let Some(left) = left {
                        ctx.request_repaint_after(Duration::from_secs_f64(left));
                    }
                }
                Next::Drop => self.star.ended = None,
                Next::Ask => {
                    self.star.ended = None;
                    let feedback = self.feedback_ask.due(false);
                    if calm && self.star.kept.due(today, self.star_clicked, feedback) {
                        self.star.kept.asked(today);
                        self.star.card = Some(Card {
                            glide: Glide::new(now),
                            thanks: None,
                            height: 0.0,
                        });
                        tracing::info!(times = self.star.kept.asked, "Asked for a GitHub star");
                        self.persist_settings();
                    }
                }
            }
        }
        let Some(card) = &mut self.star.card else {
            return;
        };
        let thanked = card.thanks.is_some_and(|since| now - since >= THANKS_FOR);
        if !calm || thanked {
            card.glide.goes(now);
        }
        if !card.glide.comes && card.glide.done(now) {
            self.star.card = None;
            return;
        }
        let asks = card.glide.comes && card.thanks.is_none();
        let mut press = draw(ctx, card, now);
        if !card.glide.done(now) {
            ctx.request_repaint();
        } else if let Some(since) = card.thanks {
            let left = (since + THANKS_FOR - now).max(0.0);
            ctx.request_repaint_after(Duration::from_secs_f64(left));
        }
        if asks && ctx.input(|input| input.key_pressed(Key::Escape)) {
            press = Some(Press::NotNow);
        }
        match press {
            Some(Press::Star) => self.open_star(ctx),
            Some(Press::NotNow) => {
                card.glide.goes(now);
                self.star.kept.not_now();
                self.persist_settings();
            }
            None => return,
        }
        ctx.request_repaint();
    }
}

fn out_of_sight(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        let window = input.viewport();
        window.visible() == Some(false) || window.minimized == Some(true)
    })
}

/// A click, a key or the wheel. Moving the mouse away is nothing, and so is
/// letting go of the keys that brought the window up.
fn somebody_acts(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        input.pointer.any_down()
            || input.pointer.any_pressed()
            || input.events.iter().any(|event| {
                matches!(
                    event,
                    egui::Event::Key { pressed: true, .. }
                        | egui::Event::Text(_)
                        | egui::Event::MouseWheel { .. }
                        | egui::Event::Touch { .. }
                )
            })
    })
}

fn draw(ctx: &egui::Context, card: &mut Card, now: f64) -> Option<Press> {
    let shown = card.glide.at(now);
    let below = (1.0 - shown) * widgets::moving(ctx, RISES);
    let corner = ctx.content_rect().right_bottom() - vec2(FROM_THE_EDGE, FROM_THE_FOOT);
    let mut press = None;
    Area::new(Id::new("star-question"))
        .order(Order::Middle)
        .pivot(Align2::RIGHT_BOTTOM)
        .fixed_pos(corner + vec2(0.0, below))
        .constrain(false)
        .fade_in(false)
        .interactable(card.glide.comes)
        .show(ctx, |ui| {
            ui.set_opacity(shown);
            Frame::new()
                .fill(SURFACE_RAISED)
                .stroke(Stroke::new(1.0, BORDER_STRONG))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::same(16))
                .shadow(egui::Shadow {
                    offset: [0, 10],
                    blur: 32,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                })
                .show(ui, |ui| {
                    if card.thanks.is_some() {
                        thank_you(ui, card.height);
                    } else {
                        press = question(ui);
                        card.height = ui.min_rect().height();
                    }
                });
        });
    press
}

fn question(ui: &mut Ui) -> Option<Press> {
    let title = tr("Enjoying EternalMonitor?");
    let body = tr("It's free and open source. A GitHub star goes a long way :)");
    let (star, not_now) = (tr("Star on GitHub"), tr("Not now"));
    say(ui, &[title, body]);
    let buttons = widgets::button_width(ui, Some(Icon::Star), star)
        + 8.0
        + widgets::button_width(ui, None, not_now);
    ui.set_width(buttons.max(WIDTH));
    ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
    widgets::wrapped(ui, title, |text| {
        RichText::new(text)
            .family(semibold())
            .size(15.0)
            .color(TEXT)
    });
    let words = i18n::logical(body).unwrap_or(body);
    widgets::wrapped(ui, body, muted)
        .widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, spoken(words)));
    ui.add_space(10.0);
    let mut press = None;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if widgets::button(ui, Tone::Primary, Some(Icon::Star), star).clicked() {
            press = Some(Press::Star);
        }
        if widgets::button(ui, Tone::Ghost, None, not_now).clicked() {
            press = Some(Press::NotNow);
        }
    });
    press
}

fn thank_you(ui: &mut Ui, height: f32) {
    let thanks = tr("Thank you!");
    say(ui, &[thanks]);
    let style = |text: String| {
        RichText::new(text)
            .family(semibold())
            .size(15.0)
            .color(TEXT)
    };
    let width = ui.min_rect().width().max(WIDTH);
    ui.set_min_size(vec2(width, height));
    let words = 18.0 + 10.0 + widgets::text_width(ui, thanks, style);
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.add_space((width - words) / 2.0 - 10.0);
        let (rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        icons::paint_star(ui.painter(), rect.center(), 8.0, 0.0, ACCENT, true);
        widgets::wrapped(ui, thanks, style);
    });
}

/// Without the smiley, which would be read as a colon and a bracket.
fn spoken(text: &str) -> &str {
    text.strip_suffix(":)").map_or(text, str::trim_end)
}

/// Read out once, when there is a pause.
fn say(ui: &Ui, words: &[&str]) {
    // Screen readers put right-to-left text in order themselves.
    let words = words
        .iter()
        .map(|&text| spoken(i18n::logical(text).unwrap_or(text)));
    let words = words.collect::<Vec<_>>().join(" ");
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(egui::accesskit::Role::Group);
        node.set_live(egui::accesskit::Live::Polite);
        node.set_label(words);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_comes_and_goes_and_turns_round_without_a_jump() {
        let mut glide = Glide::new(10.0);
        assert_eq!(glide.at(10.0), 0.0);
        assert!(glide.at(10.05) > 0.4, "it is quick at first");
        assert!(!glide.done(10.21) && glide.done(10.23));
        assert_eq!(glide.at(10.23), 1.0);

        // Answered while it comes in.
        let half = glide.at(10.06);
        assert!(half < 1.0);
        glide.goes(10.06);
        assert_eq!(glide.at(10.06), half);
        let mut last = half;
        for step in 1..=16 {
            let at = glide.at(10.06 + f64::from(step) / 100.0);
            assert!(at <= last, "{step}: {at} after {last}");
            last = at;
        }
        assert!(glide.done(10.23) && last < 0.001);
        // A second answer changes nothing.
        let on_the_way = glide.at(10.1);
        glide.goes(10.1);
        assert_eq!(glide.at(10.1), on_the_way);
    }
}
