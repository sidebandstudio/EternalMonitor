//! The line about updates at the bottom of the window, the update rows in
//! Settings, and the notices shown when an iPad cannot connect because of a
//! version difference or runs an older app.
//!
//! The line says what is ready, the best thing about it and how long it takes,
//! and has one main button.
//! Later puts it away for a week, then for a month, and then there is only a
//! small "Update" at the top. Nothing else asks: no dialog over the window and
//! no notification.

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Ui,
    WidgetInfo, WidgetType,
};
use eternal_updater::WindowWords;

use super::icons::{self, Icon};
use super::theme::*;
use super::whats_new;
use super::widgets::{self, Tone, GAP};
use super::{AnalyzerApp, ClientSnapshot, Page, Platform};
use crate::fix::Problem;
use crate::handoff::Handoff;
use crate::i18n::{self, join, tr, trf};
use crate::updates::{
    Again, CheckStatus, Failure, LeftOut, Notice, OlderSide, IPAD_OUT_OF_DATE, WEBSITE_DOWNLOAD,
};
use crate::whats_new::Kind;

/// How long the answer to Later stays.
const SAID_FOR: f64 = 4.5;

/// The first picture on an iPad after Setup is logged, once.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct UpdateVideo {
    pub(super) waiting: bool,
}

impl UpdateVideo {
    fn observe(&mut self, session_id: Option<u32>, report: Option<super::ReceiverReport>) -> bool {
        let shown = session_id.is_some()
            && report.is_some_and(|r| r.frames_complete > 0 && r.decode_fps_x10 > 0);
        shown && std::mem::take(&mut self.waiting)
    }
}

/// What the line is about, kept while it closes.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Line {
    Update(Notice),
    Said(Again),
}

/// Title, text and main button when an update did not finish. "Everything
/// works as before" only where Setup has not touched a file. An AI agent can
/// have held the app's files with its helper: said only where one is
/// connected.
fn did_not_finish(failure: Failure, agents: bool) -> (&'static str, &'static str, &'static str) {
    let as_before = tr("Nothing was changed. Everything works as before.");
    let again = tr("Try again");
    let once_more = tr("Update again");
    match failure {
        Failure::Download => (
            tr("The download didn't come through"),
            tr("Everything works as before. Check the internet, then try again."),
            again,
        ),
        Failure::Damaged => (
            tr("The download was damaged, so we threw it away"),
            as_before,
            tr("Get it again"),
        ),
        Failure::Start => (tr("The update couldn't start"), as_before, again),
        Failure::Refused => (tr("Not updated. Windows needs a Yes"), as_before, again),
        Failure::StillOpen => (
            tr("EternalMonitor was still open somewhere else"),
            tr("Nothing was changed. Restart the PC, then try again."),
            again,
        ),
        Failure::FilesInUse { agent_possible } => (
            tr("Another program was using EternalMonitor's files"),
            if agents && agent_possible {
                tr("Close your AI agent, then update again.")
            } else {
                tr("Restart the PC, then update again.")
            },
            once_more,
        ),
        Failure::Stopped => (
            tr("The update was stopped halfway"),
            tr("Update again, so that nothing is missing."),
            once_more,
        ),
        Failure::Setup => (
            tr("Setup couldn't finish"),
            tr("Update again. If that doesn't help, get it from the website."),
            once_more,
        ),
        Failure::Unknown => (
            tr("The update was interrupted"),
            tr("Update again. If that doesn't help, get it from the website."),
            once_more,
        ),
    }
}

/// A frame with an icon, a title, a text and buttons on its right, and a bar
/// along its lower edge while something is on its way.
struct Look<'a> {
    icon: Icon,
    color: Color32,
    title: &'a str,
    /// Sentences. Where they don't fit on one line, only the first is said.
    body: &'a [&'a str],
    /// What `body` says in its other state. The taller of the two makes the
    /// height, so that nothing moves when it changes.
    or_body: &'a [&'a str],
    /// How far the whole update is, from the click until the app is back.
    part: Option<f32>,
    buttons: &'a [&'a str],
}

fn line(ui: &mut Ui, look: Look<'_>, under: impl FnOnce(&mut Ui), buttons: impl FnOnce(&mut Ui)) {
    /// The icon and the gap behind it. Everything else begins there.
    const EDGE: f32 = 31.0;
    /// Less than this next to the buttons, and they get a line of their own.
    const NARROWEST: f32 = 240.0;
    if look.color == WARNING {
        widgets::note_warning(ui.ctx());
    }
    let frame = Frame::new()
        .fill(mix(SURFACE, look.color, 6))
        .stroke(Stroke::new(1.0, mix(SURFACE, look.color, 18)))
        .corner_radius(12.0)
        .inner_margin(Margin::same(16));
    let title = |text: String| {
        RichText::new(text)
            .family(semibold())
            .size(14.5)
            .color(TEXT)
    };
    let body = |text: String| RichText::new(text).size(BODY).color(TEXT_MUTED);
    let drawn = frame.show(ui, |ui| {
        let inner = ui.available_width();
        ui.set_width(inner);
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        let beside = inner - EDGE - widgets::buttons_width(ui, look.buttons) - 16.0;
        let below = !look.buttons.is_empty() && beside < NARROWEST;
        let width = if below || look.buttons.is_empty() {
            inner - EDGE
        } else {
            beside
        };
        let title_height = widgets::wrapped_galley(ui, look.title, width, title)
            .size()
            .y;
        let said = |ui: &Ui, sentences: &[&str]| match sentences {
            [] => String::new(),
            [only] => only.to_string(),
            [first, ..] => {
                let all = join(sentences);
                let fits = widgets::wrapped_galley(ui, &all, width, body).rows.len() == 1;
                if fits {
                    all
                } else {
                    first.to_string()
                }
            }
        };
        let text = said(ui, look.body);
        let body_height = [&text, &said(ui, look.or_body)]
            .into_iter()
            .filter(|text| !text.is_empty())
            .map(|text| 3.0 + widgets::wrapped_galley(ui, text, width, body).size().y)
            .fold(0.0, f32::max);
        let texts = title_height + body_height;
        let height = if below || look.buttons.is_empty() {
            texts
        } else {
            texts.max(34.0)
        };
        let (head, _) = ui.allocate_exact_size(vec2(inner, height), Sense::hover());
        let top = head.top() + (height - texts) / 2.0;
        let first_line =
            ui.fonts_mut(|fonts| fonts.row_height(&egui::FontId::new(14.5, semibold())) / 2.0);
        let icon =
            Rect::from_center_size(pos2(head.left() + 9.0, top + first_line), vec2(18.0, 18.0));
        icons::paint(ui.painter(), icon, look.icon, look.color);
        let place = Rect::from_min_size(pos2(head.left() + EDGE, top), vec2(width, texts));
        let mut words = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(place)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        let heading = widgets::wrapped(&mut words, look.title, title);
        ui.ctx().accesskit_node_builder(heading.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
        });
        if !text.is_empty() {
            words.add_space(3.0);
            widgets::wrapped(&mut words, &text, body);
        }
        let place = if below {
            ui.add_space(12.0);
            ui.allocate_exact_size(vec2(inner, 34.0), Sense::hover()).0
        } else {
            head
        };
        if !look.buttons.is_empty() {
            let mut right = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(place)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            right.spacing_mut().item_spacing.x = 8.0;
            buttons(&mut right);
        }
        Frame::new()
            .inner_margin(Margin {
                left: EDGE as i8,
                ..Margin::ZERO
            })
            .show(ui, under);
    });
    if let Some(part) = look.part {
        progress(ui, drawn.response.rect, part);
    }
}

fn progress(ui: &Ui, frame: Rect, part: f32) {
    let track = Rect::from_min_max(
        pos2(frame.left() + 12.0, frame.bottom() - 4.0),
        pos2(frame.right() - 12.0, frame.bottom() - 1.0),
    );
    let id = ui.id().with("update-progress");
    let shown = ui
        .ctx()
        .animate_value_with_time(id, part, widgets::moving(ui.ctx(), 0.25));
    let response = ui.interact(track, id, Sense::hover());
    response.widget_info(|| WidgetInfo::new(WidgetType::ProgressIndicator));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_label(i18n::logical(tr("Update")).unwrap_or(tr("Update")));
        node.set_numeric_value(f64::from((part * 100.0).round()));
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(100.0);
    });
    let radius = CornerRadius::same(2);
    ui.painter().rect_filled(track, radius, BORDER);
    let filled = track.with_max_x(egui::lerp(track.x_range(), shown));
    ui.painter().rect_filled(filled, radius, ACCENT);
}

/// Settings and Try the Beta give the same answer. A saved offer is still
/// usable when the latest check couldn't get through.
pub(super) fn check_description(status: CheckStatus, available: Option<&str>) -> Option<String> {
    if status == CheckStatus::Checking {
        return Some(tr("Checking").to_string());
    }
    let ready =
        available.map(|version| trf("Version {version} is ready.", &[("version", version)]));
    match (status, ready) {
        (CheckStatus::Failed(reason), Some(offer)) => Some(join(&[&offer, reason.advice()])),
        (CheckStatus::Failed(reason), None) => Some(reason.advice().to_string()),
        (CheckStatus::UpToDate, None) => Some(tr("You have the latest version.").to_string()),
        (_, offer) => offer,
    }
}

impl AnalyzerApp {
    /// Exercise the installed-copy controls in the offline GUI harness.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn preview_setup_copy(&mut self) {
        self.updates.preview_setup_copy();
    }

    /// The download as it goes, or `None` once Setup is about to run.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn preview_download(&mut self, done: Option<f32>) {
        self.updates.preview_download(done);
    }

    /// The line after an update that brought nothing but fixes.
    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn preview_small_update(&mut self) {
        let mut since = crate::whats_new::latest_page(env!("CARGO_PKG_VERSION"), self.platform);
        since.cards.clear();
        since.fixes.truncate(2);
        self.news.small = Some(since);
    }

    /// A queued update starts once streaming stops; the window closes for
    /// Setup.
    pub(super) fn tick_updates(&mut self, ctx: &egui::Context, client: &ClientSnapshot) {
        if crate::build_identity::DEVELOPER {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            let beta = self.gets_betas();
            self.linux_releases
                .tick(self.settings_check_updates, beta, ctx);
            return;
        }
        // Capture can pause during a lock screen or a display change. The
        // update must wait for the session to end, even then.
        let streaming = client.info.is_some();
        if self.update_video.observe(client.session_id, client.report) {
            // The diagnostics batch already includes the running version.
            tracing::info!("post_update result=ipad_received_video");
        }
        if self.updates.tick(streaming) {
            // Setup is waiting for this process to exit. Close the normal way
            // so the stream, virtual display and mDNS shut down cleanly.
            if self.updates.notice() == Some(Notice::Installing) {
                self.agents_hear_of_the_update();
            }
            self.close_without_asking(ctx);
        }
    }

    /// Says that the versions don't work together, on every page.
    pub(super) fn mismatch_notice(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        if client.info.is_some() {
            // A connected iPad means the versions work together.
            crate::updates::clear_mismatch();
        } else if let Some(side) = crate::updates::recent_mismatch() {
            self.mismatch_banner(ui, side);
        }
    }

    /// What the line says now. An offer is only on the home page, and what is
    /// under way on every page.
    fn update_line_now(&mut self, now: f64) -> Option<Line> {
        self.update_said = self.update_said.filter(|(_, since)| now - since < SAID_FOR);
        let notice = self.updates.notice();
        let everywhere =
            |notice: &Notice| !matches!(notice, Notice::Available(_) | Notice::Updated);
        if self.welcome.is_some() {
            // One thing at a time: the rest comes once the first start is over.
            return notice.filter(everywhere).map(Line::Update);
        }
        if let (None | Some(Notice::Available(_)), Some((again, _))) = (&notice, self.update_said) {
            return Some(Line::Said(again));
        }
        let small = || self.news.small.is_some().then_some(Notice::Updated);
        notice
            .or_else(small)
            .filter(|notice| self.page == Page::Home || everywhere(notice))
            .map(Line::Update)
    }

    /// At the bottom of the window, so that nothing moves under the mouse.
    pub(super) fn update_line(&mut self, ui: &mut Ui) {
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            if self.welcome.is_none() {
                self.linux_release_banner(ui);
            }
            return;
        }
        let now = ui.input(|input| input.time);
        let line = self.update_line_now(now);
        let open = line.is_some();
        if open && self.update_line != line {
            let offers =
                |line: &Option<Line>| matches!(line, Some(Line::Update(Notice::Available(_))));
            let same = offers(&self.update_line) && offers(&line);
            self.update_more &= same;
            self.update_fixes &= same;
            self.update_line = line;
        }
        if let Some((_, since)) = self.update_said {
            let left = (SAID_FOR - (now - since)).max(0.0);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(left));
        }
        let Some(line) = self.update_line.clone() else {
            return;
        };
        let mut action = None;
        egui::Panel::bottom("update")
            .show_separator_line(false)
            .frame(Frame::new().fill(CANVAS))
            .show(ui, |ui| {
                let side = super::page_side(ui.available_width());
                let page = ui.available_rect_before_wrap().shrink2(vec2(side, 0.0));
                ui.scope_builder(egui::UiBuilder::new().max_rect(page), |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    widgets::fold(ui, "update-line", open, |ui| {
                        ui.add_space(6.0);
                        action = self.draw_update_line(ui, &line);
                        // An update refused, or a ready one waiting, while a
                        // restart hands over.
                        let restarts =
                            self.control.shared.handoff.holder() == Some(Handoff::Restart);
                        if self.update_refused
                            || restarts && line == Line::Update(Notice::Installing)
                        {
                            ui.add_space(6.0);
                            self.handoff_line(ui, Handoff::Restart);
                        }
                        ui.add_space(14.0);
                    });
                });
            });
        if let (true, Some(action)) = (open, action) {
            self.update_action(ui.ctx(), action);
        }
    }

    fn draw_update_line(&mut self, ui: &mut Ui, shown: &Line) -> Option<Action> {
        let mut action = None;
        let look = Look {
            icon: Icon::Download,
            color: ACCENT,
            title: "",
            body: &[],
            or_body: &[],
            part: None,
            buttons: &[],
        };
        let mut press = |ui: &mut Ui, tone, label, does: Action| {
            if widgets::button(ui, tone, None, label).clicked() {
                action = Some(does);
            }
        };
        let notice = match shown {
            Line::Update(notice) => notice,
            Line::Said(again) => {
                let title = match again {
                    Again::InAWeek => tr("OK. We'll ask again in a week"),
                    Again::InAMonth => tr("OK. We'll ask again in a month"),
                    Again::Never => tr("OK. It waits up there under Update"),
                };
                let look = Look {
                    icon: Icon::Check,
                    title,
                    ..look
                };
                line(ui, look, |_| {}, |_| {});
                return None;
            }
        };
        match notice {
            Notice::Available(version) => {
                let beta = crate::updates::is_beta(version);
                let news = self
                    .updates
                    .news_for(version, i18n::active())
                    .filter(|_| !beta);
                let title = if beta {
                    tr("A new Beta is ready").to_string()
                } else {
                    let name = format!("EternalMonitor {}", short_version(version));
                    trf("{name} is ready", &[("name", &name)])
                };
                let connected = self.updates.would_interrupt();
                let takes = tr("Takes about half a minute.");
                let page = tr("Update now opens the download page.");
                let in_place = self.updates.installs_in_place();
                // Once the list is open, the best of it stands there.
                let opened = match (in_place, connected) {
                    (false, _) => vec![page],
                    (true, false) => vec![takes, tr("Windows asks you first.")],
                    (true, true) => vec![takes, tr("Your iPad's picture comes back by itself.")],
                };
                let reason = news
                    .as_ref()
                    .map(|(here, english)| i18n::given(&here.reason, &english.reason));
                let closed = match &reason {
                    Some(reason) => vec![reason.as_str(), if in_place { takes } else { page }],
                    None => opened.clone(),
                };
                let (body, or_body) = if self.update_more {
                    (&opened, &closed)
                } else {
                    (&closed, &opened)
                };
                let (later, done, update) = (tr("Later"), tr("When I'm done"), tr("Update now"));
                let all = [later, done, update];
                let buttons: &[&str] = if connected { &all } else { &[later, update] };
                let look = Look {
                    title: &title,
                    body,
                    or_body,
                    buttons,
                    ..look
                };
                let things = news.map(|(here, english)| {
                    let english = english.things.into_iter().map(|(_, text)| text);
                    let here = here.things.into_iter();
                    here.zip(english)
                        .map(|((kind, text), english)| (kind, i18n::given(&text, &english)))
                        .collect::<Vec<_>>()
                });
                let things = things.filter(|things| !things.is_empty());
                let (more, fixes) = (&mut self.update_more, &mut self.update_fixes);
                let under = |ui: &mut Ui| {
                    if let Some(things) = &things {
                        whats_new_in_it(ui, things, more, fixes);
                    }
                };
                line(ui, look, under, |ui| {
                    press(ui, Tone::Primary, update, Action::UpdateNow);
                    if connected {
                        press(ui, Tone::Secondary, done, Action::WhenDone);
                    }
                    press(ui, Tone::Ghost, later, Action::Later);
                });
            }
            Notice::Queued => {
                let (cancel, now) = (tr("Cancel"), tr("Do it now"));
                let look = Look {
                    title: tr("It updates when you disconnect"),
                    body: &[tr("Go on as long as you like.")],
                    buttons: &[cancel, now],
                    ..look
                };
                line(
                    ui,
                    look,
                    |_| {},
                    |ui| {
                        press(ui, Tone::Secondary, now, Action::Force);
                        press(ui, Tone::Ghost, cancel, Action::Cancel);
                    },
                );
            }
            Notice::Downloading(part) => {
                let cancel = tr("Cancel");
                let look = Look {
                    title: tr("Getting the new version"),
                    body: &[if self.updates.then_closes() {
                        tr("EternalMonitor updates, then it stays closed.")
                    } else {
                        tr("You can go on working.")
                    }],
                    part: Some(part.unwrap_or(0.0) * eternal_updater::DOWNLOADED),
                    buttons: &[cancel],
                    ..look
                };
                line(
                    ui,
                    look,
                    |_| {},
                    |ui| {
                        press(ui, Tone::Ghost, cancel, Action::Cancel);
                    },
                );
            }
            Notice::Installing => {
                let look = Look {
                    title: tr("Windows asks in a moment. Click Yes"),
                    body: &[tr("It goes on by itself after that.")],
                    part: Some(eternal_updater::DOWNLOADED),
                    ..look
                };
                line(ui, look, |_| {}, |_| {});
            }
            Notice::Failed(failure) => {
                // It waits until the launch check says which release is
                // current.
                let checking = self.updates.rechecking();
                let agents = self.control.shared.agents.any_connected();
                let (title, body, again) = did_not_finish(*failure, agents);
                // Trying again would end the picture without a word.
                let waits = self.updates.would_interrupt();
                let again = if waits { tr("When I'm done") } else { again };
                let later = tr("Later");
                let look = Look {
                    icon: Icon::Warning,
                    color: WARNING,
                    title,
                    body: &[body],
                    buttons: &[later, again],
                    ..look
                };
                let website = |ui: &mut Ui| {
                    if matches!(
                        failure,
                        Failure::Setup | Failure::Unknown | Failure::FilesInUse { .. }
                    ) {
                        ui.add_space(9.0);
                        widgets::link(ui, tr("Download from the website"), WEBSITE_DOWNLOAD);
                    }
                };
                let mut wants = false;
                line(ui, look, website, |ui| {
                    wants = widgets::button_ex(ui, Tone::Primary, None, again, !checking, 0.0)
                        .clicked();
                    press(ui, Tone::Ghost, later, Action::Later);
                });
                if wants {
                    action = Some(match waits {
                        true => Action::WhenDone,
                        false => Action::UpdateNow,
                    });
                }
            }
            Notice::Incomplete(left_out) => {
                let (title, body, button) = match left_out {
                    LeftOut::SecondScreen => (
                        tr("Updated, but the second screen needs a repair"),
                        tr("Everything else works. Fix it looks after the rest."),
                        tr("Fix it"),
                    ),
                    LeftOut::Other => (
                        tr("Updated, but Setup left something out"),
                        tr("Get it again from the website, and nothing is missing."),
                        tr("Download"),
                    ),
                };
                let later = tr("Later");
                let does = match left_out {
                    LeftOut::SecondScreen => Action::Repair,
                    LeftOut::Other => Action::Website,
                };
                let look = Look {
                    icon: Icon::Warning,
                    color: WARNING,
                    title,
                    body: &[body],
                    buttons: &[later, button],
                    ..look
                };
                line(
                    ui,
                    look,
                    |_| {},
                    |ui| {
                        press(ui, Tone::Primary, button, does);
                        press(ui, Tone::Ghost, later, Action::Later);
                    },
                );
            }
            Notice::Updated => {
                let ok = tr("OK");
                let look = Look {
                    icon: Icon::Check,
                    title: tr("Updated. Everything is as it was"),
                    buttons: &[ok],
                    ..look
                };
                let things: Vec<_> = self
                    .news
                    .small
                    .iter()
                    .flat_map(|since| since.others.iter().chain(&since.fixes))
                    .map(|thing| (thing.kind, whats_new::said(&thing.title)))
                    .collect();
                let (more, fixes) = (&mut self.update_more, &mut self.update_fixes);
                let under = |ui: &mut Ui| whats_changed(ui, &things, more, fixes);
                line(ui, look, under, |ui| {
                    press(ui, Tone::Secondary, ok, Action::Later);
                });
            }
        }
        action
    }

    /// home page: the connected iPad's app is older than 0.3.2. It works,
    /// but only the PC can say an update is waiting. Hidden for the rest of
    /// this run once dismissed.
    pub(super) fn ipad_update_notice(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        let old_app = client
            .info
            .as_ref()
            .is_some_and(|info| crate::updates::ipad_app_out_of_date(info.feature_caps));
        if !old_app || self.ipad_notice_dismissed {
            return;
        }
        let (title, body) = match self.platform {
            Platform::Windows | Platform::Linux => (tr(IPAD_OUT_OF_DATE.0), tr(IPAD_OUT_OF_DATE.1)),
            Platform::Mac => (
                tr("The app on your iPhone or iPad is out of date"),
                tr("Update it there, and you get everything new."),
            ),
        };
        widgets::banner(ui, ACCENT, Icon::Download, title, body, 60.0, |ui| {
            if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                self.ipad_notice_dismissed = true;
            }
        });
        ui.add_space(GAP - 10.0);
    }

    /// "Update" at the top, once Later was said three times.
    pub(super) fn small_update_button(&mut self, ui: &mut Ui) {
        if self.updates.quiet()
            && self.update_said.is_none()
            && widgets::tool_button(ui, Icon::Download, tr("Update")).clicked()
        {
            self.updates.reopen();
        }
    }

    /// The helper's window speaks the language this one speaks now.
    fn tell_the_helper(&self) {
        let written = |shown: &'static str| i18n::logical(shown).unwrap_or(shown).to_string();
        self.updates.set_words(WindowWords {
            title: written(tr("Updating EternalMonitor")),
            body: written(tr("It opens again by itself. About half a minute.")),
            closing: written(tr(
                "After that it stays closed. Leave the PC on until then.",
            )),
            slow: written(tr("Still working. This can take another minute.")),
            driver: written(tr(
                "Still working. If Windows asks about a screen driver, choose Install.",
            )),
            asks: written(tr("Windows asks now. Click Yes")),
            opens: written(tr("Opening EternalMonitor")),
            by_hand: written(tr("Open EternalMonitor from the Start menu")),
            right_to_left: i18n::is_rtl(),
            stays_closed: false,
        });
    }

    /// The window waits for the update, and then stays closed.
    pub(super) fn update_and_close(&mut self) {
        self.tell_the_helper();
        self.updates.update_and_close();
    }

    fn update_action(&mut self, ctx: &egui::Context, action: Action) {
        let installs = match action {
            Action::UpdateNow | Action::WhenDone => self.updates.installs_in_place(),
            Action::Force => true,
            Action::Cancel | Action::Later | Action::Repair | Action::Website => false,
        };
        if installs && self.control.shared.handoff.holder() == Some(Handoff::Restart) {
            tracing::info!("Update refused: EternalMonitor is restarting");
            self.update_refused = true;
            return;
        }
        if installs {
            self.tell_the_helper();
        }
        match action {
            Action::UpdateNow if !installs => {
                tracing::info!(
                    version = ?self.updates.available_version(),
                    "Update now clicked; opening the download page for a copy Setup does not replace"
                );
                ctx.open_url(egui::OpenUrl::new_tab(WEBSITE_DOWNLOAD));
            }
            Action::UpdateNow => self.updates.update_now(),
            Action::WhenDone => self.updates.when_done(),
            Action::Force => self.updates.force_now(),
            Action::Cancel => {
                self.updates.cancel();
                // The window stays: closing it asks again.
                self.quit_ask = Default::default();
            }
            Action::Website => {
                ctx.open_url(egui::OpenUrl::new_tab(WEBSITE_DOWNLOAD));
                self.updates.later();
            }
            Action::Repair => {
                self.updates.later();
                self.fix_a_problem(Some(Problem::SecondScreen));
            }
            Action::Later => {
                self.news.small = None;
                let now = ctx.input(|input| input.time);
                self.update_said = self.updates.later().map(|again| (again, now));
            }
        }
    }

    fn mismatch_banner(&mut self, ui: &mut Ui, side: OlderSide) {
        let mac_page = self.build.website();
        let (title, body) = match self.platform {
            Platform::Windows | Platform::Linux => crate::updates::mismatch_text(side),
            Platform::Mac => mac_mismatch_text(side),
        };
        let mut update = false;
        match side {
            // The Mac app doesn't update itself yet.
            OlderSide::Pc if self.platform == Platform::Linux => {
                let (ok, releases) = (tr("OK"), tr("Releases"));
                widgets::banner(
                    ui,
                    WARNING,
                    Icon::Warning,
                    title,
                    body,
                    widgets::buttons_width(ui, &[ok, releases]),
                    |ui| {
                        widgets::link(
                            ui,
                            releases,
                            "https://github.com/sidebandstudio/EternalMonitor/releases",
                        );
                        if widgets::button(ui, Tone::Secondary, None, ok).clicked() {
                            crate::updates::clear_mismatch();
                        }
                    },
                );
            }
            OlderSide::Pc if self.platform == Platform::Mac => {
                let (ok, download) = (tr("OK"), tr("Download"));
                let width = widgets::buttons_width(ui, &[ok, download]);
                widgets::banner(ui, WARNING, Icon::Warning, title, body, width, |ui| {
                    if widgets::button(ui, Tone::Primary, None, download).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(mac_page));
                    }
                    ui.add_space(8.0);
                    if widgets::button(ui, Tone::Secondary, None, ok).clicked() {
                        crate::updates::clear_mismatch();
                    }
                });
            }
            OlderSide::Pc => {
                let available = self.updates.available_version().is_some();
                let label = if available {
                    tr("Update now")
                } else {
                    tr("Check for updates")
                };
                let body = match self.updates.check_status() {
                    CheckStatus::Failed(reason) if !available => reason.advice(),
                    _ => body,
                };
                let website = tr("Download from the website");
                let width = widgets::buttons_width(ui, &[website, label]);
                widgets::banner(ui, WARNING, Icon::Warning, title, body, width, |ui| {
                    widgets::link(ui, website, WEBSITE_DOWNLOAD);
                    ui.add_space(8.0);
                    update = widgets::button(ui, Tone::Primary, None, label).clicked();
                });
            }
            OlderSide::Ipad => {
                widgets::banner(ui, WARNING, Icon::Warning, title, body, 60.0, |ui| {
                    if widgets::button(ui, Tone::Secondary, None, tr("OK")).clicked() {
                        crate::updates::clear_mismatch();
                    }
                });
            }
        }
        if update {
            self.update_this_pc(ui.ctx());
        }
        ui.add_space(GAP - 10.0);
    }

    /// Updates this copy, or looks for the update first. The banner on every
    /// page shows how it goes.
    pub(super) fn update_this_pc(&mut self, ctx: &egui::Context) {
        if crate::build_identity::DEVELOPER {
            return;
        }
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            self.linux_releases.check(self.gets_betas(), ctx);
            return;
        }
        if self.updates.available_version().is_some() {
            self.update_action(ctx, Action::UpdateNow);
        } else {
            self.updates.check_now();
        }
    }

    /// The rows in Settings > Advanced. The Mac app doesn't update itself yet:
    /// its row says where new versions are.
    pub(super) fn update_rows(&mut self, ui: &mut Ui) {
        if crate::build_identity::DEVELOPER {
            let version = crate::build_identity::version();
            widgets::setting_row(ui, crate::build_identity::NAME, &version, 44.0, |ui| {
                if widgets::tool_button(ui, Icon::Copy, &version).clicked() {
                    ui.ctx()
                        .copy_text(format!("{} {version}", crate::build_identity::NAME));
                }
            });
            return;
        }
        #[cfg(target_os = "linux")]
        if self.platform == Platform::Linux {
            self.linux_update_rows(ui);
            return;
        }
        if self.platform == Platform::Mac {
            let (download, page) = (tr("Download"), self.build.website());
            widgets::setting_row(
                ui,
                &trf(
                    "Version {version}",
                    &[("version", env!("CARGO_PKG_VERSION"))],
                ),
                tr("This Mac doesn't update itself yet. New versions are on the website."),
                widgets::button_width(ui, None, download),
                |ui| {
                    if widgets::button(ui, Tone::Secondary, None, download).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(page));
                    }
                },
            );
            return;
        }
        let status = self.updates.check_status();
        let available = self.updates.available_version();
        let waits = self.updates.would_interrupt() && available.is_some();
        let description = check_description(status, available.as_deref()).unwrap_or_default();
        let label = if waits {
            tr("When I'm done")
        } else if available.is_some() {
            tr("Update now")
        } else {
            tr("Check now")
        };
        let mut clicked = false;
        widgets::setting_row(
            ui,
            &trf(
                "Version {version}",
                &[("version", env!("CARGO_PKG_VERSION"))],
            ),
            &description,
            widgets::button_width(ui, None, label),
            |ui| {
                clicked = widgets::button_ex(
                    ui,
                    Tone::Secondary,
                    None,
                    label,
                    status != CheckStatus::Checking,
                    0.0,
                )
                .clicked();
            },
        );
        if clicked {
            if waits {
                self.update_action(ui.ctx(), Action::WhenDone);
            } else if available.is_some() {
                self.update_action(ui.ctx(), Action::UpdateNow);
            } else {
                self.updates.check_now();
            }
        }
    }
}

/// The Mac window's [`crate::updates::mismatch_text`].
fn mac_mismatch_text(side: OlderSide) -> (&'static str, &'static str) {
    match side {
        OlderSide::Pc => (
            tr("EternalMonitor on this Mac is out of date"),
            tr("The app on your iPhone or iPad is newer, so they can't connect. Download the new EternalMonitor for this Mac."),
        ),
        OlderSide::Ipad => (
            tr("Update the app on your iPhone or iPad to connect"),
            tr("The app on your iPhone or iPad is older than EternalMonitor on this Mac, so they can't connect. On it, update EternalMonitor in the App Store, or in TestFlight if you're in the Beta."),
        ),
    }
}

/// "0.4" for 0.4.0, as people say it.
fn short_version(version: &str) -> String {
    version.strip_suffix(".0").unwrap_or(version).to_string()
}

/// "What's new", and what it opens: the same words in the same place, whether
/// it is open or not.
fn whats_new_in_it(ui: &mut Ui, things: &[(Kind, String)], open: &mut bool, fixes: &mut bool) {
    ui.add_space(9.0);
    if widgets::fold_line(ui, tr("What's new"), medium(), *open).clicked() {
        *open = !*open;
        *fixes = false;
    }
    widgets::fold(ui, "whats-in-it", *open, |ui| {
        let width = ui.available_width();
        let (gap, _) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
        ui.painter().hline(
            gap.x_range(),
            gap.center().y,
            Stroke::new(1.0, mix(SURFACE, ACCENT, 14)),
        );
        things_list(ui, things, fixes);
    });
}

/// After a small update: what it was. Fixes alone are one closed row.
fn whats_changed(ui: &mut Ui, things: &[(Kind, String)], open: &mut bool, fixes: &mut bool) {
    if things.is_empty() {
        return;
    }
    if things.iter().all(|(kind, _)| *kind == Kind::Fixed) {
        ui.add_space(9.0);
        things_list(ui, things, fixes);
    } else {
        whats_new_in_it(ui, things, open, fixes);
    }
}

fn things_list(ui: &mut Ui, things: &[(Kind, String)], open: &mut bool) {
    let (fixed, others): (Vec<_>, Vec<_>) = things
        .iter()
        .cloned()
        .partition(|(kind, _)| *kind == Kind::Fixed);
    let fixed: Vec<_> = fixed.into_iter().map(|(_, text)| text).collect();
    let others: Vec<_> = others
        .into_iter()
        .map(|(kind, text)| (kind, text, String::new()))
        .collect();
    in_sight(ui, |ui| whats_new::grid(ui, &others, &fixed, open));
}

/// A long list scrolls in its place, and leaves room for the rest of the page.
fn in_sight(ui: &mut Ui, list: impl FnOnce(&mut Ui)) {
    let height = ui.ctx().content_rect().height() * 0.45;
    egui::ScrollArea::vertical()
        .max_height(height)
        // The panel around it is only as high as it was a frame ago.
        .min_scrolled_height(height)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            list(ui);
            widgets::follow_focus(ui);
        });
}

enum Action {
    UpdateNow,
    WhenDone,
    Repair,
    Website,
    Force,
    Cancel,
    Later,
}

#[cfg(test)]
mod tests {
    use super::{did_not_finish, short_version, UpdateVideo};
    use crate::gui::ReceiverReport;
    use crate::updates::Failure;

    #[test]
    fn a_failed_check_explains_itself_even_with_a_saved_offer() {
        use crate::updates::{CheckProblem, CheckStatus};
        let problem = CheckProblem::Certificate;
        let failed = CheckStatus::Failed(problem);
        assert_eq!(
            super::check_description(failed, None).as_deref(),
            Some(problem.advice())
        );
        let with_offer = super::check_description(failed, Some("1.2.3")).unwrap();
        assert!(with_offer.contains(problem.advice()));
        assert!(with_offer.contains("1.2.3"));
    }

    /// Setup replaces the app's files in place. Once it has begun, nobody is
    /// told that nothing was changed.
    #[test]
    fn as_before_is_said_only_where_setup_did_not_run() {
        for (failure, untouched) in [
            (Failure::Download, true),
            (Failure::Damaged, true),
            (Failure::Start, true),
            (Failure::Refused, true),
            (Failure::StillOpen, true),
            (
                Failure::FilesInUse {
                    agent_possible: true,
                },
                false,
            ),
            (Failure::Stopped, false),
            (Failure::Setup, false),
            (Failure::Unknown, false),
        ] {
            let (_, body, _) = did_not_finish(failure, false);
            let says = body.contains("as before") || body.contains("Nothing was changed");
            assert_eq!(says, untouched, "{failure:?}");
        }
    }

    #[test]
    fn a_version_is_said_as_short_as_people_say_it() {
        for (version, said) in [("0.4.0", "0.4"), ("0.4.1", "0.4.1"), ("0.4.10", "0.4.10")] {
            assert_eq!(short_version(version), said);
        }
    }

    #[test]
    fn an_agent_is_named_only_where_one_is_connected() {
        let body = |agents| {
            did_not_finish(
                Failure::FilesInUse {
                    agent_possible: true,
                },
                agents,
            )
            .1
        };
        let service = did_not_finish(
            Failure::FilesInUse {
                agent_possible: false,
            },
            true,
        );
        assert_eq!(service.1, body(false));
        assert!(!body(false).contains("AI agent"));
        assert!(body(true).contains("AI agent"));
        // Restarting the PC would only start the agent again.
        assert!(!body(true).contains("Restart the PC"));
    }

    #[test]
    fn the_first_picture_after_an_update_is_recorded_only_once() {
        let mut status = UpdateVideo { waiting: true };
        let mut report = ReceiverReport {
            frames_complete: 12,
            ..Default::default()
        };
        assert!(!status.observe(Some(1), None));
        assert!(!status.observe(Some(1), Some(report)));
        report.decode_fps_x10 = 300;
        assert!(!status.observe(None, Some(report)));
        assert!(status.observe(Some(1), Some(report)));
        assert!(!status.observe(Some(2), Some(report)));
        let mut never = UpdateVideo { waiting: false };
        assert!(!never.observe(Some(1), Some(report)));
    }
}
