//! The first start of a new install, from hello to the first picture on the
//! iPad: one thing at a time, with the whole path in a strip at the bottom.
//! A step that is done already, or gets done elsewhere, goes by itself.
//!
//! It is over for good with the first picture or with "Skip". Help shows it
//! again. Connecting is the home page itself, with fewer words around it, so
//! the code becomes the iPad where it stands.

use std::sync::atomic::Ordering;
use std::time::Duration;

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Frame, Painter, Pos2, Rect, RichText,
    Sense, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType,
};

use super::connection_check::Action;
use super::home::{raised_card, split, Stage};
use super::icons::{self, Icon};
use super::mac_permission::Permission;
use super::store_code::{Store, StoreCode};
use super::theme::*;
use super::widgets::{self, Card, CardKind, Tone};
use super::{AnalyzerApp, ClientSnapshot, Page, Platform, StatsSnapshot};
use crate::fix::Problem;
use crate::i18n::{self, about_device, tr, trf, Device};
use crate::relaunch::Reason;
use crate::settings::Welcome as Saved;

/// The strip with the path.
const STRIP: f32 = 52.0;
/// Nothing has happened on "Connect" for this long: help comes by itself.
const HELP_AFTER: f64 = 45.0;
/// "You're connected" stands for this long.
const DONE_FOR: f64 = 6.0;
const RING: f32 = 0.45;
/// A page that goes by itself has its check mark for this long.
const CHECKED_FOR: f64 = 0.7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    GetApp,
    Connect,
}

/// The one thing on the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Now {
    /// This Mac's app still runs from its download.
    Move,
    Allow(Permission),
    GetApp,
    /// The home page.
    Connect,
}

/// A page that is over by itself.
#[derive(Clone, Copy)]
struct Checked {
    since: f64,
    next: Now,
}

pub(super) struct Welcome {
    step: Step,
    /// Help asked for it: nothing about it is saved.
    again: bool,
    /// The user went back here, so it goes on only when they do.
    stays: bool,
    /// The app on an iPad has looked for this PC.
    pub(super) looked: bool,
    /// "Connect" has stood without news since.
    waits_since: Option<f64>,
    /// The first picture came.
    connected: Option<f64>,
    /// "Not now".
    no_move: bool,
    no_control: bool,
    no_network: bool,
    from_download: bool,
    /// What the page showed last.
    now: Now,
    /// The user is done with that page and expects the next one.
    chose: bool,
    /// That page is done by itself since, and goes in a moment.
    checked: Option<Checked>,
    app: StoreCode,
    preview: Preview,
}

impl Welcome {
    fn at(step: Step, again: bool, platform: Platform) -> Self {
        Self {
            step,
            again,
            stays: false,
            looked: false,
            waits_since: None,
            connected: None,
            no_move: false,
            no_control: false,
            no_network: false,
            from_download: !again && platform == Platform::Mac && from_download(),
            now: match step {
                Step::GetApp => Now::GetApp,
                Step::Connect => Now::Connect,
            },
            chose: false,
            checked: None,
            preview: Preview::default(),
            app: StoreCode::new(Store::of(env!("CARGO_PKG_VERSION"))),
        }
    }

    /// How a start goes on, with what was saved.
    pub(super) fn saved(saved: Saved, platform: Platform) -> Option<Self> {
        let step = match saved {
            Saved::Over => return None,
            Saved::GetApp => Step::GetApp,
            Saved::Connect => Step::Connect,
        };
        Some(Self::at(step, false, platform))
    }

    pub(super) fn to_save(&self) -> Saved {
        match self.step {
            _ if self.again || self.connected.is_some() => Saved::Over,
            Step::GetApp => Saved::GetApp,
            Step::Connect => Saved::Connect,
        }
    }

    /// The first picture came a moment ago.
    pub(super) fn is_done(&self) -> bool {
        self.connected.is_some()
    }

    /// Only the Mac permission and installation pages have their own logo.
    pub(super) fn has_logo(&self) -> bool {
        matches!(self.now, Now::Move | Now::Allow(_))
    }

    /// The page to show when `next` is up. One that was over without the user
    /// stays for its check mark, so nobody wonders where it went.
    fn turn_to(&mut self, next: Now, at_once: bool, now: f64) -> Now {
        let since = if next > self.now && !self.chose && !at_once {
            let checked = self.checked.get_or_insert(Checked { since: now, next });
            checked.next = next;
            checked.since
        } else {
            f64::NEG_INFINITY
        };
        if now - since >= CHECKED_FOR {
            self.checked = None;
            self.chose = false;
            self.now = next;
        }
        self.now
    }

    /// What comes first of what a Mac still needs.
    fn first_on_a_mac(&self, missing: Option<Permission>) -> Option<Now> {
        if self.from_download && !self.no_move {
            return Some(Now::Move);
        }
        missing
            .filter(|missing| match missing {
                Permission::ScreenRecording => true,
                Permission::Accessibility => !self.no_control,
                Permission::LocalNetwork => !self.no_network,
            })
            .map(Now::Allow)
    }
}

#[cfg(target_os = "macos")]
fn from_download() -> bool {
    crate::relaunch::runs_from_the_download()
}

#[cfg(not(target_os = "macos"))]
fn from_download() -> bool {
    false
}

impl AnalyzerApp {
    /// The window of an app that was opened where it was downloaded.
    #[cfg(feature = "test-hooks")]
    pub fn opened_from_the_download(&mut self) {
        if let Some(welcome) = &mut self.welcome {
            welcome.from_download = true;
        }
    }

    pub(super) fn show_welcome_again(&mut self) {
        self.control
            .shared
            .ipad_looks
            .store(false, Ordering::SeqCst);
        self.home.look_for_another(true);
        self.page = Page::Home;
        self.welcome = Some(Welcome::at(Step::GetApp, true, self.platform));
        self.persist_settings();
    }

    fn end_welcome(&mut self) {
        if self.welcome.take().is_some_and(|welcome| welcome.again) {
            self.home.look_for_another(false);
        }
        self.persist_settings();
    }

    /// The path at the bottom of the window.
    pub(super) fn welcome_strip(&mut self, ui: &mut Ui, client: &ClientSnapshot) {
        if self.page != Page::Home {
            return;
        }
        let Some(welcome) = &self.welcome else {
            return;
        };
        let mac = self.platform == Platform::Mac;
        let setting_up = matches!(welcome.now, Now::Move | Now::Allow(_));
        let connecting = welcome.now == Now::Connect;
        let done = welcome.is_done();
        // Two permissions are one step.
        let checked = welcome
            .checked
            .is_some_and(|checked| checked.next >= Now::GetApp);
        let (steps, at) = if mac {
            let at = match () {
                () if done => 3,
                () if setting_up => 0,
                () if connecting => 2,
                () => 1,
            };
            (
                [tr("Set up this Mac"), tr("Get the app"), tr("Connect it")],
                at,
            )
        } else {
            let at = match () {
                () if done => 3,
                () if connecting => 1,
                () => 0,
            };
            ([tr("Get the app"), tr("Connect it"), tr("Done")], at)
        };
        // Both ways between the two that only the user can tell apart.
        let turns = if done || setting_up || client.peer.is_some() {
            None
        } else {
            Some(usize::from(mac))
        };
        let mut chosen = None;
        let mut skip = false;
        egui::Panel::bottom("welcome")
            .exact_size(STRIP)
            .show_separator_line(false)
            .frame(Frame::new().fill(CANVAS))
            .show(ui, |ui| {
                let all = super::over_the_page(ui);
                ui.painter()
                    .hline(all.x_range(), all.top(), Stroke::new(1.0, BORDER));
                chosen = path(ui, all, steps, at, checked, turns);
                if !done {
                    let end = egui::Layout::right_to_left(egui::Align::Center);
                    ui.scope_builder(egui::UiBuilder::new().max_rect(all).layout(end), |ui| {
                        skip = widgets::button(ui, Tone::Ghost, None, tr("Skip")).clicked();
                    });
                }
            });
        if skip {
            self.end_welcome();
        } else if let Some(chosen) = chosen {
            let first = usize::from(mac);
            let step = if chosen == first {
                Step::GetApp
            } else {
                Step::Connect
            };
            self.go_to(step, true);
        }
    }

    fn go_to(&mut self, step: Step, by_hand: bool) {
        if let Some(welcome) = &mut self.welcome {
            if welcome.step != step {
                welcome.step = step;
                welcome.stays = by_hand && step == Step::GetApp;
                welcome.waits_since = None;
                welcome.chose |= by_hand;
                self.persist_settings();
            }
        }
    }

    /// Draws the page of the first start. False once that is the home page.
    pub(super) fn welcome_page(
        &mut self,
        ui: &mut Ui,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
        stage: &Stage,
        window: egui::Vec2,
        now: f64,
    ) -> bool {
        self.follow_the_first_start(snap, client, stage, now);
        let Some(welcome) = &mut self.welcome else {
            return false;
        };
        // Whoever is typing the code isn't sent away.
        let asks = self.platform == Platform::Mac
            && match stage {
                Stage::Waiting => true,
                Stage::Live => client.permission == Some(Permission::ScreenRecording),
                Stage::Pairing(_) | Stage::Starting(..) => false,
            };
        let first = asks
            .then(|| welcome.first_on_a_mac(client.permission))
            .flatten();
        let page = match first {
            Some(first) => first,
            None if *stage != Stage::Waiting || welcome.step == Step::Connect => Now::Connect,
            None => Now::GetApp,
        };
        // A code to type is needed right away.
        let at_once = matches!(stage, Stage::Pairing(_));
        let page = welcome.turn_to(page, at_once, now);
        let checked = welcome.checked.map(|checked| now - checked.since);
        if checked.is_some() {
            ui.ctx().request_repaint();
        }
        let id = match page {
            Now::Connect => return false,
            Now::Move => 0,
            Now::Allow(permission) => 1 + permission as u8,
            Now::GetApp => 9,
        };
        let shown = widgets::appear(ui, ui.id().with(("welcome", id)), 0.24);
        ui.scope(|ui| {
            ui.set_opacity(shown);
            ui.spacing_mut().item_spacing.y = 0.0;
            // What the bar, the strip and the page's own edges leave.
            let height = (window.y - 44.0 - STRIP - 32.0).max(380.0);
            match page {
                Now::Move => self.move_page(ui, height, shown),
                Now::Allow(permission) => {
                    self.allow_page(ui, height, shown, permission, checked, now)
                }
                Now::GetApp => self.app_page(ui, height, shown, checked),
                Now::Connect => {}
            }
        });
        true
    }

    /// What happened elsewhere takes the first start along.
    fn follow_the_first_start(
        &mut self,
        snap: &StatsSnapshot,
        client: &ClientSnapshot,
        stage: &Stage,
        now: f64,
    ) {
        let cable = snap.usb_ipads > 0
            || self
                .in_the_way(snap, client)
                .is_some_and(|way| matches!(way.action, Action::Cable { .. }));
        let looks = self.control.shared.ipad_looks.load(Ordering::SeqCst);
        let shows_it = client
            .info
            .as_ref()
            .is_some_and(|info| !info.only_deck() && self.second_screen_problem().is_none())
            && client.permission != Some(Permission::ScreenRecording);
        let Some(welcome) = &mut self.welcome else {
            return;
        };
        if looks && !welcome.looked {
            welcome.looked = true;
            // That is news: the help for "nothing yet" waits anew.
            welcome.waits_since = None;
        }
        if let Some(since) = welcome.connected {
            if now - since >= DONE_FOR || client.info.is_none() {
                self.end_welcome();
            }
            return;
        }
        if *stage == Stage::Live {
            if shows_it {
                welcome.connected = Some(now);
                welcome.step = Step::Connect;
                self.persist_settings();
            } else if client.permission != Some(Permission::ScreenRecording) {
                // The page has something else to say.
                self.end_welcome();
            }
            return;
        }
        if *stage != Stage::Waiting {
            welcome.waits_since = None;
            self.go_to(Step::Connect, false);
        } else if (cable || looks) && !welcome.stays {
            self.go_to(Step::Connect, false);
        }
    }

    // ── The pages before connecting ─────────────────────────────────────────

    fn app_page(&mut self, ui: &mut Ui, height: f32, shown: f32, checked: Option<f64>) {
        self.load_logo(ui.ctx());
        let Some(mut welcome) = self.welcome.take() else {
            return;
        };
        let title = |iphones: bool| {
            let device = if iphones {
                Device::Either
            } else {
                Device::Ipad
            };
            about_device(device, || match self.windows_10() {
                true => tr("Use your iPad as a screen for this PC"),
                false => tr("Turn your iPad into a second screen"),
            })
        };
        let iphones = welcome.app.store.has_iphone(self.build);
        let screen = title(iphones);
        let deck = tr("Your shortcuts, one tap away");
        let drawing = about_device(Device::Ipad, || {
            tr("Draw on the iPad and watch this screen.")
        });
        let current = match welcome.preview.feature {
            Feature::Screen => screen,
            Feature::Deck => deck,
            Feature::Drawing => drawing,
        };
        let (mut has_it, mut here_too) = (false, false);
        // Whoever wants the Beta on their iPad finds this PC's here too.
        let beta = if self.can_get_the_beta() {
            welcome.app.beta(ui)
        } else {
            0.0
        };
        let says = self.gets_betas().then(|| self.beta_says());
        let picture = columns(
            ui,
            height,
            shown,
            (current, &[screen, title(!iphones), deck, drawing]),
            tr("Scan this code to get the free app."),
            Heading::Preview(&mut welcome.preview),
            |ui| {
                let label = tr("I have it already");
                has_it = widgets::button(ui, Tone::Primary, None, label).clicked();
                if beta > 0.0 {
                    ui.add_space(8.0);
                    ui.multiply_opacity(beta);
                    match says {
                        Some(says) => {
                            ui.add_space(4.0);
                            widgets::row_note(ui, &says.unwrap_or_default(), TEXT_MUTED);
                        }
                        None => {
                            let label = tr("Get the Beta on this PC too");
                            here_too = widgets::button(ui, Tone::Ghost, None, label).clicked();
                        }
                    }
                }
            },
        );
        let logo = |painter: &Painter, at| self.paint_logo(painter, at);
        let code = welcome.app.with_choice(ui, picture, shown, logo);
        if let Some(gone) = checked {
            // The code makes way for it.
            let eased = settled(ui, gone, 0.24);
            let white = Color32::WHITE.gamma_multiply(0.86 * eased);
            ui.painter().rect_filled(code, 14.0, white);
            paint_check(ui.painter(), code.center(), 34.0 * eased, 1.0);
        }
        self.welcome = Some(welcome);
        if here_too {
            self.get_betas(true);
        }
        if has_it {
            self.go_to(Step::Connect, true);
        }
    }

    fn move_page(&mut self, ui: &mut Ui, height: f32, shown: f32) {
        self.load_logo(ui.ctx());
        let (mut yes, mut no) = (false, false);
        let picture = columns(
            ui,
            height,
            shown,
            (tr("Put EternalMonitor in Applications"), &[]),
            tr("It's still running from the download. In Applications it's easy to find again."),
            Heading::Logo(&|painter, at| self.paint_logo(painter, at)),
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let label = tr("Move it there");
                    yes = widgets::button_ex(
                        ui,
                        Tone::Primary,
                        None,
                        label,
                        !self.restart.busy(),
                        0.0,
                    )
                    .clicked();
                    no = widgets::button(ui, Tone::Ghost, None, tr("Not now")).clicked();
                });
            },
        );
        self.paint_move(ui, picture, shown);
        if yes {
            #[cfg(target_os = "macos")]
            let move_it = |_| crate::relaunch::move_to_applications();
            // Never offered there.
            #[cfg(not(target_os = "macos"))]
            let move_it = |_| Err(String::new());
            if let Err(handoff) = self.restart.begin(Reason::Plain, move_it) {
                self.refuse_restart(handoff, Reason::Plain);
            }
        }
        if let Some(welcome) = self.welcome.as_mut().filter(|_| no) {
            welcome.chose = true;
            welcome.no_move = true;
        }
    }

    fn allow_page(
        &mut self,
        ui: &mut Ui,
        height: f32,
        shown: f32,
        permission: Permission,
        checked: Option<f64>,
        now: f64,
    ) {
        self.load_logo(ui.ctx());
        let reopen = permission == Permission::ScreenRecording && self.sent_for_screen_recording;
        let (title, body) = match permission {
            Permission::ScreenRecording if reopen => (
                tr("Turned it on? Open EternalMonitor again"),
                tr("macOS shares the screen once the app has been opened again."),
            ),
            Permission::ScreenRecording => (
                tr("Let EternalMonitor show your screen"),
                tr("Turn on its switch, so your iPhone or iPad can show what is on this Mac."),
            ),
            Permission::Accessibility => (
                tr("Let your iPhone or iPad control this Mac"),
                tr("Turn on the switch, so a tap there is a click here."),
            ),
            Permission::LocalNetwork => (
                tr("Let your iPhone or iPad find this Mac"),
                tr("Turn on the switch, or connect with a cable instead."),
            ),
        };
        let (mut open, mut again, mut no) = (false, false, false);
        let picture = columns(
            ui,
            height,
            shown,
            (title, &[]),
            body,
            Heading::Logo(&|painter, at| self.paint_logo(painter, at)),
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let settings = tr("Open System Settings");
                    if reopen {
                        let label = tr("Reopen EternalMonitor");
                        again = widgets::button(ui, Tone::Primary, None, label).clicked();
                        open = widgets::button(ui, Tone::Ghost, None, settings).clicked();
                    } else {
                        open = widgets::button(ui, Tone::Primary, None, settings).clicked();
                        no = permission != Permission::ScreenRecording
                            && widgets::button(ui, Tone::Ghost, None, tr("Not now")).clicked();
                    }
                });
            },
        );
        let list = self.paint_switch(ui, picture, shown, permission, now);
        if let Some(gone) = checked {
            let radius = 17.0 * settled(ui, gone, 0.24);
            paint_check(ui.painter(), list.right_top(), radius, 1.0);
        }
        if again {
            self.restart_now(Reason::Plain);
        }
        if open {
            self.sent_for_screen_recording |= permission == Permission::ScreenRecording;
            permission.open_settings();
        }
        if let Some(welcome) = self.welcome.as_mut().filter(|_| no) {
            welcome.chose = true;
            match permission {
                Permission::Accessibility => welcome.no_control = true,
                _ => welcome.no_network = true,
            }
        }
    }

    // ── On the home page ────────────────────────────────────────────────────

    /// Under the desk while the first iPad isn't there yet.
    pub(super) fn first_connection(&mut self, ui: &mut Ui, snap: &StatsSnapshot, now: f64) {
        let platform = self.platform;
        let pc = self.control.shared.computer.shown();
        let pc = i18n::name_in_text(&pc);
        let looked = self.welcome.as_ref().is_some_and(|welcome| welcome.looked);
        let (title, body) = if snap.usb_ipads > 0 {
            (
                tr("Your iPhone or iPad is plugged in"),
                tr("Open EternalMonitor on it. It connects by itself.").to_string(),
            )
        } else if looked && platform == Platform::Windows {
            (
                tr("Your iPhone or iPad is looking for this PC"),
                trf("Tap {pc} there, or scan this code.", &[("pc", &pc)]),
            )
        } else {
            (
                tr("Now scan this code"),
                tr("Open EternalMonitor on your iPhone or iPad and tap Scan the code.").to_string(),
            )
        };
        self.headline(ui, title, &body);
        let tap = match platform {
            Platform::Windows => trf("Tap {pc} on your iPhone or iPad.", &[("pc", &pc)]),
            Platform::Mac => trf("Tap {mac} on your iPhone or iPad.", &[("mac", &pc)]),
        };
        let icons = [Icon::Tablet, Icon::Plug];
        let card = |title, body| Card {
            kind: CardKind::Note(false),
            title,
            body,
        };
        widgets::card_row(
            ui,
            [1.0; 2],
            20.0,
            [
                card(platform.says(tr("Tap this PC"), tr("Tap this Mac")), &tap),
                card(tr("Plug in a cable"), tr("No Wi-Fi or code needed.")),
            ],
            |painter, n, at, color| {
                let at = Rect::from_min_size(at, vec2(20.0, 20.0));
                icons::paint(painter, at, icons[n], color);
            },
        );
        let Some(welcome) = &mut self.welcome else {
            return;
        };
        let since = *welcome.waits_since.get_or_insert(now);
        let wait = HELP_AFTER - (now - since);
        if wait > 0.0 {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(wait));
            return;
        }
        ui.add_space(12.0);
        let mut fix = false;
        raised_card(ui, "first-help", |ui| {
            let label = tr("It can't find this PC");
            // It repairs Windows Firewall, the cable and the driver.
            let repairs = platform == Platform::Windows;
            let width = if repairs {
                widgets::button_width(ui, None, label)
            } else {
                0.0
            };
            split(
                ui,
                width,
                |ui| {
                    widgets::wrapped(ui, tr("Nothing yet?"), strong);
                    let why = platform.says(
                        tr("Your iPhone or iPad needs the same Wi-Fi as this PC, or a cable."),
                        tr("Your iPhone or iPad needs the same Wi-Fi as this Mac, or a cable."),
                    );
                    widgets::wrapped(ui, why, muted);
                },
                |ui| {
                    if repairs {
                        fix = widgets::button(ui, Tone::Secondary, None, label).clicked();
                    }
                },
            );
        });
        if fix {
            self.fix_a_problem(Some(Problem::Reach));
        }
    }

    /// The moment the iPad has arrived: a ring runs out from it, and a check
    /// stays on it until the usual page is back.
    pub(super) fn paint_arrival(&self, ui: &Ui, ipad: Rect, scale: f32, now: f64) {
        let Some(since) = self.welcome.as_ref().and_then(|welcome| welcome.connected) else {
            return;
        };
        let gone = now - since;
        let eased = settled(ui, gone, RING);
        if eased < 1.0 {
            ui.ctx().request_repaint();
            ui.painter().rect_stroke(
                ipad.expand(26.0 * scale * eased),
                (11.0 + 26.0 * eased) * scale,
                Stroke::new(2.5 * scale, ACCENT.gamma_multiply(0.8 * (1.0 - eased))),
                StrokeKind::Outside,
            );
        }
        let leaves = ((DONE_FOR - gone) as f32 / 0.2).clamp(0.0, 1.0);
        paint_check(ui.painter(), ipad.center(), 19.0 * scale * eased, leaves);
    }

    // ── Pictures ────────────────────────────────────────────────────────────

    /// The app on its way into the Applications folder.
    fn paint_move(&self, ui: &Ui, room: Rect, shown: f32) {
        let painter = ui.painter();
        let middle = room.center();
        let app = Rect::from_center_size(middle - vec2(84.0, 0.0), vec2(76.0, 76.0));
        let folder = Rect::from_center_size(middle + vec2(84.0, 0.0), vec2(108.0, 84.0));
        painter.rect(
            app.expand(10.0),
            20.0,
            SURFACE,
            Stroke::new(1.0, BORDER_STRONG),
            StrokeKind::Inside,
        );
        self.paint_logo(painter, app.shrink(8.0));
        let y = middle.y;
        let stroke = Stroke::new(2.0, ACCENT);
        let (from, to) = (app.right() + 20.0, folder.left() - 14.0);
        let tip = from + (to - from) * shown;
        painter.line_segment([pos2(from, y), pos2(tip, y)], stroke);
        painter.line_segment([pos2(tip - 6.0, y - 6.0), pos2(tip, y)], stroke);
        painter.line_segment([pos2(tip - 6.0, y + 6.0), pos2(tip, y)], stroke);
        painter.rect_filled(
            Rect::from_min_size(folder.min, vec2(46.0, 20.0)),
            6.0,
            BORDER_STRONG,
        );
        let front = Rect::from_min_max(folder.min + vec2(0.0, 10.0), folder.max);
        painter.rect(
            front,
            8.0,
            SURFACE_HOVER,
            Stroke::new(1.0, BORDER_STRONG),
            StrokeKind::Inside,
        );
    }

    /// A list of apps as System Settings shows it, where the switch of this
    /// one goes on. Where it is.
    fn paint_switch(
        &self,
        ui: &Ui,
        room: Rect,
        shown: f32,
        permission: Permission,
        now: f64,
    ) -> Rect {
        const ROW: f32 = 50.0;
        let painter = ui.painter();
        let list = Rect::from_center_size(room.center(), vec2(room.width().min(312.0), 3.0 * ROW));
        painter.rect(
            list,
            12.0,
            SURFACE,
            Stroke::new(1.0, BORDER_STRONG),
            StrokeKind::Inside,
        );
        for n in 0..3 {
            let row = Rect::from_min_size(
                list.min + vec2(0.0, n as f32 * ROW),
                vec2(list.width(), ROW),
            );
            let icon =
                Rect::from_center_size(pos2(row.left() + 29.0, row.center().y), vec2(26.0, 26.0));
            let switch =
                Rect::from_center_size(pos2(row.right() - 34.0, row.center().y), vec2(38.0, 22.0));
            if n == 1 {
                painter.rect_filled(row.shrink2(vec2(1.0, 0.0)), 0.0, SURFACE_HOVER);
                self.paint_logo(painter, icon);
                painter.text(
                    pos2(icon.right() + 12.0, row.center().y),
                    Align2::LEFT_CENTER,
                    "EternalMonitor",
                    FontId::new(14.0, medium()),
                    TEXT,
                );
                let since = ui.id().with(("switch-since", permission as u8));
                let since = ui.data_mut(|data| {
                    let since = data.get_temp_mut_or_insert_with(since, || now);
                    // It comes up again on a later visit.
                    if shown <= 0.0 {
                        *since = now;
                    }
                    *since
                });
                let wait = widgets::moving(ui.ctx(), 0.7);
                let on = (now - since) as f32 >= wait;
                if !on {
                    ui.ctx().request_repaint();
                }
                let part = ui.ctx().animate_bool_with_time(
                    ui.id().with(("switch", permission as u8)),
                    on,
                    widgets::moving(ui.ctx(), 0.2),
                );
                paint_toggle(painter, switch, part, 1.0);
                let halo = widgets::moving(ui.ctx(), 1.0) * part;
                painter.rect_stroke(
                    switch.expand(4.0),
                    15.0,
                    Stroke::new(1.5, ACCENT.gamma_multiply(0.35 * halo.max(part * 0.6))),
                    StrokeKind::Outside,
                );
            } else {
                let faint = BORDER_STRONG.gamma_multiply(0.7);
                painter.rect_filled(icon, 7.0, faint);
                let name = Rect::from_min_size(
                    pos2(icon.right() + 12.0, row.center().y - 4.0),
                    vec2(if n == 0 { 84.0 } else { 112.0 }, 8.0),
                );
                painter.rect_filled(name, 4.0, faint);
                paint_toggle(painter, switch, 0.0, 0.5);
            }
        }
        list
    }
}

/// How far something is that began `gone` seconds ago and takes `seconds`.
fn settled(ui: &Ui, gone: f64, seconds: f32) -> f32 {
    let seconds = widgets::moving(ui.ctx(), seconds);
    let part = if seconds > 0.0 {
        (gone as f32 / seconds).clamp(0.0, 1.0)
    } else {
        1.0
    };
    egui::emath::easing::cubic_out(part)
}

fn paint_toggle(painter: &Painter, rect: Rect, on: f32, strength: f32) {
    let track = BORDER_STRONG
        .lerp_to_gamma(ACCENT, on)
        .gamma_multiply(strength);
    painter.rect_filled(rect, rect.height() / 2.0, track);
    let radius = rect.height() / 2.0 - 3.0;
    let x = egui::lerp(rect.left() + 3.0 + radius..=rect.right() - 3.0 - radius, on);
    let knob = TEXT.lerp_to_gamma(ON_ACCENT, on).gamma_multiply(strength);
    painter.circle_filled(pos2(x, rect.center().y), radius, knob);
}

fn paint_check(painter: &Painter, at: Pos2, radius: f32, strength: f32) {
    if radius <= 0.5 {
        return;
    }
    painter.circle_filled(at, radius, ACCENT.gamma_multiply(strength));
    let check = Rect::from_center_size(at, vec2(radius, radius) * 1.15);
    icons::paint(
        painter,
        check,
        Icon::Check,
        ON_ACCENT.gamma_multiply(strength),
    );
}

/// Exploring the welcome page never changes the connected device's mode.
#[derive(Default, Copy, Clone, PartialEq, Eq)]
enum Feature {
    #[default]
    Screen,
    Deck,
    Drawing,
}

#[derive(Default)]
struct Preview {
    feature: Feature,
    texture: Option<(Feature, u64, egui::TextureHandle)>,
}

impl Preview {
    fn show(&mut self, ui: &mut Ui, height: f32) {
        // Keep just the current image, and drop it when setup finishes.
        let device = super::renderer::devices();
        if self
            .texture
            .as_ref()
            .is_none_or(|(feature, made_on, _)| (*feature, *made_on) != (self.feature, device))
        {
            let png: &[u8] = match self.feature {
                Feature::Screen => include_bytes!("../../assets/Welcome.xcassets/welcome-second-screen.imageset/welcome-second-screen.png"),
                Feature::Deck => include_bytes!("../../assets/Welcome.xcassets/welcome-deck.imageset/welcome-deck.png"),
                Feature::Drawing => include_bytes!("../../assets/Welcome.xcassets/welcome-drawing.imageset/welcome-drawing.png"),
            };
            self.texture = eframe::icon_data::from_png_bytes(png).ok().map(|data| {
                let size = [data.width as usize, data.height as usize];
                let image = egui::ColorImage::from_rgba_unmultiplied(size, &data.rgba);
                let texture = ui
                    .ctx()
                    .load_texture("welcome", image, egui::TextureOptions::LINEAR);
                (self.feature, device, texture)
            });
        }
        let space = vec2(ui.available_width(), height - 44.0);
        let (rect, _) = ui.allocate_exact_size(space, Sense::hover());
        if let Some((_, _, texture)) = &self.texture {
            let size = texture.size_vec2();
            let scale = (space.x / size.x).min(space.y / size.y);
            ui.painter().image(
                texture.id(),
                Rect::from_min_size(
                    rect.left_center() - vec2(0.0, size.y * scale / 2.0),
                    size * scale,
                ),
                Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        ui.add_space(12.0);
        widgets::segmented(
            ui,
            "welcome-preview",
            &mut self.feature,
            &[
                (Feature::Screen, tr("Screen")),
                (Feature::Deck, tr("Deck")),
                (Feature::Drawing, tr("Draw")),
            ],
        );
    }
}

enum Heading<'a> {
    Logo(&'a dyn Fn(&Painter, Rect)),
    Preview(&'a mut Preview),
}

/// Words and a button at the left and, at the right, room for a picture.
/// Reserve the tallest localized title so switching previews or stores
/// keeps the action still. Return the area for the picture on the right.
fn columns(
    ui: &mut Ui,
    height: f32,
    shown: f32,
    (title, alternatives): (&str, &[&str]),
    body: &str,
    heading: Heading<'_>,
    action: impl FnOnce(&mut Ui),
) -> Rect {
    const LOGO: f32 = 44.0;
    let width = ui.available_width();
    let (all, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    // The page comes from where the path goes.
    let all = all.translate(vec2((1.0 - shown) * 14.0, 0.0));
    let gap = 36.0;
    let left = (width * 0.52 - gap / 2.0).min(400.0);
    let picture_width = (width - left - gap).min(330.0);
    let from = all.left() + (width - left - gap - picture_width) / 2.0;
    let sized = |size: f32| {
        move |text: String| {
            RichText::new(text)
                .family(semibold())
                .size(size)
                .color(TEXT)
        }
    };
    // A little smaller rather than a letter or two alone on the last line.
    let lines = widgets::wrapped_galley(ui, title, left, sized(27.0));
    let last = lines
        .rows
        .last()
        .map(|row| row.char_count_excluding_newline().0);
    let big = sized(if lines.rows.len() == 2 && last < Some(3) {
        let line = widgets::wrapped_galley(ui, title, f32::INFINITY, sized(27.0));
        (27.0 * left / line.size().x).floor()
    } else {
        27.0
    });
    let small = |text: String| RichText::new(text).size(15.0).color(TEXT_MUTED);
    let title_height = |title| widgets::wrapped_galley(ui, title, left, big).size().y;
    let longest = alternatives
        .iter()
        .map(|text| title_height(text))
        .fold(title_height(title), f32::max);
    let spare = longest - title_height(title);
    let words =
        title_height(title) + spare + widgets::wrapped_galley(ui, body, left, small).size().y;
    let content = 16.0 + words + 10.0 + 24.0 + 34.0;
    let head = match heading {
        Heading::Logo(_) => LOGO,
        // Leave room for the optional second button under the primary action.
        Heading::Preview(_) => (height - content - 90.0).clamp(96.0, 228.0),
    };
    let tall = head + content;
    let top = all.center().y - tall / 2.0;
    let text = Rect::from_min_size(pos2(from, top), vec2(left, tall));
    ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        match heading {
            Heading::Logo(logo) => {
                let (at, _) = ui.allocate_exact_size(vec2(LOGO, LOGO), Sense::hover());
                logo(ui.painter(), at.translate(vec2(-LOGO * 0.27, 0.0)));
            }
            Heading::Preview(preview) => preview.show(ui, head),
        }
        ui.add_space(16.0);
        widgets::wrapped(ui, title, big);
        ui.add_space(10.0 + spare);
        widgets::wrapped(ui, body, small);
        ui.add_space(24.0);
        action(ui);
    });
    Rect::from_min_size(
        pos2(from + left + gap, all.top()),
        vec2(picture_width, height),
    )
}

/// The steps in the middle of `strip`, the one at `at` lit and those before
/// it checked, and that one too once it is `checked`. `turns` is the first of
/// two the user can switch between. The one they chose.
fn path(
    ui: &mut Ui,
    strip: Rect,
    steps: [&'static str; 3],
    at: usize,
    checked: bool,
    turns: Option<usize>,
) -> Option<usize> {
    const DOT: f32 = 10.0;
    const GAP: f32 = 8.0;
    let galleys = steps.map(|step| {
        ui.painter().layout_no_wrap(
            step.to_owned(),
            FontId::new(13.0, medium()),
            Color32::PLACEHOLDER,
        )
    });
    let words: f32 = galleys.iter().map(|galley| galley.size().x).sum();
    let fixed = words + 3.0 * (2.0 * DOT + GAP);
    let skip = widgets::button_width(ui, None, tr("Skip"));
    let room = strip.width() - 2.0 * (skip + 14.0);
    let line = ((room - fixed) / 2.0 - 2.0 * 12.0).clamp(8.0, 44.0);
    let whole = fixed + 2.0 * (line + 24.0);
    let y = strip.center().y;
    // In the middle, unless "Skip" needs the room there.
    let mut x = (strip.center().x - whole / 2.0)
        .min(strip.right() - skip - 14.0 - whole)
        .max(strip.left());
    let seconds = widgets::moving(ui.ctx(), 0.24);
    let mut chosen = None;
    for (n, galley) in galleys.into_iter().enumerate() {
        let id = ui.id().with(("step", n));
        let done =
            ui.ctx()
                .animate_bool_with_time(id.with("done"), n < at || checked && n == at, seconds);
        let now = ui
            .ctx()
            .animate_bool_with_time(id.with("now"), n == at, seconds);
        let width = 2.0 * DOT + GAP + galley.size().x;
        let rect = Rect::from_center_size(pos2(x + width / 2.0, y), vec2(width + 12.0, 30.0));
        let can = n != at && turns.is_some_and(|first| n == first || n == first + 1);
        let response = ui.interact(rect, id, if can { Sense::click() } else { Sense::hover() });
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, can, n == at, steps[n])
        });
        widgets::automation_id(&response, steps[n]);
        let hover =
            ui.ctx()
                .animate_bool_with_time(id.with("hover"), can && response.hovered(), 0.12);
        let painter = ui.painter();
        let dot = pos2(x + DOT, y);
        let lit = now.max(done);
        painter.circle(
            dot,
            DOT,
            CANVAS.lerp_to_gamma(ACCENT, now),
            Stroke::new(
                1.3,
                BORDER_STRONG
                    .lerp_to_gamma(TEXT_FAINT, hover)
                    .lerp_to_gamma(ACCENT, lit),
            ),
        );
        if done > 0.0 {
            let check = Rect::from_center_size(dot, vec2(12.0, 12.0));
            let color = ACCENT.lerp_to_gamma(ON_ACCENT, now);
            icons::paint(painter, check, Icon::Check, color.gamma_multiply(done));
        }
        if done < 1.0 {
            painter.text(
                dot,
                Align2::CENTER_CENTER,
                (n + 1).to_string(),
                FontId::new(11.5, semibold()),
                TEXT_FAINT
                    .lerp_to_gamma(ON_ACCENT, now)
                    .gamma_multiply(1.0 - done),
            );
        }
        let color = TEXT_FAINT
            .lerp_to_gamma(TEXT_MUTED, done.max(hover))
            .lerp_to_gamma(TEXT, now);
        let text = pos2(dot.x + DOT + GAP, y - galley.size().y / 2.0);
        painter.galley(text, galley, color);
        widgets::focus_ring(ui, &response, rect, 8.0);
        x += width + 12.0;
        if n < 2 {
            let painter = ui.painter();
            let reached = ui
                .ctx()
                .animate_bool_with_time(id.with("reached"), n < at, seconds);
            painter.hline(x..=x + line, y, Stroke::new(1.3, BORDER_STRONG));
            if reached > 0.0 {
                painter.hline(
                    x..=x + line * reached,
                    y,
                    Stroke::new(1.3, ACCENT.gamma_multiply(0.7)),
                );
            }
            x += line + 12.0;
        }
        if can {
            response.clone().on_hover_cursor(CursorIcon::PointingHand);
        }
        if response.clicked() {
            chosen = Some(n);
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unfinished_first_start_is_saved() {
        let start = |saved| Welcome::saved(saved, Platform::Windows);
        assert!(start(Saved::Over).is_none());
        for saved in [Saved::GetApp, Saved::Connect] {
            let mut welcome = start(saved).unwrap();
            assert_eq!(welcome.to_save(), saved);
            welcome.connected = Some(1.0);
            assert_eq!(welcome.to_save(), Saved::Over);
        }
        let again = Welcome::at(Step::GetApp, true, Platform::Windows);
        assert_eq!(again.to_save(), Saved::Over);
    }

    /// Only a page that goes by itself waits for its check mark.
    #[test]
    fn a_page_that_is_over_by_itself_is_checked_first() {
        let start = || Welcome::at(Step::GetApp, false, Platform::Windows);
        let mut welcome = start();
        assert_eq!(welcome.turn_to(Now::Connect, false, 10.0), Now::GetApp);
        assert_eq!(welcome.turn_to(Now::Connect, false, 10.5), Now::GetApp);
        assert_eq!(welcome.turn_to(Now::Connect, false, 10.8), Now::Connect);
        assert!(welcome.checked.is_none());
        // Back is right away, and so is what the user or a code asks for.
        assert_eq!(welcome.turn_to(Now::GetApp, false, 11.0), Now::GetApp);
        assert_eq!(welcome.turn_to(Now::Connect, true, 11.0), Now::Connect);
        let mut welcome = start();
        welcome.chose = true;
        assert_eq!(welcome.turn_to(Now::Connect, false, 10.0), Now::Connect);
        assert!(!welcome.chose);
        // What was over is needed again.
        let mut welcome = start();
        welcome.turn_to(Now::Connect, false, 10.0);
        assert_eq!(welcome.turn_to(Now::GetApp, false, 10.2), Now::GetApp);
        assert!(welcome.checked.is_none());
    }

    #[test]
    fn a_mac_is_asked_for_one_thing_at_a_time() {
        let mut welcome = Welcome::at(Step::GetApp, false, Platform::Mac);
        welcome.from_download = true;
        let screen = Some(Permission::ScreenRecording);
        assert_eq!(welcome.first_on_a_mac(screen), Some(Now::Move));
        welcome.no_move = true;
        assert_eq!(
            welcome.first_on_a_mac(screen),
            Some(Now::Allow(Permission::ScreenRecording))
        );
        let control = Some(Permission::Accessibility);
        assert_eq!(
            welcome.first_on_a_mac(control),
            Some(Now::Allow(Permission::Accessibility))
        );
        welcome.no_control = true;
        assert_eq!(welcome.first_on_a_mac(control), None);
        assert_eq!(welcome.first_on_a_mac(None), None);
    }
}
