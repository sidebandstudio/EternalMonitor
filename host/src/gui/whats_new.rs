//! What's new: once after an update that brought something big, and any time
//! from Help and Settings. The things on the left, a scene and "Try it" for
//! the chosen one on the right, and the fixes in one closed line below. "All
//! changes" lists every release.
//!
//! Automation names: the cards are radio buttons named by their titles; the
//! line with the fixes is a switch, "3 fixes"; then "Play again", "Try it",
//! "All changes" and "Done".

use eframe::egui::{
    self, pos2, vec2, CornerRadius, CursorIcon, FontId, Frame, Key, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType,
};

use super::icons::{self, Icon};
use super::scenes;
use super::theme::*;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, Page, Platform};
use crate::i18n::{self, tr, trf};
use crate::whats_new::{self, Kind, Since, Thing, Try, Words};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LIST: f32 = 272.0;

#[derive(Default)]
pub(super) struct WhatsNew {
    /// The last version this window told about, as saved.
    pub(super) seen: Option<String>,
    /// The one saved before that.
    before: Option<String>,
    /// It came by itself after an update.
    by_itself: bool,
    /// What the page shows, from when it opens.
    shown: Since,
    /// Left for "Try it", or it came at a bad moment: the bar at the top
    /// leads back to it.
    pub(super) waits: bool,
    /// A small update has just been installed, and the home page says so.
    pub(super) small: Option<Since>,
    from: Option<Page>,
    chosen: usize,
    /// An arrow key was pressed in the pass before: the focus moves after it.
    arrow: bool,
    /// When the scene began, in the window's time.
    began: Option<f64>,
    fixes_open: bool,
    fixes_opened: Option<f64>,
    /// The releases whose fixes are open in All changes.
    open: Vec<usize>,
}

impl WhatsNew {
    pub(super) fn new(seen: Option<String>) -> Self {
        Self {
            seen,
            ..Self::default()
        }
    }
}

/// `words` as drawn in the window's language.
pub(super) fn said(words: &Words) -> String {
    let (here, english) = whats_new::read(words, i18n::active());
    i18n::given(here, english)
}

/// Between the words "New", "Better" and "Fixed" and what they are about.
const WORD_GAP: f32 = 18.0;

fn word(kind: Kind) -> (&'static str, egui::Color32) {
    match kind {
        Kind::New => (tr("New"), ACCENT),
        Kind::Better => (tr("Better"), mix(TEXT_MUTED, ACCENT, 48)),
        Kind::Fixed => (tr("Fixed"), TEXT_MUTED),
    }
}

/// "New", "Better" or "Fixed" in its colour, in a column at least `width`
/// wide.
fn kind_word(ui: &mut Ui, kind: Kind, width: f32) -> Response {
    let (text, color) = word(kind);
    let font = FontId::new(BODY, semibold());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = vec2(galley.size().x.max(width), galley.size().y);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, text));
    widgets::automation_id(&response, text);
    ui.painter().galley(rect.min, galley, color);
    response
}

/// What a release brings, in one grid wherever it is listed: the kind, as wide
/// as the longest of the three words, then the thing. `things` are titles with
/// what there is to say about them. The fixes are the last row, closed until
/// it is clicked, and stand at the same edge.
pub(super) fn grid(
    ui: &mut Ui,
    things: &[(Kind, String, String)],
    fixes: &[String],
    open: &mut bool,
) {
    let width = [Kind::New, Kind::Better, Kind::Fixed]
        .map(|kind| {
            widgets::text_width(ui, word(kind).0, |text| {
                RichText::new(text).size(BODY).family(semibold())
            })
        })
        .into_iter()
        .fold(0.0, f32::max);
    let row = |ui: &mut Ui, kind, content: &mut dyn FnMut(&mut Ui, Response)| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = vec2(WORD_GAP, 0.0);
            let kind = kind_word(ui, kind, width);
            ui.vertical(|ui| content(ui, kind));
        });
    };
    ui.spacing_mut().item_spacing.y = 9.0;
    // New things first, then what is better, each in the order of the release.
    let mut things: Vec<_> = things.iter().collect();
    things.sort_by_key(|(kind, ..)| *kind);
    for (kind, title, text) in things {
        row(ui, *kind, &mut |ui, _| {
            widgets::wrapped(ui, title, |title| {
                RichText::new(title).size(BODY).color(TEXT)
            });
            if !text.is_empty() {
                ui.add_space(2.0);
                widgets::wrapped(ui, text, muted);
            }
        });
    }
    if fixes.is_empty() {
        return;
    }
    row(ui, Kind::Fixed, &mut |ui, kind| {
        let regular = egui::FontFamily::Proportional;
        let line = widgets::fold_line(ui, &i18n::fixes(fixes.len()), regular, *open);
        ui.ctx().accesskit_node_builder(line.id, |node| {
            node.set_described_by(vec![kind.id.accesskit_id()])
        });
        if line.clicked() {
            *open = !*open;
        }
        widgets::fold(ui, "fixes", *open, |ui| {
            ui.add_space(7.0);
            for (n, fix) in fixes.iter().enumerate() {
                if n > 0 {
                    ui.add_space(5.0);
                }
                widgets::wrapped(ui, fix, |fix| {
                    RichText::new(fix).size(BODY).color(TEXT_MUTED)
                });
            }
        });
    });
}

/// "Your iPad and your settings are still here."
fn calm_line(ui: &mut Ui, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (sign, _) = ui.allocate_exact_size(vec2(14.0, 17.0), Sense::hover());
        let sign = Rect::from_center_size(sign.center(), vec2(13.0, 13.0));
        icons::paint(ui.painter(), sign, Icon::Check, ACCENT);
        ui.vertical(|ui| {
            widgets::wrapped(ui, text, |text| {
                RichText::new(text).size(BODY).color(TEXT_MUTED)
            });
        });
    });
}

impl AnalyzerApp {
    /// At launch, once per version: what came with it. A new install says
    /// nothing: its first settings name this version already, and until its
    /// first start is over it is no news either.
    pub fn telling_whats_new(mut self) -> Self {
        let seen = self.news.seen.replace(CURRENT.into());
        if seen.as_deref() == Some(CURRENT) {
            return self;
        }
        self.persist_settings();
        if self.welcome.is_some() {
            // Nothing is new to someone who has not begun yet.
            self.updates.told_updated();
            return self;
        }
        // A Beta from before this page told nothing, so its own release is news.
        let from = self.updates.updated_from();
        let before = from
            .filter(|from| seen.is_some() || !whats_new::same_release(from, CURRENT))
            .or(seen.clone());
        let since = whats_new::since(before.as_deref(), CURRENT, self.platform);
        if since.cards.is_empty() {
            if !(since.others.is_empty() && since.fixes.is_empty()) {
                self.news.small = Some(since);
            }
        } else if self.sign_in.is_some() {
            // Nobody is looking at a window that starts with Windows.
            self.news.waits = true;
        } else {
            self.open_whats_new();
            self.news.shown = since;
            self.news.by_itself = true;
            self.news.before = seen;
        }
        self
    }

    /// What's new of a release with a great many fixes.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn preview_many_fixes(&mut self) {
        let few = self.news.shown.fixes.clone();
        self.news.shown.fixes = few.into_iter().cycle().take(12).collect();
    }

    /// From Help, Settings or the bar at the top.
    pub(super) fn open_whats_new(&mut self) {
        // The page says it, so the home page doesn't once more.
        self.updates.told_updated();
        if self.page != Page::WhatsNew {
            self.news.from = (self.page != Page::Changes).then_some(self.page);
        }
        let unseen = self.news.seen.as_deref() != Some(CURRENT);
        self.news = WhatsNew {
            seen: Some(CURRENT.into()),
            shown: whats_new::latest_page(CURRENT, self.platform),
            from: self.news.from,
            ..Default::default()
        };
        self.page = Page::WhatsNew;
        if unseen {
            self.persist_settings();
        }
    }

    /// A device asks for the code. The page that came by itself was hardly
    /// seen: the bar at the top leads back to it, and so does the next start.
    pub(super) fn whats_new_makes_way(&mut self) {
        if self.page == Page::WhatsNew && self.news.by_itself {
            self.news.waits = true;
            self.news.seen = self.news.before.clone();
            self.persist_settings();
        }
    }

    pub(super) fn whats_new_is_back(&mut self) {
        if self.page == Page::WhatsNew && self.news.by_itself {
            self.news.waits = false;
            self.news.seen = Some(CURRENT.into());
            self.persist_settings();
        }
    }

    pub(super) fn open_changes(&mut self) {
        self.news.open.clear();
        self.page = Page::Changes;
    }

    /// Done, Back and Escape.
    pub(super) fn leave_whats_new(&mut self) {
        self.news.waits = false;
        self.page = self.news.from.take().unwrap_or(Page::Home);
    }

    pub(super) fn whats_new_came_by_itself(&self) -> bool {
        self.news.by_itself
    }

    pub(super) fn whats_new_page(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);
        let heading = ui.label(title(tr("What's new in EternalMonitor")));
        widgets::automation_id(&heading, tr("What's new in EternalMonitor"));
        if self.news.by_itself && self.last_ipad.is_some() {
            ui.add_space(7.0);
            let calm = tr("Your iPad and your settings are still here.");
            calm_line(ui, calm);
        }
        ui.add_space(14.0);
        let chosen = self.news.chosen;
        let mut leads_to = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.vertical(|ui| {
                ui.set_width(LIST);
                ui.spacing_mut().item_spacing.y = 8.0;
                for (at, thing) in self.news.shown.cards.iter().enumerate() {
                    let card = thing_card(ui, thing, at == chosen);
                    // The arrow keys go from card to card. Tab leaves the
                    // chosen one alone, or it would never get to "Try it".
                    let arrived = card.gained_focus() && self.news.arrow;
                    if (card.clicked() || arrived) && at != self.news.chosen {
                        self.news.chosen = at;
                        self.news.began = None;
                    }
                }
            });
            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if let Some(thing) = self.news.shown.cards.get(chosen) {
                    leads_to = chosen_thing(ui, thing, chosen, &mut self.news.began);
                }
            });
        });
        ui.add_space(14.0);
        let list: Vec<_> = self
            .news
            .shown
            .fixes
            .iter()
            .map(|f| said(&f.title))
            .collect();
        if !list.is_empty() {
            let was = self.news.fixes_open;
            let card = list_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                grid(ui, &[], &list, &mut self.news.fixes_open);
            });
            let now = ui.input(|input| input.time);
            if self.news.fixes_open != was {
                self.news.fixes_opened = self.news.fixes_open.then_some(now);
            }
            // What opens stays in sight, also below the edge of the window.
            if self.news.fixes_opened.is_some_and(|at| now - at < 0.4) {
                ui.scroll_to_rect_animation(
                    card.response.rect,
                    None,
                    egui::style::ScrollAnimation::none(),
                );
            }
        }
        self.news.arrow = ui.input(|input| {
            let arrows = [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::ArrowLeft,
                Key::ArrowRight,
            ];
            arrows.into_iter().any(|arrow| input.key_pressed(arrow))
        });
        if let Some(leads_to) = leads_to {
            self.try_it(leads_to);
        }
    }

    /// Under What's new, where a long list can't push it away.
    pub(super) fn whats_new_end(&mut self, ui: &mut Ui) {
        if self.page != Page::WhatsNew {
            return;
        }
        let (mut all, mut done) = (false, false);
        egui::Panel::bottom("whats-new-end")
            .show_separator_line(false)
            .frame(Frame::new().fill(CANVAS))
            .show(ui, |ui| {
                let side = super::page_side(ui.available_width(), self.page);
                let page = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        all = widgets::quiet_link(ui, tr("All changes")).clicked();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            done = widgets::button(ui, Tone::Primary, None, tr("Done")).clicked();
                        });
                    });
                    ui.add_space(14.0);
                });
            });
        if all {
            self.open_changes();
        } else if done {
            self.leave_whats_new();
        }
    }

    fn try_it(&mut self, leads_to: Try) {
        self.page = Page::Home;
        self.news.waits = true;
        self.news.from = None;
        match leads_to {
            Try::Home | Try::Other => self.home.another = false,
            // The code, whichever device was last here.
            Try::Connect => self.home.another = true,
            Try::Fix => self.fix_a_problem(None),
            Try::Buttons => self.page = Page::Buttons,
        }
    }

    pub(super) fn changes_page(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add_space(4.0);
        let heading = ui.label(title(tr("All changes")));
        widgets::automation_id(&heading, tr("All changes"));
        for (at, release) in whats_new::all(CURRENT, self.platform)
            .into_iter()
            .enumerate()
        {
            ui.add_space(GAP);
            let version = release.version.to_string();
            let heading = trf("Version {version}", &[("version", &version)]);
            let heading = ui.label(muted(&heading).family(medium()));
            widgets::automation_id(
                &heading,
                &trf("Version {version}", &[("version", &version)]),
            );
            ui.add_space(8.0);
            let (fixed, others): (Vec<_>, Vec<_>) = release
                .things(self.platform)
                .partition(|thing| thing.kind == Kind::Fixed);
            let fixed: Vec<_> = fixed.iter().map(|thing| said(&thing.title)).collect();
            let others: Vec<_> = others
                .iter()
                .map(|thing| {
                    let text = if thing.text.is_empty() {
                        String::new()
                    } else {
                        said(&thing.text)
                    };
                    (thing.kind, said(&thing.title), text)
                })
                .collect();
            let was = self.news.open.contains(&at);
            let mut open = was;
            ui.push_id(at, |ui| {
                list_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    grid(ui, &others, &fixed, &mut open);
                });
            });
            if open != was {
                self.news.open.retain(|release| *release != at);
                self.news.open.extend(open.then_some(at));
            }
        }
    }

    pub(super) fn leave_changes(&mut self) {
        self.page = Page::WhatsNew;
        self.news.began = None;
    }

    /// The way back to it at the top, with a dot.
    pub(super) fn whats_new_button(&mut self, ui: &mut Ui) {
        if !self.news.waits {
            return;
        }
        let button = widgets::tool_button(ui, Icon::Spark, tr("What's new"));
        let point = super::window_bar::point(ui.ctx());
        let dot = button.rect.left_top() + vec2(26.0, 8.0) * point;
        ui.painter().circle_filled(dot, 3.0 * point, ACCENT);
        if button.clicked() {
            self.open_whats_new();
        }
    }

    /// The row in Settings > Help.
    pub(super) fn whats_new_row(&mut self, ui: &mut Ui) {
        let show = tr("Show");
        let mut clicked = false;
        widgets::setting_row(
            ui,
            tr("What's new"),
            tr("The best of this version, and all changes."),
            widgets::button_width(ui, None, show),
            |ui| clicked = widgets::button(ui, Tone::Secondary, None, show).clicked(),
        );
        if clicked {
            self.open_whats_new();
        }
    }
}

/// Around a [`grid`] on a page.
fn list_frame() -> Frame {
    widgets::list_card().inner_margin(egui::Margin::symmetric(16, 14))
}

/// One thing on the left, a radio button.
fn thing_card(ui: &mut Ui, thing: &Thing, chosen: bool) -> Response {
    const PAD: f32 = 12.0;
    let text = said(&thing.title);
    let width = ui.available_width();
    let galley = widgets::wrapped_galley(ui, &text, width - 2.0 * PAD, strong);
    let word = ui.fonts_mut(|fonts| fonts.row_height(&FontId::new(BODY, semibold())));
    let height = 2.0 * PAD - 2.0 + word + 4.0 + galley.size().y;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| WidgetInfo::selected(WidgetType::RadioButton, true, chosen, &text));
    widgets::automation_id(&response, &text);
    let on = ui.ctx().animate_bool_with_time(
        response.id.with("on"),
        chosen,
        widgets::moving(ui.ctx(), 0.14),
    );
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let rest = SURFACE.lerp_to_gamma(SURFACE_RAISED, hover);
    ui.painter().rect(
        rect,
        CornerRadius::same(12),
        rest.lerp_to_gamma(mix(SURFACE, ACCENT, 8), on),
        Stroke::new(1.0 + 0.5 * on, BORDER.lerp_to_gamma(ACCENT, on)),
        StrokeKind::Inside,
    );
    widgets::focus_ring(ui, &response, rect, 12.0);
    let inside = rect.shrink2(vec2(PAD, PAD - 1.0));
    // Not a scope: the next card begins under this one, not under its texts.
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(inside));
    let kind = kind_word(&mut inner, thing.kind, 0.0);
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_described_by(vec![kind.id.accesskit_id()])
    });
    let at = pos2(inside.left(), kind.rect.bottom() + 4.0);
    ui.painter().galley(at, galley, TEXT);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// The scene, the words and "Try it" of the chosen thing.
fn chosen_thing(ui: &mut Ui, thing: &Thing, at: usize, began: &mut Option<f64>) -> Option<Try> {
    let now = ui.input(|input| input.time);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(scenes::size(width), Sense::hover());
    if let Some(scene) = thing.scene {
        let since = *began.get_or_insert(now);
        scenes::show(ui, rect, scene, now - since);
        if widgets::moving(ui.ctx(), 1.0) > 0.0 {
            let corner = Rect::from_min_size(rect.max - vec2(40.0, 40.0), vec2(30.0, 30.0));
            let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(corner));
            if widgets::icon_button(&mut corner, Icon::Refresh, tr("Play again")).clicked() {
                *began = None;
            }
        }
    }
    ui.add_space(14.0);
    let shown = widgets::appear(ui, egui::Id::new(("whats-new-text", at)), 0.2);
    let mut leads_to = None;
    ui.scope(|ui| {
        ui.set_opacity(shown);
        let title = widgets::wrapped(ui, &said(&thing.title), |text| {
            RichText::new(text)
                .family(semibold())
                .size(17.0)
                .color(TEXT)
        });
        ui.ctx().accesskit_node_builder(title.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
        });
        ui.add_space(5.0);
        widgets::wrapped(ui, &said(&thing.text), |text| {
            RichText::new(text).size(BODY).color(TEXT_MUTED)
        });
        if let Some(to) = thing.leads_to {
            ui.add_space(12.0);
            if widgets::button(ui, Tone::Secondary, None, tr("Try it")).clicked() {
                leads_to = Some(to);
            }
        }
    });
    leads_to
}

/// Whether there is anything to show in Help and Settings.
pub(super) fn exists(platform: Platform) -> bool {
    !whats_new::all(CURRENT, platform).is_empty()
}
